//! Chaos + Whittling/Erasure, Fracturing Orb, Annulment, and Quality/Socket value-add
//! market-profit evaluators.

use super::orchestrator::{resolve_mats_cost, short_mod_snippet};
use super::strata::{
    GroupMaxLevels, MarketMod, SideStrata, build_market_mod, build_side_strata,
    compute_group_max_levels, evaluate_stratified_single_roll,
};
use super::v3_mutate::{normalize_mod_for_match, remove_mod_from_v3_extract};
use super::verify::{classify_profit_verdict, render_post_craft_clipboard, v3_pred_post_lcb};
use super::{
    ProfitMoveRecommendation, ProfitVerificationState, ProfitVerifyProbe, format_ex_compact,
    format_signed_ex,
};
use crate::data::{AffixSlot, CraftPool, EligibleMod, ModPoolKind};
use crate::item_state::CraftItemState;
use crate::rules::{
    AnnulOmen, ChaosOmens, CraftAction, CurrencyOrb, RulesConfig, SideOmen,
    annul_removal_distribution, chaos_add_possible_slots, chaos_removal_distribution,
    evaluate_fracturing_orb, orb_level_floor, validate_action,
};
use crate::wallet::WalletState;
use crate::weights::{WeightProvenance, WeightTable};
use poe2_core::item_text::clean_mod_line;
use poe2_price::economy::EconomySnapshot;
use poe2_price::model_v3::{V3EvalMode, V3Prediction, V3RawExtract, evaluate_v3_raw_mode};
use std::collections::{HashMap, HashSet};

