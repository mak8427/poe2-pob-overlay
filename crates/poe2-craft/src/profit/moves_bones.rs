//! Abyssal Bone (Preserved / Ancient) and Well of Souls Unveil / Abyssal Echoes
//! expected market-profit evaluators.

use super::orchestrator::resolve_mats_cost;
use super::strata::{
    GroupMaxLevels, MarketMod, SideStrata, build_side_strata, stratum_distribution_for_roll,
    weighted_quantile_price,
};
use super::v3_mutate::remove_mod_from_v3_extract;
use super::verify::classify_profit_verdict;
use super::{
    ProfitMoveRecommendation, ProfitVerificationState, ProfitVerifyProbe, format_ex_compact,
    format_signed_ex,
};
use crate::data::AffixSlot;
use crate::item_state::{CraftItemState, ResolvedCraftMod};
use crate::rules::{
    AbyssalBoneTier, CraftAction, DesecrateApplyOmens, RulesConfig, SideOmen,
    abyssal_echoes_optimal_stopping, validate_action,
};
use crate::wallet::WalletState;
use crate::weights::WeightProvenance;
use poe2_price::economy::EconomySnapshot;
use poe2_price::model_v3::{V3Prediction, V3RawExtract};

/// Evaluates Abyssal Bone best-of-`choices` unveil (`choices = 3`) using exact per-side order
/// statistics `P(max_of_k = x_i) = F(i)^k - F(i-1)^k` (computed separately on Prefix and Suffix
/// and blended 50/50 when both sides are open!).
#[allow(clippy::too_many_arguments)]
pub(super) fn evaluate_unveil_bone_profit(
    action_label: &str,
    mats: &[(&str, u32)],
    mods: &[MarketMod<'_>],
    group_max_lvl: &GroupMaxLevels<'_>,
    strata: &SideStrata,
    allowed_slots: &[AffixSlot],
    floor: Option<u8>,
    choices: u32,
    current_price_ex: f64,
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    live_div: f64,
    risk_note: &str,
) -> Option<ProfitMoveRecommendation> {
    let max_of_k = |mut dist: Vec<(f64, f64)>| -> Vec<(f64, f64)> {
        dist.sort_by(|a, b| a.1.total_cmp(&b.1));
        let mut out: Vec<(f64, f64)> = Vec::with_capacity(dist.len());
        let mut cdf = 0.0f64;
        for &(p, px) in &dist {
            let prev_cdf = cdf;
            cdf = (cdf + p).min(1.0);
            let p_max = (cdf.powi(choices as i32) - prev_cdf.powi(choices as i32)).max(0.0);
            if p_max > 0.0 {
                out.push((p_max, px));
            }
        }
        out
    };

    let rp = if allowed_slots.contains(&AffixSlot::Prefix) {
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
    let rs = if allowed_slots.contains(&AffixSlot::Suffix) {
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
    let has_p = rp.as_ref().is_some_and(|r| !r.dist.is_empty());
    let has_s = rs.as_ref().is_some_and(|r| !r.dist.is_empty());
    if !has_p && !has_s {
        return None;
    }

    let (cost_ex, cost_label, owned_all, missing_mats) =
        resolve_mats_cost(mats, wallet, economy, live_div)?;

    let (max_dist, prov, top_sample, mut top_probe, avg_sigma, avg_iqr) = match (has_p, has_s) {
        (true, true) => {
            let rp = rp.unwrap();
            let rs = rs.unwrap();
            let max_p_px = rp.dist.iter().map(|(_, x)| *x).fold(0.0, f64::max);
            let max_s_px = rs.dist.iter().map(|(_, x)| *x).fold(0.0, f64::max);
            let mp = max_of_k(rp.dist);
            let ms = max_of_k(rs.dist);
            let p_top_m = mp.last().map_or(0.0, |(p, _)| *p);
            let s_top_m = ms.last().map_or(0.0, |(p, _)| *p);
            let mut blended = Vec::with_capacity(mp.len() + ms.len());
            for (p, px) in mp {
                blended.push((0.5 * p, px));
            }
            for (p, px) in ms {
                blended.push((0.5 * p, px));
            }
            let best_samp = if max_p_px >= max_s_px {
                rp.top_sample.or(rs.top_sample)
            } else {
                rs.top_sample.or(rp.top_sample)
            };
            let mut best_probe = if max_p_px >= max_s_px {
                rp.top_probe.or(rs.top_probe)
            } else {
                rs.top_probe.or(rp.top_probe)
            };
            if let Some(ref mut pr) = best_probe {
                pr.probe_stratum_prob = (0.5
                    * if max_p_px >= max_s_px {
                        p_top_m
                    } else {
                        s_top_m
                    })
                .clamp(0.02, 1.0);
            }
            (
                blended,
                rp.prov.combine(rs.prov),
                best_samp,
                best_probe,
                rp.avg_sigma.max(rs.avg_sigma),
                rp.avg_iqr.max(rs.avg_iqr),
            )
        }
        (true, false) => {
            let rp = rp.unwrap();
            let mp = max_of_k(rp.dist);
            let p_top_m = mp.last().map_or(0.0, |(p, _)| *p);
            let mut pr_opt = rp.top_probe;
            if let Some(ref mut pr) = pr_opt {
                pr.probe_stratum_prob = p_top_m.clamp(0.02, 1.0);
            }
            (mp, rp.prov, rp.top_sample, pr_opt, rp.avg_sigma, rp.avg_iqr)
        }
        (false, true) => {
            let rs = rs.unwrap();
            let ms = max_of_k(rs.dist);
            let s_top_m = ms.last().map_or(0.0, |(p, _)| *p);
            let mut pr_opt = rs.top_probe;
            if let Some(ref mut pr) = pr_opt {
                pr.probe_stratum_prob = s_top_m.clamp(0.02, 1.0);
            }
            (ms, rs.prov, rs.top_sample, pr_opt, rs.avg_sigma, rs.avg_iqr)
        }
        (false, false) => return None,
    };

    let exp_post: f64 = max_dist.iter().map(|(p, px)| p * px).sum();
    let profit_prob: f64 = max_dist
        .iter()
        .filter(|(_, px)| *px - current_price_ex - cost_ex > 0.0)
        .map(|(p, _)| *p)
        .sum::<f64>()
        .clamp(0.0, 1.0);
    let upside = weighted_quantile_price(&max_dist, 0.90).max(exp_post);
    let gain = exp_post - current_price_ex;
    let net_profit = gain - cost_ex;
    let verdict = classify_profit_verdict(net_profit, profit_prob, current_price_ex, cost_ex);

    let upside_hint = top_sample
        .map(|s| {
            format!(
                " · best of {choices} (e.g. {s} ~{})",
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

    if let Some(ref mut pr) = top_probe
        && pr.probe_stratum_prob <= 0.0
    {
        pr.probe_stratum_prob = 0.25;
    }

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

/// Evaluates `Well of Souls Unveil + Omen of Abyssal Echoes` using exact Bellman optimal stopping
/// (`E[max(V_1, E[V_2])]` via `abyssal_echoes_optimal_stopping`).
#[allow(clippy::too_many_arguments)]
pub(super) fn evaluate_unveil_echoes_profit(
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
) -> Option<ProfitMoveRecommendation> {
    let max3 = |mut dist: Vec<(f64, f64)>| -> Vec<(f64, f64)> {
        dist.sort_by(|a, b| a.1.total_cmp(&b.1));
        let mut out: Vec<(f64, f64)> = Vec::with_capacity(dist.len());
        let mut cdf = 0.0f64;
        for &(p, px) in &dist {
            let prev_cdf = cdf;
            cdf = (cdf + p).min(1.0);
            let p_max = (cdf.powi(3) - prev_cdf.powi(3)).max(0.0);
            if p_max > 0.0 {
                out.push((p_max, px));
            }
        }
        out
    };
    // Never pool Prefix and Suffix together into one 3-choice unveil when the slot is unknown
    // (a Well of Souls unveil always draws 3 choices from one side: 50% Prefix / 50% Suffix).
    let has_p = allowed_slots.contains(&AffixSlot::Prefix);
    let has_s = allowed_slots.contains(&AffixSlot::Suffix);
    let (cost_ex, cost_label, owned_all, missing_mats) =
        resolve_mats_cost(mats, wallet, economy, live_div)?;

    struct EchoesSideEval {
        ev: f64,
        keep_threshold: f64,
        p_win: f64,
        upside: f64,
        prov: WeightProvenance,
        probe: Option<ProfitVerifyProbe>,
        avg_sigma: f64,
        avg_iqr: f64,
    }
    let eval_side = |slot: AffixSlot| -> Option<EchoesSideEval> {
        let roll = stratum_distribution_for_roll(mods, group_max_lvl, strata, &[slot], floor);
        if roll.dist.is_empty() {
            return None;
        }
        let weights_v: Vec<f64> = roll.dist.iter().map(|(p, _)| *p).collect();
        let utils_v: Vec<f64> = roll.dist.iter().map(|(_, px)| *px).collect();
        let d3 = max3(roll.dist);
        let stop = abyssal_echoes_optimal_stopping(&weights_v, &utils_v);
        let p_win_1: f64 = d3
            .iter()
            .filter(|(_, px)| *px - current_price_ex - cost_ex > 0.0)
            .map(|(p, _)| *p)
            .sum::<f64>()
            .clamp(0.0, 1.0);
        let p_win = (1.0 - (1.0 - p_win_1).powi(2)).clamp(0.0, 1.0);
        let up = weighted_quantile_price(&d3, 0.90).max(stop.ev_with_echoes);
        let mut pr_opt = roll.top_probe;
        if let Some(ref mut pr) = pr_opt {
            let p_top = d3.last().map_or(0.15, |(p, _)| *p);
            pr.probe_stratum_prob = (1.0 - (1.0 - p_top).powi(2)).clamp(0.02, 1.0);
        }
        Some(EchoesSideEval {
            ev: stop.ev_with_echoes,
            keep_threshold: stop.keep_threshold,
            p_win,
            upside: up,
            prov: roll.prov,
            probe: pr_opt,
            avg_sigma: roll.avg_sigma,
            avg_iqr: roll.avg_iqr,
        })
    };

    let rp = if has_p {
        eval_side(AffixSlot::Prefix)
    } else {
        None
    };
    let rs = if has_s {
        eval_side(AffixSlot::Suffix)
    } else {
        None
    };
    let (exp_post, keep_threshold, profit_prob, upside, prov, top_probe, avg_sigma, avg_iqr) =
        match (rp, rs) {
            (Some(a), Some(b)) => (
                0.5 * (a.ev + b.ev),
                0.5 * (a.keep_threshold + b.keep_threshold),
                0.5 * (a.p_win + b.p_win),
                a.upside.max(b.upside),
                a.prov.combine(b.prov),
                match (a.probe, b.probe) {
                    (Some(pa), Some(pb)) => Some(if pa.ml_probe_price_ex >= pb.ml_probe_price_ex {
                        pa
                    } else {
                        pb
                    }),
                    (Some(pa), None) => Some(pa),
                    (None, Some(pb)) => Some(pb),
                    (None, None) => None,
                },
                a.avg_sigma.max(b.avg_sigma),
                a.avg_iqr.max(b.avg_iqr),
            ),
            (Some(a), None) => (
                a.ev,
                a.keep_threshold,
                a.p_win,
                a.upside,
                a.prov,
                a.probe,
                a.avg_sigma,
                a.avg_iqr,
            ),
            (None, Some(b)) => (
                b.ev,
                b.keep_threshold,
                b.p_win,
                b.upside,
                b.prov,
                b.probe,
                b.avg_sigma,
                b.avg_iqr,
            ),
            (None, None) => return None,
        };
    let gain = exp_post - current_price_ex;
    let net_profit = gain - cost_ex;
    let verdict = classify_profit_verdict(net_profit, profit_prob, current_price_ex, cost_ex);
    let summary = format!(
        "Reroll below ~{} · Now {} · After {} ({} val, -{} cost, {} net, {}% win)",
        format_ex_compact(keep_threshold, live_div),
        format_ex_compact(current_price_ex, live_div),
        format_ex_compact(exp_post, live_div),
        format_signed_ex(gain, live_div),
        format_ex_compact(cost_ex, live_div),
        format_signed_ex(net_profit, live_div),
        (profit_prob * 100.0).round() as u32,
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
        risk_note: "✓ Safe: 1-time Well of Souls reroll if first 3 choices miss".to_string(),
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

/// Evaluates Abyssal Bones on a full 6-mod Rare (uniformly replacing 1 non-fractured mod on the
/// targeted side with a 3-choice Desecrated unveil!).
#[allow(clippy::too_many_arguments)]
pub(super) fn evaluate_full_rare_bones_profit(
    base_ext: &V3RawExtract,
    base_pred: V3Prediction,
    base_cal_ln: f64,
    item: &CraftItemState,
    bone_pool: &[MarketMod<'_>],
    bone_max_lvl: &GroupMaxLevels<'_>,
    pres_name: &str,
    anc_name: &str,
    current_price_ex: f64,
    price_cap: f64,
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    live_div: f64,
    rules_cfg: &RulesConfig,
    out: &mut Vec<ProfitMoveRecommendation>,
) {
    let removable: Vec<&ResolvedCraftMod> = item
        .explicit_mods
        .iter()
        .filter(|m| !m.is_fractured)
        .collect();
    if removable.is_empty() {
        return;
    }
    let stripped: Vec<(AffixSlot, V3RawExtract)> = removable
        .iter()
        .map(|rm| (rm.slot, remove_mod_from_v3_extract(base_ext, rm)))
        .collect();
    // Precompute SideStrata ONCE per removable mod (outside the Preserved/Ancient loop!) so we
    // both eliminate 2x redundant ML calls AND take the true uniform average across EVERY
    // removable mod on the target side(s) rather than cherry-picking `rem[0]`.
    let precomputed_strata: Vec<(AffixSlot, SideStrata)> = stripped
        .iter()
        .map(|(slot, ext)| {
            let st = build_side_strata(
                item,
                ext,
                base_pred,
                base_cal_ln,
                None,
                Some(*slot),
                bone_pool,
                true,
                live_div,
                price_cap,
            );
            (*slot, st)
        })
        .collect();

    for (tier, bone_name, floor) in [
        (AbyssalBoneTier::Preserved, pres_name, None),
        (AbyssalBoneTier::Ancient, anc_name, Some(40u8)),
    ] {
        for necro in [None, Some(SideOmen::Sinistral), Some(SideOmen::Dextral)] {
            let act = CraftAction::DesecrateApply {
                bone: tier,
                omens: DesecrateApplyOmens {
                    necromancy: necro,
                    lord: None,
                },
            };
            if !validate_action(item, &act, *rules_cfg).legal {
                continue;
            }
            let matching: Vec<&(AffixSlot, SideStrata)> = precomputed_strata
                .iter()
                .filter(|(slot, _)| match necro {
                    Some(SideOmen::Sinistral) => *slot == AffixSlot::Prefix,
                    Some(SideOmen::Dextral) => *slot == AffixSlot::Suffix,
                    None => true,
                })
                .collect();
            if matching.is_empty() {
                continue;
            }
            let (lbl, mats, risk): (String, Vec<(&str, u32)>, &str) = match necro {
                None => (
                    bone_name.to_string(),
                    vec![(bone_name, 1)],
                    "Replaces 1 random non-fractured mod with a 3-choice Desecrated unveil",
                ),
                Some(SideOmen::Sinistral) => (
                    format!("{bone_name} + Sinistral Necromancy"),
                    vec![(bone_name, 1), ("Omen of Sinistral Necromancy", 1)],
                    "Replaces 1 random Prefix with a 3-choice Desecrated Prefix",
                ),
                Some(SideOmen::Dextral) => (
                    format!("{bone_name} + Dextral Necromancy"),
                    vec![(bone_name, 1), ("Omen of Dextral Necromancy", 1)],
                    "Replaces 1 random Suffix with a 3-choice Desecrated Suffix",
                ),
            };
            let mut sub_recs: Vec<ProfitMoveRecommendation> = Vec::with_capacity(matching.len());
            for (slot, strata) in &matching {
                if let Some(rec) = evaluate_unveil_bone_profit(
                    &lbl,
                    &mats,
                    bone_pool,
                    bone_max_lvl,
                    strata,
                    &[*slot],
                    floor,
                    3,
                    current_price_ex,
                    wallet,
                    economy,
                    live_div,
                    risk,
                ) {
                    sub_recs.push(rec);
                }
            }
            if sub_recs.is_empty() {
                continue;
            }
            let n = sub_recs.len() as f64;
            let avg_post: f64 = sub_recs
                .iter()
                .map(|r| r.expected_post_price_ex)
                .sum::<f64>()
                / n;
            let avg_prob: f64 = sub_recs.iter().map(|r| r.profit_prob).sum::<f64>() / n;
            let avg_sigma: f64 = sub_recs.iter().map(|r| r.post_family_sigma).sum::<f64>() / n;
            let avg_iqr: f64 = sub_recs.iter().map(|r| r.post_iqr_ln).sum::<f64>() / n;
            let max_upside: f64 = sub_recs
                .iter()
                .map(|r| r.upside_price_ex)
                .fold(avg_post, f64::max);
            let best_probe = sub_recs
                .iter()
                .filter_map(|r| r.verify_probe.clone())
                .max_by(|a, b| a.ml_probe_price_ex.total_cmp(&b.ml_probe_price_ex));
            let mut merged = sub_recs.swap_remove(0);
            merged.expected_post_price_ex = avg_post;
            merged.ml_post_price_ex = avg_post;
            merged.expected_value_gain_ex = avg_post - current_price_ex;
            merged.net_profit_ex = merged.expected_value_gain_ex - merged.cost_ex;
            merged.profit_prob = avg_prob.clamp(0.0, 1.0);
            merged.upside_price_ex = max_upside;
            merged.post_family_sigma = avg_sigma;
            merged.post_iqr_ln = avg_iqr;
            merged.verdict = classify_profit_verdict(
                merged.net_profit_ex,
                merged.profit_prob,
                current_price_ex,
                merged.cost_ex,
            );
            merged.verify_probe = best_probe;
            merged.summary = format!(
                "Now {} · After {} ({} val, -{} cost, {} net, {}% win)",
                format_ex_compact(current_price_ex, live_div),
                format_ex_compact(merged.expected_post_price_ex, live_div),
                format_signed_ex(merged.expected_value_gain_ex, live_div),
                format_ex_compact(merged.cost_ex, live_div),
                format_signed_ex(merged.net_profit_ex, live_div),
                (merged.profit_prob * 100.0).round() as u32,
            );
            out.push(merged);
        }
    }
}
