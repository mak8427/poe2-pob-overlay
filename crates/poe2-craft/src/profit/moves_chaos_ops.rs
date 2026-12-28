//! Chaos + Whittling/Erasure, Fracturing Orb, Annulment, and Quality/Socket value-add
//! market-profit evaluators.

use super::orchestrator::{resolve_mats_cost, short_mod_snippet};
use super::strata::{
    DeferredStratumProbe, GroupMaxLevels, MarketMod, SideStrata, SideStrataSpec, build_market_mods,
    build_side_strata_batch, compute_group_max_levels, eval_v3_raw_point_batch,
    evaluate_stratified_single_roll_deferred,
};
use super::v3_mutate::{StrippedExtsCache, normalize_mod_for_match, subtract_mod_line_by_skeleton};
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
    stripped_cache: &mut StrippedExtsCache<'_>,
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
        (
            true,
            Some(SideOmen::Sinistral),
            "Whittling + Sinistral Erasure",
        ),
        (true, Some(SideOmen::Dextral), "Whittling + Dextral Erasure"),
        (
            false,
            Some(SideOmen::Sinistral),
            "Omen of Sinistral Erasure",
        ),
        (false, Some(SideOmen::Dextral), "Omen of Dextral Erasure"),
    ];

    struct OrbPlan<'a> {
        orb: CurrencyOrb,
        lbl: String,
        mats: Vec<(&'a str, u32)>,
    }
    struct ModePlan<'a> {
        rem_dist: Vec<(usize, f64)>,
        risk: String,
        orbs: Vec<OrbPlan<'a>>,
    }

    // Stage 1: Pre-gate every mode and Chaos tier on legality + wallet affordability BEFORE
    // building pools or running ANY ML calls!
    let mut active_modes: Vec<ModePlan<'_>> = Vec::new();
    let mut needed_rem_indices: Vec<usize> = Vec::new();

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

        let mut orbs: Vec<OrbPlan<'_>> = Vec::new();
        for (orb, orb_mat, orb_short) in [
            (CurrencyOrb::Chaos, "Chaos Orb", "Chaos"),
            (
                CurrencyOrb::GreaterChaos,
                "Greater Chaos Orb",
                "Greater Chaos",
            ),
            (
                CurrencyOrb::PerfectChaos,
                "Perfect Chaos Orb",
                "Perfect Chaos",
            ),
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
            if resolve_mats_cost(&mats, wallet, economy, live_div).is_none() {
                continue;
            }
            orbs.push(OrbPlan {
                orb,
                lbl: format!("{orb_short} + {omen_lbl}"),
                mats,
            });
        }
        if orbs.is_empty() {
            continue;
        }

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

        for &(rem_idx, _) in &rem_dist {
            if !needed_rem_indices.contains(&rem_idx) {
                needed_rem_indices.push(rem_idx);
            }
        }
        active_modes.push(ModePlan {
            rem_dist,
            risk,
            orbs,
        });
    }

    if active_modes.is_empty() || needed_rem_indices.is_empty() {
        return;
    }

    // Stage 2: Hoist a single `rem_cache` across all 5 Whittling/Erasure modes so each unique
    // removable mod has its eligible pool, stripped extract, and SideStrata computed ONCE!
    let mut owned_eligs_by_idx: HashMap<usize, Vec<EligibleMod<'_>>> = HashMap::new();
    for &rem_idx in &needed_rem_indices {
        let Some(rem_mod) = item.explicit_mods.get(rem_idx) else {
            continue;
        };
        stripped_cache.ensure(rem_idx, rem_mod);
        if !rem_mod.added_tags.is_empty() {
            let mut post_tags: HashSet<String> = if let Some(base) = pool.find_base(&item.base_name)
            {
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
            owned_eligs_by_idx.insert(
                rem_idx,
                pool.eligible_mods_for_item(&post_tag_refs, ilvl, pools, None, !is_jewel),
            );
        }
    }

    struct RemTargetCache<'a> {
        w_pool: Vec<MarketMod<'a>>,
        w_max_lvl: GroupMaxLevels<'a>,
        add_slots: Vec<AffixSlot>,
        w_strata: Option<SideStrata>,
    }

    let mut rem_entries: Vec<(usize, RemTargetCache<'_>)> =
        Vec::with_capacity(needed_rem_indices.len());
    for &rem_idx in &needed_rem_indices {
        let Some(rem_mod) = item.explicit_mods.get(rem_idx) else {
            continue;
        };
        let add_slots = chaos_add_possible_slots(item, rem_mod.slot);
        if add_slots.is_empty() {
            continue;
        }
        if stripped_cache.get(rem_idx).is_none() {
            continue;
        }
        let mut rem_existing = existing_groups.clone();
        if !rem_mod.group.is_empty() {
            rem_existing.remove(rem_mod.group.as_str());
        }
        let w_pool: Vec<MarketMod<'_>> = if let Some(owned_elig) = owned_eligs_by_idx.get(&rem_idx)
        {
            build_market_mods(
                owned_elig.iter().filter(|em| {
                    em.mod_entry.group.is_empty()
                        || !rem_existing.contains(em.mod_entry.group.as_str())
                }),
                weights,
                &item.item_type,
                base_bucket,
            )
        } else {
            let mut mods = item_pool_mods.to_vec();
            if !rem_mod.group.is_empty() && !rem_existing.contains(rem_mod.group.as_str()) {
                let extra = build_market_mods(
                    precomputed_eligible.iter().filter(|em| {
                        em.mod_entry.pool != ModPoolKind::Veiled
                            && em.mod_entry.group == rem_mod.group
                    }),
                    weights,
                    &item.item_type,
                    base_bucket,
                );
                mods.extend(extra);
            }
            mods
        };
        let w_max_lvl = compute_group_max_levels(&w_pool);
        rem_entries.push((
            rem_idx,
            RemTargetCache {
                w_pool,
                w_max_lvl,
                add_slots,
                w_strata: None,
            },
        ));
    }
    if rem_entries.is_empty() {
        return;
    }

    // Batch-evaluate ALL unique removable mods' SideStrata in ONE parallel call!
    let specs: Vec<SideStrataSpec<'_>> = rem_entries
        .iter()
        .filter_map(|(rem_idx, entry)| {
            let (ext, ctx) = stripped_cache.get(*rem_idx)?;
            let w_only_side = (entry.add_slots.len() == 1).then_some(entry.add_slots[0]);
            Some(SideStrataSpec {
                base_ext: ext,
                base_ctx: ctx,
                new_rarity: None,
                only_side: w_only_side,
                mods: &entry.w_pool,
                as_desecrated: false,
            })
        })
        .collect();
    let strata_batch =
        build_side_strata_batch(item, &specs, base_pred, base_cal_ln, live_div, price_cap);
    let mut rem_cache: HashMap<usize, RemTargetCache<'_>> =
        HashMap::with_capacity(rem_entries.len());
    for ((rem_idx, mut entry), st) in rem_entries.into_iter().zip(strata_batch) {
        entry.w_strata = Some(st);
        rem_cache.insert(rem_idx, entry);
    }

    // Stage 3: Score every active `(mode, orb)` purely from the hoisted `rem_cache`!
    for mode in active_modes {
        for orb_plan in mode.orbs {
            let floor = orb_level_floor(orb_plan.orb);
            #[allow(clippy::type_complexity)]
            let mut weighted_recs: Vec<(
                f64,
                ProfitMoveRecommendation,
                Option<(f64, DeferredStratumProbe)>,
            )> = Vec::with_capacity(mode.rem_dist.len());
            for &(rem_idx, p_rem) in &mode.rem_dist {
                let Some(rt) = rem_cache.get(&rem_idx) else {
                    continue;
                };
                let Some(ref st) = rt.w_strata else {
                    continue;
                };
                if let Some((rec, deferred)) = evaluate_stratified_single_roll_deferred(
                    &orb_plan.lbl,
                    &orb_plan.mats,
                    &rt.w_pool,
                    &rt.w_max_lvl,
                    st,
                    &rt.add_slots,
                    floor,
                    current_price_ex,
                    wallet,
                    economy,
                    live_div,
                    &mode.risk,
                ) {
                    weighted_recs.push((p_rem, rec, deferred));
                }
            }
            if weighted_recs.is_empty() {
                continue;
            }
            if weighted_recs.len() == 1 {
                let (_, mut rec, deferred) = weighted_recs.swap_remove(0);
                rec.verify_probe = deferred.map(|(p, d)| d.materialize(item, p));
                out.push(rec);
            } else {
                let p_sum: f64 = weighted_recs
                    .iter()
                    .map(|(p, _, _)| *p)
                    .sum::<f64>()
                    .max(1e-9);
                let avg_post: f64 = weighted_recs
                    .iter()
                    .map(|(p, r, _)| (*p / p_sum) * r.expected_post_price_ex)
                    .sum();
                let avg_prob: f64 = weighted_recs
                    .iter()
                    .map(|(p, r, _)| (*p / p_sum) * r.profit_prob)
                    .sum();
                let avg_sigma: f64 = weighted_recs
                    .iter()
                    .map(|(p, r, _)| (*p / p_sum) * r.post_family_sigma)
                    .sum();
                let avg_iqr: f64 = weighted_recs
                    .iter()
                    .map(|(p, r, _)| (*p / p_sum) * r.post_iqr_ln)
                    .sum();
                let max_upside: f64 = weighted_recs
                    .iter()
                    .map(|(_, r, _)| r.upside_price_ex)
                    .fold(avg_post, f64::max);
                let best_probe = weighted_recs
                    .iter()
                    .filter_map(|(p_rem, _, d_opt)| {
                        d_opt.as_ref().map(|(s_prob, d)| (*p_rem, *s_prob, d))
                    })
                    .max_by(|a, b| a.2.ml_probe_price_ex.total_cmp(&b.2.ml_probe_price_ex))
                    .map(|(p_rem, s_prob, d)| {
                        d.materialize(item, (s_prob * (p_rem / p_sum)).clamp(1e-4, 1.0))
                    });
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

/// Moves every individual stat line of `mod_line` (splitting hybrid `" / "` and multi-line stats)
/// from `pure_exp_mods` / `desec_mods` (including merged-skeleton subtraction) into `frac_mods`,
/// returning the mutated `V3RawExtract` and each cleaned stat line separately for `forced_mod_lines`.
pub(super) fn fracture_mod_in_v3_extract(
    base_ext: &V3RawExtract,
    mod_line: &str,
) -> (V3RawExtract, Vec<String>) {
    let mut sim = base_ext.clone();
    sim.fractured = true;
    let mut forced_lines: Vec<String> = Vec::new();
    for raw_part in mod_line.split(" / ").flat_map(str::lines) {
        let cleaned = clean_mod_line(raw_part);
        let norm_t = normalize_mod_for_match(raw_part);
        if cleaned.is_empty() || norm_t.is_empty() {
            continue;
        }
        if let Some(pos) = sim
            .pure_exp_mods
            .iter()
            .position(|l| normalize_mod_for_match(l) == norm_t)
        {
            let moved = sim.pure_exp_mods.remove(pos);
            let moved_clean = clean_mod_line(&moved);
            sim.frac_mods.push(moved);
            forced_lines.push(if moved_clean.is_empty() {
                cleaned
            } else {
                moved_clean
            });
        } else if let Some(pos) = sim
            .desec_mods
            .iter()
            .position(|l| normalize_mod_for_match(l) == norm_t)
        {
            let moved = sim.desec_mods.remove(pos);
            let moved_clean = clean_mod_line(&moved);
            sim.frac_mods.push(moved);
            forced_lines.push(if moved_clean.is_empty() {
                cleaned
            } else {
                moved_clean
            });
        } else {
            let _ = subtract_mod_line_by_skeleton(&mut sim.pure_exp_mods, &norm_t)
                || subtract_mod_line_by_skeleton(&mut sim.desec_mods, &norm_t);
            sim.frac_mods.push(cleaned.clone());
            forced_lines.push(cleaned);
        }
    }
    if sim.desec_mods.is_empty() {
        sim.desecrated = false;
    }
    (sim, forced_lines)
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

    let mut sims: Vec<V3RawExtract> = Vec::with_capacity(n);
    let mut meta: Vec<(&str, Vec<String>)> = Vec::with_capacity(n);
    for &idx in &frac.fracturable_mod_indices {
        let Some(m) = item.explicit_mods.get(idx) else {
            continue;
        };
        let (sim, forced_lines) = fracture_mod_in_v3_extract(base_ext, &m.line);
        sims.push(sim);
        meta.push((m.line.as_str(), forced_lines));
    }
    if sims.is_empty() {
        return;
    }

    let preds = eval_v3_raw_point_batch(&sims);
    let mut outcomes: Vec<(f64, f64)> = Vec::with_capacity(sims.len());
    let mut sum_sigma = 0.0f64;
    let mut sum_iqr = 0.0f64;
    let mut best_winner: Option<(f64, usize)> = None;
    for (si, pred_opt) in preds.into_iter().enumerate() {
        let Some(pred) = pred_opt else {
            continue;
        };
        let (fair, _, fam_sig, iqr) =
            v3_pred_post_lcb(pred, base_pred, live_div, base_cal_ln, price_cap, item.ilvl);
        if fair.is_finite() && fair > 0.0 {
            outcomes.push((p_each, fair));
            sum_sigma += p_each * fam_sig;
            sum_iqr += p_each * iqr;
            if best_winner.as_ref().is_none_or(|(bp, _)| fair > *bp) {
                best_winner = Some((fair, si));
            }
        }
    }
    if outcomes.is_empty() {
        return;
    }
    let (best_line, verify_probe) = if let Some((fair, wi)) = best_winner {
        let (raw_line, ref forced_lines) = meta[wi];
        let sim = &sims[wi];
        let snippet = short_mod_snippet(raw_line);
        let probe = ProfitVerifyProbe {
            post_clipboard: render_post_craft_clipboard(item, sim),
            forced_mod_lines: forced_lines.clone(),
            is_anchor_ratio: true,
            is_deterministic_mod: false,
            ml_probe_price_ex: fair,
            probe_stratum_prob: p_each,
            probe_label: format!("Fractured {snippet}"),
            category: sim.category.clone(),
            base_name: item.base_name.clone(),
            ilvl: sim.ilvl.clamp(0, 100) as u8,
        };
        (snippet, Some(probe))
    } else {
        (String::new(), None)
    };

    let p_sum: f64 = outcomes.iter().map(|(p, _)| *p).sum();
    let exp_post: f64 = outcomes.iter().map(|(p, px)| (p / p_sum) * px).sum();
    let profit_prob: f64 = outcomes
        .iter()
        .filter(|(_, px)| *px - current_price_ex - cost_ex > 0.0)
        .map(|(p, _)| *p / p_sum)
        .sum::<f64>()
        .clamp(0.0, 1.0);
    let upside = outcomes.iter().map(|(_, px)| *px).fold(exp_post, f64::max);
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
        verify_probe,
    });
}

/// Evaluates `Orb of Annulment` (`Omen of Light`, `Sinistral/Dextral Annulment`, and plain `Annul`).
#[allow(clippy::too_many_arguments)]
pub(super) fn evaluate_annul_profit(
    stripped_cache: &mut StrippedExtsCache<'_>,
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

    struct AnnulPlan<'a> {
        omen: Option<AnnulOmen>,
        label: &'a str,
        risk: &'a str,
        dist: Vec<(usize, f64)>,
        cost_ex: f64,
        cost_label: String,
        owned_all: bool,
        missing_mats: Vec<String>,
    }

    let mut plans: Vec<AnnulPlan<'_>> = Vec::new();
    let mut needed_indices: Vec<usize> = Vec::new();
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
        for &(idx, _) in &dist {
            if !needed_indices.contains(&idx) {
                needed_indices.push(idx);
            }
        }
        plans.push(AnnulPlan {
            omen,
            label,
            risk,
            dist,
            cost_ex,
            cost_label,
            owned_all,
            missing_mats,
        });
    }
    if plans.is_empty() || needed_indices.is_empty() {
        return;
    }

    // Batch-evaluate all unique post-removal states ONCE across all 4 Annul omens!
    let mut valid_indices: Vec<usize> = Vec::with_capacity(needed_indices.len());
    let mut sim_exts: Vec<V3RawExtract> = Vec::with_capacity(needed_indices.len());
    for &idx in &needed_indices {
        let Some(rm) = item.explicit_mods.get(idx) else {
            continue;
        };
        stripped_cache.ensure(idx, rm);
        if let Some((ext, _)) = stripped_cache.get(idx) {
            valid_indices.push(idx);
            sim_exts.push(ext.clone());
        }
    }
    let preds = eval_v3_raw_point_batch(&sim_exts);
    let mut annul_cache: HashMap<usize, Option<(f64, f64, f64)>> =
        HashMap::with_capacity(valid_indices.len());
    for (idx, pred_opt) in valid_indices.into_iter().zip(preds) {
        let val = pred_opt.and_then(|pred| {
            let (fair, _, fam_sig, iqr) =
                v3_pred_post_lcb(pred, base_pred, live_div, base_cal_ln, price_cap, item.ilvl);
            (fair.is_finite() && fair > 0.0).then_some((fair, fam_sig, iqr))
        });
        annul_cache.insert(idx, val);
    }

    for plan in plans {
        let mut outcomes: Vec<(f64, f64)> = Vec::with_capacity(plan.dist.len());
        let mut sum_sigma = 0.0f64;
        let mut sum_iqr = 0.0f64;
        for &(idx, p_rem) in &plan.dist {
            if let Some(Some((fair, fam_sig, iqr))) = annul_cache.get(&idx) {
                outcomes.push((p_rem, *fair));
                sum_sigma += p_rem * *fam_sig;
                sum_iqr += p_rem * *iqr;
            }
        }
        if outcomes.is_empty() {
            continue;
        }
        let p_sum: f64 = outcomes.iter().map(|(p, _)| *p).sum();
        let exp_post: f64 = outcomes.iter().map(|(p, px)| (p / p_sum) * px).sum();
        let gain = exp_post - current_price_ex;
        let net_profit = gain - plan.cost_ex;
        // Only surface Annul in Profit list if it's actually near break-even or positive (avoids crowding).
        if net_profit < -plan.cost_ex * 0.5 && plan.omen != Some(AnnulOmen::Light) {
            continue;
        }
        let profit_prob: f64 = outcomes
            .iter()
            .filter(|(_, px)| *px - current_price_ex - plan.cost_ex > 0.0)
            .map(|(p, _)| *p / p_sum)
            .sum::<f64>()
            .clamp(0.0, 1.0);
        let upside = outcomes.iter().map(|(_, px)| *px).fold(exp_post, f64::max);
        let verdict =
            classify_profit_verdict(net_profit, profit_prob, current_price_ex, plan.cost_ex);
        let summary = format!(
            "Now {} · After {} ({} val, -{} cost, {} net, {}% win)",
            format_ex_compact(current_price_ex, live_div),
            format_ex_compact(exp_post, live_div),
            format_signed_ex(gain, live_div),
            format_ex_compact(plan.cost_ex, live_div),
            format_signed_ex(net_profit, live_div),
            (profit_prob * 100.0).round() as u32,
        );
        out.push(ProfitMoveRecommendation {
            action_label: plan.label.to_string(),
            expected_post_price_ex: exp_post,
            expected_value_gain_ex: gain,
            cost_ex: plan.cost_ex,
            cost_label: plan.cost_label,
            net_profit_ex: net_profit,
            profit_prob,
            upside_price_ex: upside,
            verdict,
            owned_all: plan.owned_all,
            missing_mats: plan.missing_mats,
            summary,
            risk_note: plan.risk.to_string(),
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
                let (fair, q75, fam_sig, iqr) =
                    v3_pred_post_lcb(pred, base_pred, live_div, base_cal_ln, price_cap, item.ilvl);
                let gain = fair - current_price_ex;
                let net_profit = gain - cost_ex;
                if net_profit > 0.50 {
                    let verdict =
                        classify_profit_verdict(net_profit, 1.0, current_price_ex, cost_ex);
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
                let (fair, q75, fam_sig, iqr) =
                    v3_pred_post_lcb(pred, base_pred, live_div, base_cal_ln, price_cap, item.ilvl);
                let gain = fair - current_price_ex;
                let net_profit = gain - cost_ex;
                if net_profit > 0.50 {
                    let verdict =
                        classify_profit_verdict(net_profit, 1.0, current_price_ex, cost_ex);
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
