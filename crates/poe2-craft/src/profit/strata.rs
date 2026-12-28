//! 4-stratum market-quality quadrature per affix side (Jackpot / Strong / Mid / Filler)
//! and stratified single/double roll & Alchemy EV evaluators.

use super::orchestrator::{resolve_mats_cost, short_mod_snippet};
use super::v3_mutate::apply_mod_to_v3_extract;
use super::verify::{classify_profit_verdict, render_post_craft_clipboard, v3_pred_post_lcb};
use super::{
    ProfitMoveRecommendation, ProfitVerificationState, ProfitVerifyProbe, format_ex_compact,
    format_signed_ex,
};
use crate::advisor::universal_mod_score;
use crate::data::{AffixSlot, EligibleMod, ModPoolKind};
use crate::item_state::CraftItemState;
use crate::rules::alchemy_affix_splits;
use crate::sim::interpolate_stat_line;
use crate::wallet::WalletState;
use crate::weights::{ALPHA_MID, WeightProvenance, WeightTable};
use poe2_price::economy::EconomySnapshot;
use poe2_price::model_v3::{V3EvalMode, V3Prediction, V3RawExtract, evaluate_v3_raw_mode};
use std::collections::HashMap;

#[derive(Clone, Copy)]
pub(super) struct MarketMod<'a> {
    pub(super) em: &'a EligibleMod<'a>,
    pub(super) slot: AffixSlot,
    pub(super) mkt_score: f64,
    pub(super) stratum: usize, // 0 = Jackpot, 1 = Strong, 2 = Mid, 3 = Filler
    pub(super) w_mid: f64,
    pub(super) prov: WeightProvenance,
}

#[derive(Clone)]
pub(super) struct SideStrata {
    /// Post-craft LCB-calibrated `v4` resale price (Exalts) for each `(side, stratum)` representative.
    /// Index 0..4 = Prefix strata 0..3; Index 4..8 = Suffix strata 0..3.
    pub(super) prices: [Option<f64>; 8],
    /// Representative mod summary for tooltip context.
    pub(super) samples: [Option<String>; 8],
    /// Cross-family epistemic spread (`family_sigma`) per `(side, stratum)`.
    pub(super) sigmas: [f64; 8],
    /// Per-item CDF IQR (`q75_ln - q25_ln`) per `(side, stratum)`.
    pub(super) iqrs: [f64; 8],
    /// Synthesized Trade2 verification probe for each `(side, stratum)` representative.
    pub(super) probes: [Option<ProfitVerifyProbe>; 8],
}

pub(super) fn build_market_mod<'a>(
    em: &'a EligibleMod<'a>,
    weights: &WeightTable,
    item_type: &str,
    base_bucket: &str,
) -> MarketMod<'a> {
    let m = em.mod_entry;
    let group_low = m.group.to_ascii_lowercase();
    let stat_low = m.joined_stats().to_ascii_lowercase();
    let base_score = universal_mod_score(&group_low, &stat_low, item_type, base_bucket);
    let tier_mult = market_tier_factor(em.tier_rank, em.total_tiers_for_base);
    let mkt_score = (base_score * tier_mult).clamp(0.0, 1.0);
    let stratum = if mkt_score >= 0.72 {
        0
    } else if mkt_score >= 0.48 {
        1
    } else if mkt_score >= 0.26 {
        2
    } else {
        3
    };
    let (w_mid, prov) = weights.mod_weight(em, base_bucket, ALPHA_MID);
    MarketMod {
        em,
        slot: m.slot(),
        mkt_score,
        stratum,
        w_mid,
        prov,
    }
}

pub(super) fn market_tier_factor(tier_rank: u8, total_tiers: u8) -> f64 {
    if total_tiers <= 1 {
        return 1.0;
    }
    match tier_rank {
        1 => 1.0,
        2 => 0.88,
        3 => 0.72,
        4 => 0.54,
        5 => 0.38,
        _ => 0.24,
    }
}

pub(super) type GroupMaxLevels<'a> = HashMap<(ModPoolKind, &'a str, AffixSlot), u8>;