/// Evaluates `Chaos / Greater Chaos / Perfect Chaos` with `Omen of Whittling` (including
/// `Sinistral/Dextral Erasure` and tied lowest-iLv mods!) plus standalone `Sinistral/Dextral Erasure`.
#[allow(clippy::too_many_arguments)]
pub(super) fn evaluate_whittling_and_erasure_profit(
    base_ext: &V3RawExtract,
    base_pred: V3Prediction,
    base_cal_ln: f64,
    pool: &CraftPool,
    item: &CraftItemState,
    precomputed_eligible: &[EligibleMod<'_>],
    item_pool_mods: &[MarketMod<'_>],
    existing_groups: &HashSet<&str>,
    weights: &WeightTable,
    base_bucket: &str,
    current_price_ex: f64,
    price_cap: f64,
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    live_div: f64,
    rules_cfg: &RulesConfig,
    out: &mut Vec<ProfitMoveRecommendation>,
) {
    let plain_w = item.whittling_target();
    let modes: [(bool, Option<SideOmen>, &str); 5] = [
        (true, None, "Omen of Whittling"),
        (true, Some(SideOmen::Sinistral), "Whittling + Sinistral Erasure"),
        (true, Some(SideOmen::Dextral), "Whittling + Dextral Erasure"),
        (false, Some(SideOmen::Sinistral), "Omen of Sinistral Erasure"),
        (false, Some(SideOmen::Dextral), "Omen of Dextral Erasure"),
    ];

    for (use_whittle, erasure, omen_lbl) in modes {
        if use_whittle {
            let assess = match erasure {
                Some(SideOmen::Sinistral) => item.whittling_with_erasure_target(AffixSlot::Prefix),
                Some(SideOmen::Dextral) => item.whittling_with_erasure_target(AffixSlot::Suffix),
                None => plain_w.clone(),
            };
            if assess.blocked_by_unrevealed_desecrated
                || assess.is_ambiguous
                || assess.target_indices.is_empty()
            {
                continue;
            }
            if erasure.is_some()
                && !plain_w.is_ambiguous
                && assess.target_indices == plain_w.target_indices
            {
                continue;
            }
        }
        let omens = ChaosOmens {
            whittling: use_whittle,
            erasure,
        };
        let rem_dist = chaos_removal_distribution(item, omens);
        if rem_dist.is_empty() {
            continue;
        }
        // Evaluate EVERY removable mod in `rem_dist` and weight-average the post-removal outcome
        // distributions by `p_rem` (never cherry-picking `rem_dist[0]`!).
        let first_rem_line = item
            .explicit_mods
            .get(rem_dist[0].0)
            .map(|m| short_mod_snippet(&m.line))
            .unwrap_or_default();
        let risk = if use_whittle && rem_dist.len() == 1 {
            format!("⚒ Removes lowest-iLv mod ({first_rem_line})")
        } else if use_whittle {
            format!("⚠ Removes 1 of {} tied lowest-iLv mods", rem_dist.len())
        } else {
            format!(
                "⚠ Removes 1 random {} (1-in-{})",
                erasure.map_or("mod", |s| s.target_slot().short_label()),
                rem_dist.len()
            )
        };

        // Precompute any per-removal custom eligible pools BEFORE borrowing into `per_rem`
        // so `MarketMod<'_>` borrows outlive the entire orb loop cleanly.
        let mut owned_eligs: Vec<Option<Vec<EligibleMod<'_>>>> = Vec::with_capacity(rem_dist.len());
        for &(rem_idx, _) in &rem_dist {
            let Some(rem_mod) = item.explicit_mods.get(rem_idx) else {
                owned_eligs.push(None);
                continue;
            };
            if rem_mod.added_tags.is_empty() {
                owned_eligs.push(None);
            } else {
                let mut post_tags: HashSet<String> =
                    if let Some(base) = pool.find_base(&item.base_name) {
                        pool.base_tags_iter(base).map(str::to_string).collect()
                    } else {
                        let mut t = item.effective_tags.clone();
                        for tag in &rem_mod.added_tags {
                            t.remove(tag);
                        }
                        t
                    };
                for (idx, m) in item.explicit_mods.iter().enumerate() {
                    if idx != rem_idx {
                        for tag in &m.added_tags {
                            post_tags.insert(tag.clone());
                        }
                    }
                }
                let ilvl = if item.ilvl > 0 { item.ilvl } else { 82 };
                let is_jewel = item.item_type.eq_ignore_ascii_case("Jewel");
                let pools: &[ModPoolKind] = if is_jewel {
                    &[ModPoolKind::Jewel]
                } else {
                    &[ModPoolKind::Item]
                };
                let post_tag_refs: HashSet<&str> = post_tags.iter().map(String::as_str).collect();
                owned_eligs.push(Some(
                    pool.eligible_mods_for_item(&post_tag_refs, ilvl, pools, None, !is_jewel),
                ));
            }
        }

        struct RemTargetStrata<'a> {
            p_rem: f64,
            w_pool: Vec<MarketMod<'a>>,
            w_max_lvl: GroupMaxLevels<'a>,
            w_strata: SideStrata,
            add_slots: Vec<AffixSlot>,
        }
        let mut per_rem: Vec<RemTargetStrata<'_>> = Vec::with_capacity(rem_dist.len());
        for (ri, &(rem_idx, p_rem)) in rem_dist.iter().enumerate() {
            let Some(rem_mod) = item.explicit_mods.get(rem_idx) else {
                continue;
            };
            let add_slots = chaos_add_possible_slots(item, rem_mod.slot);
            if add_slots.is_empty() {
                continue;
            }
            let post_rem_ext = remove_mod_from_v3_extract(base_ext, rem_mod);
            let mut rem_existing = existing_groups.clone();
            if !rem_mod.group.is_empty() {
                rem_existing.remove(rem_mod.group.as_str());
            }
            let w_pool: Vec<MarketMod<'_>> = if let Some(ref owned_elig) = owned_eligs[ri] {
                owned_elig
                    .iter()
                    .filter(|em| {
                        em.mod_entry.group.is_empty()
                            || !rem_existing.contains(em.mod_entry.group.as_str())
                    })
                    .map(|em| build_market_mod(em, weights, &item.item_type, base_bucket))
                    .collect()
            } else {
                let mut mods = item_pool_mods.to_vec();
                if !rem_mod.group.is_empty() && !rem_existing.contains(rem_mod.group.as_str()) {
                    for em in precomputed_eligible {
                        if em.mod_entry.pool != ModPoolKind::Veiled
                            && em.mod_entry.group == rem_mod.group
                        {
                            mods.push(build_market_mod(em, weights, &item.item_type, base_bucket));
                        }
                    }
                }
                mods
            };
            let w_max_lvl = compute_group_max_levels(&w_pool);
            let w_only_side = (add_slots.len() == 1).then_some(add_slots[0]);
            let w_strata = build_side_strata(
                item,
                &post_rem_ext,
                base_pred,
                base_cal_ln,
                None,
                w_only_side,
                &w_pool,
                false,
                live_div,
                price_cap,
            );
            per_rem.push(RemTargetStrata {
                p_rem,
                w_pool,
                w_max_lvl,
                w_strata,
                add_slots,
            });
        }
        if per_rem.is_empty() {
            continue;
        }

        for (orb, orb_mat, orb_short) in [
            (CurrencyOrb::Chaos, "Chaos Orb", "Chaos"),
            (CurrencyOrb::GreaterChaos, "Greater Chaos Orb", "Greater Chaos"),
            (CurrencyOrb::PerfectChaos, "Perfect Chaos Orb", "Perfect Chaos"),
        ] {
            let act = CraftAction::Chaos { orb, omens };
            if !validate_action(item, &act, *rules_cfg).legal {
                continue;
            }
            let mut mats: Vec<(&str, u32)> = vec![(orb_mat, 1)];
            if use_whittle {
                mats.push(("Omen of Whittling", 1));
            }
            if let Some(s) = erasure {
                mats.push((
                    match s {
                        SideOmen::Sinistral => "Omen of Sinistral Erasure",
                        SideOmen::Dextral => "Omen of Dextral Erasure",
                    },
                    1,
                ));
            }
            let lbl = format!("{orb_short} + {omen_lbl}");
            let mut weighted_recs: Vec<(f64, ProfitMoveRecommendation)> =
                Vec::with_capacity(per_rem.len());
            for rt in &per_rem {
                if let Some(rec) = evaluate_stratified_single_roll(
                    &lbl,
                    &mats,
                    &rt.w_pool,
                    &rt.w_max_lvl,
                    &rt.w_strata,
                    &rt.add_slots,
                    orb_level_floor(orb),
                    current_price_ex,
                    wallet,
                    economy,
                    live_div,
                    &risk,
                ) {
                    weighted_recs.push((rt.p_rem, rec));
                }
            }
            if weighted_recs.is_empty() {
                continue;
            }
            if weighted_recs.len() == 1 {
                out.push(weighted_recs.swap_remove(0).1);
            } else {
                let p_sum: f64 = weighted_recs.iter().map(|(p, _)| *p).sum::<f64>().max(1e-9);
                let avg_post: f64 = weighted_recs
                    .iter()
                    .map(|(p, r)| (*p / p_sum) * r.expected_post_price_ex)
                    .sum();
                let avg_prob: f64 = weighted_recs
                    .iter()
                    .map(|(p, r)| (*p / p_sum) * r.profit_prob)
                    .sum();
                let avg_sigma: f64 = weighted_recs
                    .iter()
                    .map(|(p, r)| (*p / p_sum) * r.post_family_sigma)
                    .sum();
                let avg_iqr: f64 = weighted_recs
                    .iter()
                    .map(|(p, r)| (*p / p_sum) * r.post_iqr_ln)
                    .sum();
                let max_upside: f64 = weighted_recs
                    .iter()
                    .map(|(_, r)| r.upside_price_ex)
                    .fold(avg_post, f64::max);
                let best_probe = weighted_recs
                    .iter()
                    .filter_map(|(_, r)| r.verify_probe.clone())
                    .max_by(|a, b| a.ml_probe_price_ex.total_cmp(&b.ml_probe_price_ex));
                let mut merged = weighted_recs.swap_remove(0).1;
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
}

/// Evaluates `Fracturing Orb` EV by simulating fracturing each eligible explicit modifier and
/// taking the exact uniform expectation across `fracturable_mod_indices`.
#[allow(clippy::too_many_arguments)]
pub(super) fn evaluate_fracturing_orb_profit(
    base_ext: &V3RawExtract,
    base_pred: V3Prediction,
    base_cal_ln: f64,
    item: &CraftItemState,
    current_price_ex: f64,
    price_cap: f64,
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    live_div: f64,
    rules_cfg: &RulesConfig,
    out: &mut Vec<ProfitMoveRecommendation>,
) {
    if !validate_action(item, &CraftAction::Fracture, *rules_cfg).legal {
        return;
    }
    let frac = evaluate_fracturing_orb(item);
    if !frac.eligible || frac.fracturable_mod_indices.is_empty() {
        return;
    }
    let Some((cost_ex, cost_label, owned_all, missing_mats)) =
        resolve_mats_cost(&[("Fracturing Orb", 1)], wallet, economy, live_div)
    else {
        return;
    };
    let n = frac.fracturable_mod_indices.len();
    let p_each = 1.0 / (n as f64);
    let mut outcomes: Vec<(f64, f64)> = Vec::with_capacity(n);
    let mut sum_sigma = 0.0f64;
    let mut sum_iqr = 0.0f64;
    let mut best_probe: Option<(f64, ProfitVerifyProbe)> = None;
    let mut best_line = String::new();
    for &idx in &frac.fracturable_mod_indices {
        let Some(m) = item.explicit_mods.get(idx) else {
            continue;
        };
        let mut sim = base_ext.clone();
        sim.fractured = true;
        // Move matching mod line from pure_exp_mods -> frac_mods
        let norm_t = normalize_mod_for_match(&m.line);
        if let Some(pos) = sim
            .pure_exp_mods
            .iter()
            .position(|l| normalize_mod_for_match(l) == norm_t)
        {
            let moved = sim.pure_exp_mods.remove(pos);
            sim.frac_mods.push(moved);
        } else {
            sim.frac_mods.push(clean_mod_line(&m.line));
        }
        if let Some(pred) = evaluate_v3_raw_mode(&sim, V3EvalMode::RawPointOnly) {
            let (fair, _, fam_sig, iqr) =
                v3_pred_post_lcb(pred, base_pred, live_div, base_cal_ln, price_cap, item.ilvl);
            if fair.is_finite() && fair > 0.0 {
                outcomes.push((p_each, fair));
                sum_sigma += p_each * fam_sig;
                sum_iqr += p_each * iqr;
                if best_probe.as_ref().is_none_or(|(bp, _)| fair > *bp) {
                    best_line = short_mod_snippet(&m.line);
                    best_probe = Some((
                        fair,
                        ProfitVerifyProbe {
                            post_clipboard: render_post_craft_clipboard(item, &sim),
                            forced_mod_lines: vec![clean_mod_line(&m.line)],
                            is_anchor_ratio: true,
                            is_deterministic_mod: false,
                            ml_probe_price_ex: fair,
                            probe_stratum_prob: p_each,
                            probe_label: format!("Fractured {best_line}"),
                            category: sim.category.clone(),
                            base_name: item.base_name.clone(),
                            ilvl: sim.ilvl.clamp(0, 100) as u8,
                        },
                    ));
                }
            }
        }
    }
    if outcomes.is_empty() {
        return;
    }
    let p_sum: f64 = outcomes.iter().map(|(p, _)| *p).sum();
    let exp_post: f64 = outcomes.iter().map(|(p, px)| (p / p_sum) * px).sum();
    let profit_prob: f64 = outcomes
        .iter()
        .filter(|(_, px)| *px - current_price_ex - cost_ex > 0.0)
        .map(|(p, _)| *p / p_sum)
        .sum::<f64>()
        .clamp(0.0, 1.0);
    let upside = outcomes
        .iter()
        .map(|(_, px)| *px)
        .fold(exp_post, f64::max);
    let gain = exp_post - current_price_ex;
    let net_profit = gain - cost_ex;
    let verdict = classify_profit_verdict(net_profit, profit_prob, current_price_ex, cost_ex);
    let odds_s = if frac.uses_unrevealed_desecrated_trick {
        "1-in-3 unrevealed Desecrated trick"
    } else {
        "uniform lock"
    };
    let summary = format!(
        "Fractures 1 of {n} mods ({odds_s}; top hit {best_line} ~{}) · Now {} · After {} ({} net)",
        format_ex_compact(upside, live_div),
        format_ex_compact(current_price_ex, live_div),
        format_ex_compact(exp_post, live_div),
        format_signed_ex(net_profit, live_div),
    );
    out.push(ProfitMoveRecommendation {
        action_label: "Fracturing Orb".to_string(),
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
        risk_note: format!("⚠ Permanent: {:.0}% per mod ({odds_s})", p_each * 100.0),
        provenance: WeightProvenance::Deterministic,
        verification: ProfitVerificationState::MlEstimate,
        ood_reason: None,
        ml_post_price_ex: exp_post,
        post_family_sigma: sum_sigma / p_sum,
        post_iqr_ln: sum_iqr / p_sum,
        verified_comp_count: None,
        verified_total_matches: None,
        verified_trade_url: None,
        verify_probe: best_probe.map(|(_, p)| p),
    });
}

/// Evaluates `Orb of Annulment` (`Omen of Light`, `Sinistral/Dextral Annulment`, and plain `Annul`).
#[allow(clippy::too_many_arguments)]
pub(super) fn evaluate_annul_profit(
    base_ext: &V3RawExtract,
    base_pred: V3Prediction,
    base_cal_ln: f64,
    item: &CraftItemState,
    current_price_ex: f64,
    price_cap: f64,
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    live_div: f64,
    rules_cfg: &RulesConfig,
    out: &mut Vec<ProfitMoveRecommendation>,
) {
    type AnnulSpec<'a> = (Option<AnnulOmen>, &'a str, &'a [(&'a str, u32)], &'a str);
    let omens_to_try: [AnnulSpec<'_>; 4] = [
        (
            Some(AnnulOmen::Light),
            "Orb of Annulment + Omen of Light",
            &[("Orb of Annulment", 1), ("Omen of Light", 1)],
            "✓ Safe: removes ONLY the Desecrated mod",
        ),
        (
            Some(AnnulOmen::SinistralAnnulment),
            "Orb of Annulment + Sinistral Annulment",
            &[("Orb of Annulment", 1), ("Omen of Sinistral Annulment", 1)],
            "⚠ Removes 1 random non-fractured Prefix",
        ),
        (
            Some(AnnulOmen::DextralAnnulment),
            "Orb of Annulment + Dextral Annulment",
            &[("Orb of Annulment", 1), ("Omen of Dextral Annulment", 1)],
            "⚠ Removes 1 random non-fractured Suffix",
        ),
        (
            None,
            "Orb of Annulment",
            &[("Orb of Annulment", 1)],
            "⚠ Removes 1 random non-fractured mod",
        ),
    ];
    // Memoize post-removal `POE2M4` evaluation by explicit mod index across all 4 Annul omens
    // (cuts up to 13 redundant ML calls down to <= 6 with bit-identical outcomes!).
    let mut annul_cache: HashMap<usize, Option<(f64, f64, f64)>> = HashMap::new();
    for (omen, label, mats, risk) in omens_to_try {
        if !validate_action(item, &CraftAction::Annul { omen }, *rules_cfg).legal {
            continue;
        }
        let dist = annul_removal_distribution(item, omen);
        if dist.is_empty() {
            continue;
        }
        let Some((cost_ex, cost_label, owned_all, missing_mats)) =
            resolve_mats_cost(mats, wallet, economy, live_div)
        else {
            continue;
        };
        let mut outcomes: Vec<(f64, f64)> = Vec::with_capacity(dist.len());
        let mut sum_sigma = 0.0f64;
        let mut sum_iqr = 0.0f64;
        for &(idx, p_rem) in &dist {
            let cached = *annul_cache.entry(idx).or_insert_with(|| {
                let rm = item.explicit_mods.get(idx)?;
                let sim = remove_mod_from_v3_extract(base_ext, rm);
                let pred = evaluate_v3_raw_mode(&sim, V3EvalMode::RawPointOnly)?;
                let (fair, _, fam_sig, iqr) = v3_pred_post_lcb(
                    pred,
                    base_pred,
                    live_div,
                    base_cal_ln,
                    price_cap,
                    item.ilvl,
                );
                (fair.is_finite() && fair > 0.0).then_some((fair, fam_sig, iqr))
            });
            if let Some((fair, fam_sig, iqr)) = cached {
                outcomes.push((p_rem, fair));
                sum_sigma += p_rem * fam_sig;
                sum_iqr += p_rem * iqr;
            }
        }
        if outcomes.is_empty() {
            continue;
        }
        let p_sum: f64 = outcomes.iter().map(|(p, _)| *p).sum();
        let exp_post: f64 = outcomes.iter().map(|(p, px)| (p / p_sum) * px).sum();
        let gain = exp_post - current_price_ex;
        let net_profit = gain - cost_ex;
        // Only surface Annul in Profit list if it's actually near break-even or positive (avoids crowding).
        if net_profit < -cost_ex * 0.5 && omen != Some(AnnulOmen::Light) {
            continue;
        }
        let profit_prob: f64 = outcomes
            .iter()
            .filter(|(_, px)| *px - current_price_ex - cost_ex > 0.0)
            .map(|(p, _)| *p / p_sum)
            .sum::<f64>()
            .clamp(0.0, 1.0);
        let upside = outcomes
            .iter()
            .map(|(_, px)| *px)
            .fold(exp_post, f64::max);
        let verdict = classify_profit_verdict(net_profit, profit_prob, current_price_ex, cost_ex);
        let summary = format!(
            "Now {} · After {} ({} val, -{} cost, {} net, {}% win)",
            format_ex_compact(current_price_ex, live_div),
            format_ex_compact(exp_post, live_div),
            format_signed_ex(gain, live_div),
            format_ex_compact(cost_ex, live_div),
            format_signed_ex(net_profit, live_div),
            (profit_prob * 100.0).round() as u32,
        );
        out.push(ProfitMoveRecommendation {
            action_label: label.to_string(),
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
            risk_note: risk.to_string(),
            provenance: WeightProvenance::Deterministic,
            verification: ProfitVerificationState::MlEstimate,
            ood_reason: None,
            ml_post_price_ex: exp_post,
            post_family_sigma: sum_sigma / p_sum,
            post_iqr_ln: sum_iqr / p_sum,
            verified_comp_count: None,
            verified_total_matches: None,
            verified_trade_url: None,
            verify_probe: None,
        });
    }
}

/// Evaluates cheap value-add finishers (`Quality -> 20%` and `Artificer's Orb` sockets) on
/// high-value unquality / unsocketed weapons & armour.
#[allow(clippy::too_many_arguments)]
pub(super) fn evaluate_quality_and_socket_value_add_profit(
    base_ext: &V3RawExtract,
    base_pred: V3Prediction,
    base_cal_ln: f64,
    item: &CraftItemState,
    current_price_ex: f64,
    price_cap: f64,
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    live_div: f64,
    out: &mut Vec<ProfitMoveRecommendation>,
) {
    if item.ilvl < 65 || current_price_ex < 3.0 {
        return;
    }
    let is_armour =
        base_ext.category.starts_with("armour.") && base_ext.category != "armour.quiver";
    let is_weapon = base_ext.category.starts_with("weapon.");
    if !is_armour && !is_weapon {
        return;
    }

    // 1. Quality to max_quality (20%) via Armourer's Scrap / Blacksmith's Whetstone / Arcanist's Etcher
    if item.max_quality >= 20 && item.quality < item.max_quality {
        let missing_q = (item.max_quality - item.quality) as u32;
        let q_mat = if is_armour {
            "Armourer's Scrap"
        } else if matches!(item.item_type.as_str(), "Wand" | "Staff" | "Sceptre") {
            "Arcanist's Etcher"
        } else {
            "Blacksmith's Whetstone"
        };
        if let Some((cost_ex, cost_label, owned_all, missing_mats)) =
            resolve_mats_cost(&[(q_mat, missing_q)], wallet, economy, live_div)
        {
            let mut sim = base_ext.clone();
            let old_mult = 1.0 + (sim.quality.max(0.0) / 100.0);
            let new_mult = 1.0 + (item.max_quality as f64 / 100.0);
            let ratio = new_mult / old_mult;
            sim.quality = item.max_quality as f64;
            if is_armour {
                sim.armour *= ratio;
                sim.evasion *= ratio;
                sim.prop_es *= ratio;
            } else if item.item_type.eq_ignore_ascii_case("Sceptre") {
                sim.prop_spirit *= ratio;
            } else if is_weapon {
                sim.phys_avg *= ratio;
            }
            if let Some(pred) = evaluate_v3_raw_mode(&sim, V3EvalMode::RawPointOnly) {
                let (fair, q75, fam_sig, iqr) = v3_pred_post_lcb(
                    pred,
                    base_pred,
                    live_div,
                    base_cal_ln,
                    price_cap,
                    item.ilvl,
                );
                let gain = fair - current_price_ex;
                let net_profit = gain - cost_ex;
                if net_profit > 0.50 {
                    let verdict = classify_profit_verdict(net_profit, 1.0, current_price_ex, cost_ex);
                    out.push(ProfitMoveRecommendation {
                        action_label: format!("Quality to {}% ({missing_q}× {q_mat})", item.max_quality),
                        expected_post_price_ex: fair,
                        expected_value_gain_ex: gain,
                        cost_ex,
                        cost_label,
                        net_profit_ex: net_profit,
                        profit_prob: 1.0,
                        upside_price_ex: q75.max(fair),
                        verdict,
                        owned_all,
                        missing_mats,
                        summary: format!(
                            "Guaranteed +{}% Quality · Now {} · After {} ({} val, -{} cost, {} net)",
                            missing_q,
                            format_ex_compact(current_price_ex, live_div),
                            format_ex_compact(fair, live_div),
                            format_signed_ex(gain, live_div),
                            format_ex_compact(cost_ex, live_div),
                            format_signed_ex(net_profit, live_div),
                        ),
                        risk_note: "✓ Safe: multiplicative local defence or physical DPS boost".to_string(),
                        provenance: WeightProvenance::Deterministic,
                        verification: ProfitVerificationState::MlEstimate,
                        ood_reason: None,
                        ml_post_price_ex: fair,
                        post_family_sigma: fam_sig,
                        post_iqr_ln: iqr,
                        verified_comp_count: None,
                        verified_total_matches: None,
                        verified_trade_url: None,
                        verify_probe: None,
                    });
                }
            }
        }
    }

    // 2. Artificer's Orb to max_sockets
    if item.max_sockets > 0 && item.sockets < item.max_sockets {
        let missing_s = (item.max_sockets - item.sockets) as u32;
        if let Some((cost_ex, cost_label, owned_all, missing_mats)) =
            resolve_mats_cost(&[("Artificer's Orb", missing_s)], wallet, economy, live_div)
        {
            let mut sim = base_ext.clone();
            sim.sockets = item.max_sockets as i64;
            if let Some(pred) = evaluate_v3_raw_mode(&sim, V3EvalMode::RawPointOnly) {
                let (fair, q75, fam_sig, iqr) = v3_pred_post_lcb(
                    pred,
                    base_pred,
                    live_div,
                    base_cal_ln,
                    price_cap,
                    item.ilvl,
                );
                let gain = fair - current_price_ex;
                let net_profit = gain - cost_ex;
                if net_profit > 0.50 {
                    let verdict = classify_profit_verdict(net_profit, 1.0, current_price_ex, cost_ex);
                    out.push(ProfitMoveRecommendation {
                        action_label: format!("Add {} Socket(s) (Artificer's Orb)", missing_s),
                        expected_post_price_ex: fair,
                        expected_value_gain_ex: gain,
                        cost_ex,
                        cost_label,
                        net_profit_ex: net_profit,
                        profit_prob: 1.0,
                        upside_price_ex: q75.max(fair),
                        verdict,
                        owned_all,
                        missing_mats,
                        summary: format!(
                            "Guaranteed +{} Socket(s) · Now {} · After {} ({} val, -{} cost, {} net)",
                            missing_s,
                            format_ex_compact(current_price_ex, live_div),
                            format_ex_compact(fair, live_div),
                            format_signed_ex(gain, live_div),
                            format_ex_compact(cost_ex, live_div),
                            format_signed_ex(net_profit, live_div),
                        ),
                        risk_note: "✓ Safe: unlocks Rune or Soul Core socket(s) before listing".to_string(),
                        provenance: WeightProvenance::Deterministic,
                        verification: ProfitVerificationState::MlEstimate,
                        ood_reason: None,
                        ml_post_price_ex: fair,
                        post_family_sigma: fam_sig,
                        post_iqr_ln: iqr,
                        verified_comp_count: None,
                        verified_total_matches: None,
                        verified_trade_url: None,
                        verify_probe: None,
                    });
                }
            }
        }
    }
}