pub(super) fn compute_group_max_levels<'a>(mods: &[MarketMod<'a>]) -> GroupMaxLevels<'a> {
    let mut map: GroupMaxLevels<'a> = HashMap::with_capacity(48);
    for mm in mods {
        let g = mm.em.mod_entry.group.as_str();
        if g.is_empty() {
            continue;
        }
        let e = map.entry((mm.em.mod_entry.pool, g, mm.slot)).or_insert(0);
        if mm.em.mod_entry.level > *e {
            *e = mm.em.mod_entry.level;
        }
    }
    map
}

/// Evaluates `v4` ONCE per `(side, stratum)` representative mod (<= 8 total calls, ~4 ms),
/// applying Layer 1 epistemic LCB damping + live-price anchoring and synthesizing Trade2 probes.
#[allow(clippy::too_many_arguments)]
pub(super) fn build_side_strata(
    item: &CraftItemState,
    base_ext: &V3RawExtract,
    base_pred: V3Prediction,
    base_cal_ln: f64,
    new_rarity: Option<&str>,
    only_side: Option<AffixSlot>,
    mods: &[MarketMod<'_>],
    as_desecrated: bool,
    live_div: f64,
    price_cap: f64,
) -> SideStrata {
    let mut prices: [Option<f64>; 8] = [None; 8];
    let mut samples: [Option<String>; 8] = std::array::from_fn(|_| None);
    let mut sigmas: [f64; 8] = [0.0; 8];
    let mut iqrs: [f64; 8] = [0.0; 8];
    let mut probes: [Option<ProfitVerifyProbe>; 8] = std::array::from_fn(|_| None);

    for side in [AffixSlot::Prefix, AffixSlot::Suffix] {
        if let Some(req) = only_side
            && req != side
        {
            continue;
        }
        let side_off = if side == AffixSlot::Prefix { 0 } else { 4 };
        for stratum in 0..4usize {
            let mut bucket: Vec<&MarketMod<'_>> = mods
                .iter()
                .filter(|mm| mm.slot == side && mm.stratum == stratum)
                .collect();
            if bucket.is_empty() {
                continue;
            }
            bucket.sort_by(|a, b| a.mkt_score.total_cmp(&b.mkt_score));
            // Pick weight-median mod in the stratum (unbiased representative, never cherry-picked!).
            let tot_w: f64 = bucket.iter().map(|m| m.w_mid).sum();
            let half = 0.5 * tot_w;
            let mut acc = 0.0;
            let mut rep = bucket[bucket.len() / 2];
            for cand in &bucket {
                acc += cand.w_mid;
                if acc >= half {
                    rep = cand;
                    break;
                }
            }
            let sim_ext =
                apply_mod_to_v3_extract(base_ext, new_rarity, rep.em.mod_entry, as_desecrated);
            if let Some(pred) = evaluate_v3_raw_mode(&sim_ext, V3EvalMode::RawPointOnly) {
                let (fair, _, fam_sig, iqr) =
                    v3_pred_post_lcb(pred, base_pred, live_div, base_cal_ln, price_cap, item.ilvl);
                if fair.is_finite() && fair > 0.0 {
                    let snippet = short_mod_snippet(&rep.em.mod_entry.joined_stats());
                    let forced_lines: Vec<String> = rep
                        .em
                        .mod_entry
                        .stats
                        .iter()
                        .map(|s| interpolate_stat_line(s, 0.5))
                        .filter(|s| !s.trim().is_empty())
                        .collect();
                    let probe = ProfitVerifyProbe {
                        post_clipboard: render_post_craft_clipboard(item, &sim_ext),
                        forced_mod_lines: forced_lines,
                        is_anchor_ratio: true,
                        is_deterministic_mod: false,
                        ml_probe_price_ex: fair,
                        probe_stratum_prob: 0.0,
                        probe_label: snippet.clone(),
                        category: sim_ext.category.clone(),
                        base_name: item.base_name.clone(),
                        ilvl: sim_ext.ilvl.clamp(0, 100) as u8,
                    };
                    prices[side_off + stratum] = Some(fair);
                    samples[side_off + stratum] = Some(snippet);
                    sigmas[side_off + stratum] = fam_sig;
                    iqrs[side_off + stratum] = iqr;
                    probes[side_off + stratum] = Some(probe);
                }
            }
        }
    }

    SideStrata {
        prices,
        samples,
        sigmas,
        iqrs,
        probes,
    }
}

pub(super) struct StratumRollOut {
    pub(super) dist: Vec<(f64, f64)>,
    pub(super) prov: WeightProvenance,
    pub(super) top_sample: Option<String>,
    pub(super) avg_sigma: f64,
    pub(super) avg_iqr: f64,
    pub(super) top_probe: Option<ProfitVerifyProbe>,
}

/// Computes exact probability distribution `[(prob, price_ex)]` over non-empty strata for an orb,
/// honoring PoE 2's 50/50 Prefix/Suffix split and Max-Tier Retention floor.
pub(super) fn stratum_distribution_for_roll(
    mods: &[MarketMod<'_>],
    group_max_lvl: &GroupMaxLevels<'_>,
    strata: &SideStrata,
    allowed_slots: &[AffixSlot],
    floor: Option<u8>,
) -> StratumRollOut {
    let allow_p = allowed_slots.contains(&AffixSlot::Prefix);
    let allow_s = allowed_slots.contains(&AffixSlot::Suffix);

    let mut side_w = [[0.0f64; 4]; 2];
    let mut side_tot = [0.0f64; 2];
    let mut prov = WeightProvenance::Deterministic;
    let mut any_cal = false;
    let mut any_uncal = false;

    for mm in mods {
        let s_idx = match mm.slot {
            AffixSlot::Prefix if allow_p => 0,
            AffixSlot::Suffix if allow_s => 1,
            _ => continue,
        };
        if let Some(min_lvl) = floor {
            let gmax = group_max_lvl
                .get(&(
                    mm.em.mod_entry.pool,
                    mm.em.mod_entry.group.as_str(),
                    mm.slot,
                ))
                .copied()
                .unwrap_or(mm.em.mod_entry.level);
            if mm.em.mod_entry.level < min_lvl && !(gmax < min_lvl && mm.em.mod_entry.level == gmax)
            {
                continue;
            }
        }
        if strata.prices[s_idx * 4 + mm.stratum].is_none() {
            continue;
        }
        side_w[s_idx][mm.stratum] += mm.w_mid;
        side_tot[s_idx] += mm.w_mid;
        if mm.prov == WeightProvenance::UnweightedRange {
            any_uncal = true;
        } else {
            any_cal = true;
        }
    }

    if any_uncal {
        prov = WeightProvenance::UnweightedRange;
    } else if any_cal {
        prov = WeightProvenance::CalibratedEst;
    }

    let both = side_tot[0] > 0.0 && side_tot[1] > 0.0;
    let mut dist: Vec<(f64, f64)> = Vec::with_capacity(8);
    let mut best_sample: Option<(f64, String)> = None;
    let mut best_probe: Option<(f64, ProfitVerifyProbe)> = None;
    let mut avg_sigma = 0.0f64;
    let mut avg_iqr = 0.0f64;
    let mut p_tot = 0.0f64;

    for (s_idx, tot) in side_tot.iter().enumerate() {
        if *tot <= 0.0 {
            continue;
        }
        let side_prob = if both { 0.5 } else { 1.0 };
        for (stratum, &w) in side_w[s_idx].iter().enumerate() {
            if w <= 0.0 {
                continue;
            }
            let idx = s_idx * 4 + stratum;
            if let Some(px) = strata.prices[idx] {
                let p = side_prob * (w / *tot);
                dist.push((p, px));
                avg_sigma += p * strata.sigmas[idx];
                avg_iqr += p * strata.iqrs[idx];
                p_tot += p;
                if let Some(ref samp) = strata.samples[idx]
                    && best_sample.as_ref().is_none_or(|(bp, _)| px > *bp)
                {
                    best_sample = Some((px, samp.clone()));
                }
                if let Some(ref pr) = strata.probes[idx]
                    && best_probe.as_ref().is_none_or(|(bp, _)| px > *bp)
                {
                    let mut pr_with_p = pr.clone();
                    pr_with_p.probe_stratum_prob = p;
                    best_probe = Some((px, pr_with_p));
                }
            }
        }
    }
    if p_tot > 0.0 {
        avg_sigma /= p_tot;
        avg_iqr /= p_tot;
    }

    StratumRollOut {
        dist,
        prov,
        top_sample: best_sample.map(|(_, s)| s),
        avg_sigma,
        avg_iqr,
        top_probe: best_probe.map(|(_, pr)| pr),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn evaluate_stratified_single_roll(
    action_label: &str,
    mats: &[(&str, u32)],
    mods: &[MarketMod<'_>],
    group_max_lvl: &GroupMaxLevels<'_>,
    strata: &SideStrata,
    allowed_slots: &[AffixSlot],
    floor: Option<u8>,
    current_price_ex: f64,
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    live_div: f64,
    risk_note: &str,
) -> Option<ProfitMoveRecommendation> {
    let roll = stratum_distribution_for_roll(mods, group_max_lvl, strata, allowed_slots, floor);
    if roll.dist.is_empty() {
        return None;
    }
    let (cost_ex, cost_label, owned_all, missing_mats) =
        resolve_mats_cost(mats, wallet, economy, live_div)?;

    let exp_post: f64 = roll.dist.iter().map(|(p, px)| p * px).sum();
    let profit_prob: f64 = roll
        .dist
        .iter()
        .filter(|(_, px)| *px - current_price_ex - cost_ex > 0.0)
        .map(|(p, _)| *p)
        .sum::<f64>()
        .clamp(0.0, 1.0);
    let upside = weighted_quantile_price(&roll.dist, 0.90).max(exp_post);

    let gain = exp_post - current_price_ex;
    let net_profit = gain - cost_ex;
    let verdict = classify_profit_verdict(net_profit, profit_prob, current_price_ex, cost_ex);

    let upside_hint = roll
        .top_sample
        .map(|s| format!(" · top hit {s} (~{})", format_ex_compact(upside, live_div)))
        .unwrap_or_default();
    let summary = format!(
        "Now {} · After {} ({} val, -{} cost, {} net, {}% win{})",
        format_ex_compact(current_price_ex, live_div),
        format_ex_compact(exp_post, live_div),
        format_signed_ex(gain, live_div),
        format_ex_compact(cost_ex, live_div),
        format_signed_ex(net_profit, live_div),
        (profit_prob * 100.0).round() as u32,
        upside_hint,
    );

    Some(ProfitMoveRecommendation {
        action_label: action_label.to_string(),
        expected_post_price_ex: exp_post,
        expected_value_gain_ex: gain,
        cost_ex,
        cost_label,
        net_profit_ex: net_profit,
        profit_prob,
        upside_price_ex: upside,
        verdict,
        owned_all,
        missing_mats,
        summary,
        risk_note: risk_note.to_string(),
        provenance: roll.prov,
        verification: ProfitVerificationState::MlEstimate,
        ood_reason: None,
        ml_post_price_ex: exp_post,
        post_family_sigma: roll.avg_sigma,
        post_iqr_ln: roll.avg_iqr,
        verified_comp_count: None,
        verified_total_matches: None,
        verified_trade_url: None,
        verify_probe: roll.top_probe,
    })
}

/// Evaluates 2-mod Greater Exaltation rolls conservatively in log-Exalt space, honoring exact
/// remaining `(open_prefixes, open_suffixes)` side combinations (`1P+1S` -> `dist_p × dist_s`,
/// `2+P/1S` -> `0.25 PP + 0.75 PS`, `1P/2+S` -> `0.25 SS + 0.75 PS`, `2+P/2+S` -> `0.25/0.50/0.25`).
#[allow(clippy::too_many_arguments)]
pub(super) fn evaluate_stratified_double_roll(
    action_label: &str,
    mats: &[(&str, u32)],
    mods: &[MarketMod<'_>],
    group_max_lvl: &GroupMaxLevels<'_>,
    strata: &SideStrata,
    open_prefixes: u8,
    open_suffixes: u8,
    floor: Option<u8>,
    current_price_ex: f64,
    price_cap: f64,
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    live_div: f64,
) -> Option<ProfitMoveRecommendation> {
    if open_prefixes.saturating_add(open_suffixes) < 2 {
        return None;
    }
    let rp = if open_prefixes > 0 {
        Some(stratum_distribution_for_roll(
            mods,
            group_max_lvl,
            strata,
            &[AffixSlot::Prefix],
            floor,
        ))
    } else {
        None
    };
    let rs = if open_suffixes > 0 {
        Some(stratum_distribution_for_roll(
            mods,
            group_max_lvl,
            strata,
            &[AffixSlot::Suffix],
            floor,
        ))
    } else {
        None
    };
    let dist_p = rp.as_ref().map(|r| r.dist.as_slice()).unwrap_or(&[]);
    let dist_s = rs.as_ref().map(|r| r.dist.as_slice()).unwrap_or(&[]);
    let prov_p = rp
        .as_ref()
        .map(|r| r.prov)
        .unwrap_or(WeightProvenance::Deterministic);
    let prov_s = rs
        .as_ref()
        .map(|r| r.prov)
        .unwrap_or(WeightProvenance::Deterministic);
    let samp_p = rp.as_ref().and_then(|r| r.top_sample.clone());
    let samp_s = rs.as_ref().and_then(|r| r.top_sample.clone());
    let probe_p = rp.as_ref().and_then(|r| r.top_probe.clone());
    let probe_s = rs.as_ref().and_then(|r| r.top_probe.clone());
    let sig_p = rp.as_ref().map(|r| r.avg_sigma).unwrap_or(0.0);
    let sig_s = rs.as_ref().map(|r| r.avg_sigma).unwrap_or(0.0);
    let iqr_p = rp.as_ref().map(|r| r.avg_iqr).unwrap_or(0.0);
    let iqr_s = rs.as_ref().map(|r| r.avg_iqr).unwrap_or(0.0);
    let has_p = !dist_p.is_empty();
    let has_s = !dist_s.is_empty();
    if !has_p && !has_s {
        return None;
    }

    let (cost_ex, cost_label, owned_all, missing_mats) =
        resolve_mats_cost(mats, wallet, economy, live_div)?;

    // Exact PoE 2 side-pair weights `(w_pp, w_ps, w_ss)` after Roll 1 + Roll 2!
    let (mut w_pp, mut w_ps, mut w_ss) = match (open_prefixes, open_suffixes) {
        (p, s) if p >= 2 && s >= 2 => (0.25, 0.50, 0.25),
        (1, 1) => (0.0, 1.0, 0.0),
        (p, 1) if p >= 2 => (0.25, 0.75, 0.0),
        (1, s) if s >= 2 => (0.0, 0.75, 0.25),
        (p, 0) if p >= 2 => (1.0, 0.0, 0.0),
        (0, s) if s >= 2 => (0.0, 0.0, 1.0),
        _ => return None,
    };
    if !has_p {
        w_pp = 0.0;
        w_ps = 0.0;
    }
    if !has_s {
        w_ss = 0.0;
        w_ps = 0.0;
    }
    let w_tot = w_pp + w_ps + w_ss;
    if w_tot <= 0.0 {
        return None;
    }
    w_pp /= w_tot;
    w_ps /= w_tot;
    w_ss /= w_tot;

    let mut dist2: Vec<(f64, f64)> = Vec::with_capacity(48);
    let mut push_pair_dist = |pair_w: f64, d_a: &[(f64, f64)], d_b: &[(f64, f64)]| {
        if pair_w <= 0.0 {
            return;
        }
        for &(p1, px1) in d_a {
            let d1 = (px1 / current_price_ex).max(0.05).ln();
            for &(p2, px2) in d_b {
                let d2 = (px2 / current_price_ex).max(0.05).ln();
                let d_hi = d1.max(d2);
                let d_lo = d1.min(d2);
                let combined = (current_price_ex * (d_hi + 0.85 * d_lo).clamp(-6.0, 6.0).exp())
                    .clamp(0.01, price_cap);
                dist2.push((pair_w * p1 * p2, combined));
            }
        }
    };
    push_pair_dist(w_pp, dist_p, dist_p);
    push_pair_dist(w_ps, dist_p, dist_s);
    push_pair_dist(w_ss, dist_s, dist_s);

    let prov = match (w_pp + w_ps > 0.0, w_ss + w_ps > 0.0) {
        (true, true) => prov_p.combine(prov_s),
        (true, false) => prov_p,
        (false, true) => prov_s,
        (false, false) => WeightProvenance::Deterministic,
    };
    let max_p = dist_p.iter().map(|(_, x)| *x).fold(0.0, f64::max);
    let max_s = dist_s.iter().map(|(_, x)| *x).fold(0.0, f64::max);
    let top_sample = match (
        (w_pp + w_ps > 0.0).then_some(samp_p).flatten(),
        (w_ss + w_ps > 0.0).then_some(samp_s).flatten(),
    ) {
        (Some(sp), Some(ss)) => {
            if max_p >= max_s {
                Some(sp)
            } else {
                Some(ss)
            }
        }
        (a, b) => a.or(b),
    };
    let top_probe = match (
        (w_pp + w_ps > 0.0).then_some(probe_p).flatten(),
        (w_ss + w_ps > 0.0).then_some(probe_s).flatten(),
    ) {
        (Some(pp), Some(ps)) => {
            if max_p >= max_s {
                Some(pp)
            } else {
                Some(ps)
            }
        }
        (a, b) => a.or(b),
    };
    let avg_sigma = sig_p.max(sig_s);
    let avg_iqr = iqr_p.max(iqr_s);

    let exp_post: f64 = dist2.iter().map(|(p, px)| p * px).sum();
    let profit_prob: f64 = dist2
        .iter()
        .filter(|(_, px)| *px - current_price_ex - cost_ex > 0.0)
        .map(|(p, _)| *p)
        .sum::<f64>()
        .clamp(0.0, 1.0);
    let upside = weighted_quantile_price(&dist2, 0.90).max(exp_post);
    let gain = exp_post - current_price_ex;
    let net_profit = gain - cost_ex;
    let verdict = classify_profit_verdict(net_profit, profit_prob, current_price_ex, cost_ex);

    let upside_hint = top_sample
        .map(|s| {
            format!(
                " · strong hit {s} (~{})",
                format_ex_compact(upside, live_div)
            )
        })
        .unwrap_or_default();
    let summary = format!(
        "Now {} · After {} ({} val, -{} cost, {} net, {}% win{})",
        format_ex_compact(current_price_ex, live_div),
        format_ex_compact(exp_post, live_div),
        format_signed_ex(gain, live_div),
        format_ex_compact(cost_ex, live_div),
        format_signed_ex(net_profit, live_div),
        (profit_prob * 100.0).round() as u32,
        upside_hint,
    );

    Some(ProfitMoveRecommendation {
        action_label: action_label.to_string(),
        expected_post_price_ex: exp_post,
        expected_value_gain_ex: gain,
        cost_ex,
        cost_label,
        net_profit_ex: net_profit,
        profit_prob,
        upside_price_ex: upside,
        verdict,
        owned_all,
        missing_mats,
        summary,
        risk_note: "✓ Safe: adds 2 mods (fills 2 open slots)".to_string(),
        provenance: prov,
        verification: ProfitVerificationState::MlEstimate,
        ood_reason: None,
        ml_post_price_ex: exp_post,
        post_family_sigma: avg_sigma,
        post_iqr_ln: avg_iqr,
        verified_comp_count: None,
        verified_total_matches: None,
        verified_trade_url: None,
        verify_probe: top_probe,
    })
}

/// Evaluates `Orb of Alchemy` across all legal `alchemy_affix_splits(rare_p, rare_s)` using
/// marginal log-deltas anchored to the blank Rare baseline (so Normal -> Rare rarity uplift
/// is counted exactly once, never multiplied across every mod!).
#[allow(clippy::too_many_arguments)]
pub(super) fn evaluate_alchemy_profit(
    base_ext: &V3RawExtract,
    base_pred: V3Prediction,
    base_cal_ln: f64,
    item: &CraftItemState,
    mods: &[MarketMod<'_>],
    group_max_lvl: &GroupMaxLevels<'_>,
    rare_strata: &SideStrata,
    current_price_ex: f64,
    price_cap: f64,
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    live_div: f64,
) -> Option<ProfitMoveRecommendation> {
    let rare_p = if item.rare_max_prefixes > 0 || item.rare_max_suffixes > 0 {
        item.rare_max_prefixes
    } else {
        item.max_prefixes
    };
    let rare_s = if item.rare_max_prefixes > 0 || item.rare_max_suffixes > 0 {
        item.rare_max_suffixes
    } else {
        item.max_suffixes
    };
    let splits = alchemy_affix_splits(rare_p, rare_s);
    if splits.is_empty() {
        return None;
    }

    let rp =
        stratum_distribution_for_roll(mods, group_max_lvl, rare_strata, &[AffixSlot::Prefix], None);
    let rs =
        stratum_distribution_for_roll(mods, group_max_lvl, rare_strata, &[AffixSlot::Suffix], None);
    if rp.dist.is_empty() && rs.dist.is_empty() {
        return None;
    }
    let (cost_ex, cost_label, owned_all, missing_mats) =
        resolve_mats_cost(&[("Orb of Alchemy", 1)], wallet, economy, live_div)?;

    // Measure each mod's marginal log-uplift against the blank Rare baseline so the
    // Normal -> Rare rarity transition is applied ONCE instead of once per mod!
    let mut rare_base_ext = base_ext.clone();
    rare_base_ext.rarity = "Rare".to_string();
    let rare_base_price = evaluate_v3_raw_mode(&rare_base_ext, V3EvalMode::RawPointOnly)
        .map(|p| v3_pred_post_lcb(p, base_pred, live_div, base_cal_ln, price_cap, item.ilvl).0)
        .filter(|&x| x.is_finite() && x > 0.0)
        .unwrap_or(current_price_ex)
        .min(price_cap);

    let p_deltas: Vec<(f64, f64)> = rp
        .dist
        .iter()
        .map(|&(p, px)| (p, (px / rare_base_price).max(0.05).ln()))
        .collect();
    let s_deltas: Vec<(f64, f64)> = rs
        .dist
        .iter()
        .map(|&(p, px)| (p, (px / rare_base_price).max(0.05).ln()))
        .collect();

    const DAMP: [f64; 4] = [1.0, 0.85, 0.72, 0.60];
    let mut dist_all: Vec<(f64, f64)> = Vec::with_capacity(256);
    let mut active_splits = 0usize;
    for &(np, ns) in &splits {
        if (np > 0 && p_deltas.is_empty()) || (ns > 0 && s_deltas.is_empty()) {
            continue;
        }
        active_splits += 1;
    }
    if active_splits == 0 {
        return None;
    }
    let split_w = 1.0 / (active_splits as f64);

    for &(np, ns) in &splits {
        if (np > 0 && p_deltas.is_empty()) || (ns > 0 && s_deltas.is_empty()) {
            continue;
        }
        let m_tot = ((np + ns) as usize).min(4);
        if m_tot == 0 {
            continue;
        }
        // Enumerate up to 4^4 = 256 stratum tuples for this `(np, ns)` split.
        let mut states: Vec<(f64, [f64; 4], usize)> = vec![(split_w, [0.0; 4], 0)];
        for _ in 0..np.min(4) {
            let mut next = Vec::with_capacity(states.len() * p_deltas.len());
            for &(prob, ds, len) in &states {
                for &(dp, dl) in &p_deltas {
                    let mut nds = ds;
                    nds[len] = dl;
                    next.push((prob * dp, nds, len + 1));
                }
            }
            states = next;
        }
        for _ in 0..ns.min(4) {
            let mut next = Vec::with_capacity(states.len() * s_deltas.len());
            for &(prob, ds, len) in &states {
                if len >= 4 {
                    continue;
                }
                for &(dp, dl) in &s_deltas {
                    let mut nds = ds;
                    nds[len] = dl;
                    next.push((prob * dp, nds, len + 1));
                }
            }
            states = next;
        }
        for (prob, mut ds, len) in states {
            let slice = &mut ds[..len];
            slice.sort_by(|a, b| b.total_cmp(a));
            let sum_d: f64 = slice.iter().enumerate().map(|(i, &d)| DAMP[i] * d).sum();
            let px = (rare_base_price * sum_d.clamp(-6.0, 6.0).exp()).clamp(0.01, price_cap);
            dist_all.push((prob, px));
        }
    }
    if dist_all.is_empty() {
        return None;
    }

    let prov = match (!rp.dist.is_empty(), !rs.dist.is_empty()) {
        (true, true) => rp.prov.combine(rs.prov),
        (true, false) => rp.prov,
        (false, true) => rs.prov,
        (false, false) => WeightProvenance::Deterministic,
    };
    let max_p = rp.dist.iter().map(|(_, x)| *x).fold(0.0, f64::max);
    let max_s = rs.dist.iter().map(|(_, x)| *x).fold(0.0, f64::max);
    let top_sample = match (rp.top_sample, rs.top_sample) {
        (Some(sp), Some(ss)) => {
            if max_p >= max_s {
                Some(sp)
            } else {
                Some(ss)
            }
        }
        (a, b) => a.or(b),
    };
    let top_probe = match (rp.top_probe, rs.top_probe) {
        (Some(pp), Some(ps)) => {
            if max_p >= max_s {
                Some(pp)
            } else {
                Some(ps)
            }
        }
        (a, b) => a.or(b),
    };

    let exp_post: f64 = dist_all.iter().map(|(p, px)| p * px).sum();
    let profit_prob: f64 = dist_all
        .iter()
        .filter(|(_, px)| *px - current_price_ex - cost_ex > 0.0)
        .map(|(p, _)| *p)
        .sum::<f64>()
        .clamp(0.0, 1.0);
    let upside = weighted_quantile_price(&dist_all, 0.90).max(exp_post);
    let gain = exp_post - current_price_ex;
    let net_profit = gain - cost_ex;
    let verdict = classify_profit_verdict(net_profit, profit_prob, current_price_ex, cost_ex);
    let total_mods = 4u8.min(rare_p.saturating_add(rare_s));

    let upside_hint = top_sample
        .map(|s| {
            format!(
                " · strong hit {s} (~{})",
                format_ex_compact(upside, live_div)
            )
        })
        .unwrap_or_default();
    let summary = format!(
        "Now {} · After {} ({} val, -{} cost, {} net, {}% win{})",
        format_ex_compact(current_price_ex, live_div),
        format_ex_compact(exp_post, live_div),
        format_signed_ex(gain, live_div),
        format_ex_compact(cost_ex, live_div),
        format_signed_ex(net_profit, live_div),
        (profit_prob * 100.0).round() as u32,
        upside_hint,
    );

    Some(ProfitMoveRecommendation {
        action_label: "Orb of Alchemy".to_string(),
        expected_post_price_ex: exp_post,
        expected_value_gain_ex: gain,
        cost_ex,
        cost_label,
        net_profit_ex: net_profit,
        profit_prob,
        upside_price_ex: upside,
        verdict,
        owned_all,
        missing_mats,
        summary,
        risk_note: format!("✓ Safe: upgrades Normal base to {total_mods}-mod Rare"),
        provenance: prov,
        verification: ProfitVerificationState::MlEstimate,
        ood_reason: None,
        ml_post_price_ex: exp_post,
        post_family_sigma: rp.avg_sigma.max(rs.avg_sigma),
        post_iqr_ln: rp.avg_iqr.max(rs.avg_iqr),
        verified_comp_count: None,
        verified_total_matches: None,
        verified_trade_url: None,
        verify_probe: top_probe,
    })
}

pub(super) fn weighted_quantile_price(dist: &[(f64, f64)], q: f64) -> f64 {
    if dist.is_empty() {
        return 0.0;
    }
    let mut sorted = dist.to_vec();
    sorted.sort_by(|a, b| a.1.total_cmp(&b.1));
    let tot: f64 = sorted.iter().map(|(p, _)| *p).sum();
    if tot <= 0.0 {
        return sorted.last().map_or(0.0, |(_, px)| *px);
    }
    let target = tot * q.clamp(0.0, 1.0);
    let mut acc = 0.0;
    for (p, px) in &sorted {
        acc += *p;
        if acc >= target {
            return *px;
        }
    }
    sorted.last().map_or(0.0, |(_, px)| *px)
}
