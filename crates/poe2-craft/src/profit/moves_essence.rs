//! Deterministic Magic (Lesser/Normal/Greater) and Perfect/Corrupted Essence
//! market-profit evaluators.

use super::orchestrator::{resolve_mats_cost, short_mod_snippet};
use super::strata::market_tier_factor;
use super::v3_mutate::{apply_mod_to_v3_extract, remove_mod_from_v3_extract};
use super::verify::{classify_profit_verdict, render_post_craft_clipboard, v3_pred_post_lcb};
use super::{
    ProfitMoveRecommendation, ProfitVerificationState, ProfitVerifyProbe, format_ex_compact,
    format_signed_ex,
};
use crate::advisor::{price_canon_material_ex, universal_mod_score};
use crate::data::{
    AffixSlot, CraftMod, CraftPool, EssenceResolver, EssenceTier, ResolvedEssenceOutcome,
};
use crate::item_state::{CraftItemState, ResolvedCraftMod};
use crate::rules::{CraftAction, EssenceOmens, RulesConfig, SideOmen, validate_action};
use crate::sim::interpolate_stat_line;
use crate::wallet::{WalletState, canonicalize_currency_name};
use crate::weights::WeightProvenance;
use poe2_price::economy::EconomySnapshot;
use poe2_price::model_v3::{V3EvalMode, V3Prediction, V3RawExtract, evaluate_v3_raw_mode};
use std::collections::{HashMap, HashSet};

fn essence_market_tier_factor(
    cm: &CraftMod,
    tier: EssenceTier,
    tier_ranks: &HashMap<&str, (u8, u8)>,
    item_ilvl: u8,
) -> f64 {
    if let Some(&(rank, total)) = tier_ranks.get(cm.id.as_str()) {
        return market_tier_factor(rank, total);
    }
    if cm.level > item_ilvl && matches!(tier, EssenceTier::Greater | EssenceTier::Normal) {
        return 1.0;
    }
    match tier {
        EssenceTier::Perfect | EssenceTier::Corrupted => 1.0,
        EssenceTier::Greater => 0.88,
        EssenceTier::Normal => 0.54,
        EssenceTier::Lesser => 0.24,
    }
}

/// Evaluates top market-demand Magic Essences using 100% exact `v4` post-craft simulation.
#[allow(clippy::too_many_arguments)]
pub(super) fn evaluate_magic_essences_profit(
    base_ext: &V3RawExtract,
    base_pred: V3Prediction,
    base_cal_ln: f64,
    pool: &CraftPool,
    item: &CraftItemState,
    existing_groups: &HashSet<&str>,
    tier_ranks: &HashMap<&str, (u8, u8)>,
    base_bucket: &str,
    current_price_ex: f64,
    price_cap: f64,
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    live_div: f64,
    rules_cfg: &RulesConfig,
    out: &mut Vec<ProfitMoveRecommendation>,
) {
    let Some(base) = pool.find_base(&item.base_name) else {
        return;
    };
    let item_ilvl = if item.ilvl > 0 { item.ilvl } else { 82 };

    // Rank applicable Magic-only essences by tier-weighted market score / cost AND preserve
    // top candidates per `EssenceTier` so Greater Essences are never evicted by Lesser Essences!
    #[allow(clippy::type_complexity)]
    let mut greater_cands: Vec<(f64, &crate::data::CraftEssence, Vec<&CraftMod>, AffixSlot)> =
        Vec::new();
    #[allow(clippy::type_complexity)]
    let mut normal_cands: Vec<(f64, &crate::data::CraftEssence, Vec<&CraftMod>, AffixSlot)> =
        Vec::new();
    #[allow(clippy::type_complexity)]
    let mut lesser_cands: Vec<(f64, &crate::data::CraftEssence, Vec<&CraftMod>, AffixSlot)> =
        Vec::new();

    for ess in &pool.essences {
        let tier = ess.tier_enum();
        if !tier.is_magic_only() {
            continue;
        }
        let Some(outcome) = EssenceResolver::resolve_with_pool(ess, base, pool) else {
            continue;
        };
        let cand_mods: Vec<&CraftMod> = match &outcome {
            ResolvedEssenceOutcome::GuaranteedMod(mid) => match pool.find_mod(mid) {
                Some(m) if m.group.is_empty() || !existing_groups.contains(m.group.as_str()) => {
                    vec![m]
                }
                _ => continue,
            },
            ResolvedEssenceOutcome::AttributeChoice(mids) => {
                // Filter `AttributeChoice` against `existing_groups` first and evaluate all remaining!
                let rem: Vec<&CraftMod> = mids
                    .iter()
                    .filter_map(|id| pool.find_mod(id))
                    .filter(|m| m.group.is_empty() || !existing_groups.contains(m.group.as_str()))
                    .collect();
                if rem.is_empty() {
                    continue;
                }
                rem
            }
            ResolvedEssenceOutcome::MarkOfTheAbyssalLord => continue,
        };
        let slot = cand_mods[0].slot();
        let action = CraftAction::Essence {
            tier,
            essence_name: ess.name.clone(),
            target_slot: slot,
            omens: EssenceOmens::default(),
        };
        if !validate_action(item, &action, *rules_cfg).legal {
            continue;
        }
        let avg_mkt: f64 = cand_mods
            .iter()
            .map(|cm| {
                let g_low = cm.group.to_ascii_lowercase();
                let s_low = cm.joined_stats().to_ascii_lowercase();
                let t_fac = essence_market_tier_factor(cm, tier, tier_ranks, item_ilvl);
                universal_mod_score(&g_low, &s_low, &item.item_type, base_bucket) * t_fac
            })
            .sum::<f64>()
            / (cand_mods.len() as f64);
        let (unit_ex, _) =
            price_canon_material_ex(&canonicalize_currency_name(&ess.name), economy);
        let pre_rank = avg_mkt / unit_ex.max(0.25);
        let entry = (pre_rank, ess, cand_mods, slot);
        match tier {
            EssenceTier::Greater => greater_cands.push(entry),
            EssenceTier::Normal => normal_cands.push(entry),
            EssenceTier::Lesser => lesser_cands.push(entry),
            _ => {}
        }
    }

    greater_cands.sort_by(|a, b| b.0.total_cmp(&a.0));
    normal_cands.sort_by(|a, b| b.0.total_cmp(&a.0));
    lesser_cands.sort_by(|a, b| b.0.total_cmp(&a.0));

    let mut shortlist = Vec::with_capacity(8);
    shortlist.extend(greater_cands.into_iter().take(4));
    shortlist.extend(normal_cands.into_iter().take(2));
    shortlist.extend(lesser_cands.into_iter().take(2));

    let mut ess_recs: Vec<ProfitMoveRecommendation> = Vec::new();
    for (_, ess, cand_mods, _slot) in shortlist {
        let Some((cost_ex, cost_label, owned_all, missing_mats)) =
            resolve_mats_cost(&[(ess.name.as_str(), 1)], wallet, economy, live_div)
        else {
            continue;
        };

        let mut post_prices: Vec<(f64, f64)> = Vec::with_capacity(cand_mods.len());
        let mut max_upside = 0.0f64;
        let mut sum_sigma = 0.0f64;
        let mut sum_iqr = 0.0f64;
        let mut best_probe: Option<(f64, ProfitVerifyProbe)> = None;
        for cm in &cand_mods {
            let sim_ext = apply_mod_to_v3_extract(base_ext, Some("Rare"), cm, false);
            if let Some(pred) = evaluate_v3_raw_mode(&sim_ext, V3EvalMode::RawPointOnly) {
                let (fair_post, q75_post, fam_sig, iqr) = v3_pred_post_lcb(
                    pred,
                    base_pred,
                    live_div,
                    base_cal_ln,
                    price_cap,
                    item.ilvl,
                );
                if fair_post.is_finite() && fair_post > 0.0 {
                    let px = fair_post;
                    let up = q75_post.max(px);
                    if up > max_upside {
                        max_upside = up;
                    }
                    post_prices.push((1.0, px));
                    sum_sigma += fam_sig;
                    sum_iqr += iqr;
                    if best_probe.as_ref().is_none_or(|(bp, _)| px > *bp) {
                        let forced_lines: Vec<String> = cm
                            .stats
                            .iter()
                            .map(|s| interpolate_stat_line(s, 0.5))
                            .filter(|s| !s.trim().is_empty())
                            .collect();
                        best_probe = Some((
                            px,
                            ProfitVerifyProbe {
                                post_clipboard: render_post_craft_clipboard(item, &sim_ext),
                                forced_mod_lines: forced_lines,
                                is_anchor_ratio: cand_mods.len() > 1,
                                is_deterministic_mod: true,
                                ml_probe_price_ex: px,
                                probe_stratum_prob: 1.0,
                                probe_label: short_mod_snippet(&cm.joined_stats()),
                                category: sim_ext.category.clone(),
                                base_name: item.base_name.clone(),
                                ilvl: sim_ext.ilvl.clamp(0, 100) as u8,
                            },
                        ));
                    }
                }
            }
        }
        if post_prices.is_empty() {
            continue;
        }
        let n_out = post_prices.len() as f64;
        let post_ex: f64 = post_prices.iter().map(|(_, px)| *px).sum::<f64>() / n_out;
        let avg_sigma = sum_sigma / n_out;
        let avg_iqr = sum_iqr / n_out;
        let upside_ex = max_upside.max(post_ex);
        let gain = post_ex - current_price_ex;
        let net_profit = gain - cost_ex;
        let profit_prob = post_prices
            .iter()
            .filter(|(_, px)| *px - current_price_ex - cost_ex > 0.0)
            .count() as f64
            / n_out;
        let verdict = classify_profit_verdict(net_profit, profit_prob, current_price_ex, cost_ex);

        let stat_line = if cand_mods.len() == 1 {
            short_mod_snippet(&cand_mods[0].joined_stats())
        } else {
            format!(
                "{} (1 of {} attrs)",
                short_mod_snippet(
                    &cand_mods[0]
                        .joined_stats()
                        .replace("Strength", "Str/Dex/Int")
                ),
                cand_mods.len()
            )
        };
        let summary = format!(
            "Guarantees {stat_line} · Now {} · After {} ({} val, -{} cost, {} net)",
            format_ex_compact(current_price_ex, live_div),
            format_ex_compact(post_ex, live_div),
            format_signed_ex(gain, live_div),
            format_ex_compact(cost_ex, live_div),
            format_signed_ex(net_profit, live_div),
        );

        ess_recs.push(ProfitMoveRecommendation {
            action_label: ess.name.clone(),
            expected_post_price_ex: post_ex,
            expected_value_gain_ex: gain,
            cost_ex,
            cost_label,
            net_profit_ex: net_profit,
            profit_prob,
            upside_price_ex: upside_ex,
            verdict,
            owned_all,
            missing_mats,
            summary,
            risk_note: "✓ Safe: upgrades Magic to Rare (+1 guaranteed mod)".to_string(),
            provenance: WeightProvenance::Deterministic,
            verification: ProfitVerificationState::MlEstimate,
            ood_reason: None,
            ml_post_price_ex: post_ex,
            post_family_sigma: avg_sigma,
            post_iqr_ln: avg_iqr,
            verified_comp_count: None,
            verified_total_matches: None,
            verified_trade_url: None,
            verify_probe: best_probe.map(|(_, p)| p),
        });
    }

    ess_recs.sort_by(|a, b| b.net_profit_ex.total_cmp(&a.net_profit_ex));
    out.extend(ess_recs.into_iter().take(3));
}

/// Evaluates top market-demand Perfect Essences on Rare items (exact uniform-removal averaging).
#[allow(clippy::too_many_arguments)]
pub(super) fn evaluate_perfect_essences_profit(
    base_ext: &V3RawExtract,
    base_pred: V3Prediction,
    base_cal_ln: f64,
    pool: &CraftPool,
    item: &CraftItemState,
    existing_groups: &HashSet<&str>,
    base_bucket: &str,
    current_price_ex: f64,
    price_cap: f64,
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    live_div: f64,
    rules_cfg: &RulesConfig,
    out: &mut Vec<ProfitMoveRecommendation>,
) {
    let Some(base) = pool.find_base(&item.base_name) else {
        return;
    };
    let removable: Vec<&ResolvedCraftMod> = item
        .explicit_mods
        .iter()
        .filter(|m| !m.is_fractured)
        .collect();
    if removable.is_empty() {
        return;
    }

    // Union shortlist: top 5 by raw market demand UNION top 5 by demand/cost so expensive
    // top-demand Perfect & Corrupted Essences (Haste, Battle, Sorcery, Horror, Hysteria, Delirium)
    // are NEVER evicted by 0.5 Ex filler essences before v4 evaluates them!
    #[allow(clippy::type_complexity)]
    let mut all_cands: Vec<(f64, f64, &crate::data::CraftEssence, Vec<&CraftMod>, AffixSlot)> =
        Vec::new();
    for ess in &pool.essences {
        let tier = ess.tier_enum();
        if !tier.is_rare_only() {
            continue;
        }
        let Some(outcome) = EssenceResolver::resolve_with_pool(ess, base, pool) else {
            continue;
        };
        let cand_mods: Vec<&CraftMod> = match &outcome {
            ResolvedEssenceOutcome::GuaranteedMod(mid) => match pool.find_mod(mid) {
                Some(m) if m.group.is_empty() || !existing_groups.contains(m.group.as_str()) => {
                    vec![m]
                }
                _ => continue,
            },
            ResolvedEssenceOutcome::AttributeChoice(mids) => {
                let rem: Vec<&CraftMod> = mids
                    .iter()
                    .filter_map(|id| pool.find_mod(id))
                    .filter(|m| m.group.is_empty() || !existing_groups.contains(m.group.as_str()))
                    .collect();
                if rem.is_empty() {
                    continue;
                }
                rem
            }
            ResolvedEssenceOutcome::MarkOfTheAbyssalLord => continue,
        };
        let slot = cand_mods[0].slot();
        let avg_mkt: f64 = cand_mods
            .iter()
            .map(|cm| {
                let g_low = cm.group.to_ascii_lowercase();
                let s_low = cm.joined_stats().to_ascii_lowercase();
                universal_mod_score(&g_low, &s_low, &item.item_type, base_bucket)
            })
            .sum::<f64>()
            / (cand_mods.len() as f64);
        let (unit_ex, _) =
            price_canon_material_ex(&canonicalize_currency_name(&ess.name), economy);
        all_cands.push((avg_mkt, avg_mkt / unit_ex.max(1.0), ess, cand_mods, slot));
    }

    let mut by_mkt_idx: Vec<usize> = (0..all_cands.len()).collect();
    by_mkt_idx.sort_by(|&a, &b| all_cands[b].0.total_cmp(&all_cands[a].0));
    let mut by_roi_idx: Vec<usize> = (0..all_cands.len()).collect();
    by_roi_idx.sort_by(|&a, &b| all_cands[b].1.total_cmp(&all_cands[a].1));
    let mut picked: Vec<usize> = Vec::with_capacity(8);
    for idx in by_mkt_idx.into_iter().take(5).chain(by_roi_idx.into_iter().take(5)) {
        if !picked.contains(&idx) {
            picked.push(idx);
        }
    }

    // Precompute `base_ext` with each removable mod stripped (<= 6 items), preserving slot for
    // exact full-side and Crystallisation removal filtering!
    let stripped_exts: Vec<(AffixSlot, V3RawExtract)> = removable
        .iter()
        .map(|rm| (rm.slot, remove_mod_from_v3_extract(base_ext, rm)))
        .collect();

    let mut recs: Vec<ProfitMoveRecommendation> = Vec::new();
    for idx in picked {
        let (_, _, ess, ref cand_mods, target_slot) = all_cands[idx];
        let tier = ess.tier_enum();
        let target_full = match target_slot {
            AffixSlot::Prefix => item.open_prefixes == 0,
            AffixSlot::Suffix => item.open_suffixes == 0,
            _ => false,
        };
        // Memoize `(stripped_idx, cand_mod_idx) -> Option<(fair, fam_sig, iqr, sim_clip, forced_lines, label, cat, ilvl)>`
        // across `[None, Sinistral, Dextral]` Crystallisation modes: cuts Essence `POE2M4` evals
        // by 2x with bit-identical outputs!
        type EssEvalOutcome = (f64, f64, f64, ProfitVerifyProbe);
        let mut ess_eval_cache: HashMap<(usize, usize), Option<EssEvalOutcome>> = HashMap::new();

        for crystal in [None, Some(SideOmen::Sinistral), Some(SideOmen::Dextral)] {
            // Skip redundant Crystallisation if target side is already full and forces that same side.
            if target_full && crystal.map(SideOmen::target_slot) == Some(target_slot) {
                continue;
            }
            let action = CraftAction::Essence {
                tier,
                essence_name: ess.name.clone(),
                target_slot,
                omens: EssenceOmens {
                    crystallisation: crystal,
                },
            };
            if !validate_action(item, &action, *rules_cfg).legal {
                continue;
            }
            let forced_rem_slot = crystal
                .map(SideOmen::target_slot)
                .or_else(|| target_full.then_some(target_slot));
            let applicable_indices: Vec<usize> = stripped_exts
                .iter()
                .enumerate()
                .filter(|(_, (rm_slot, _))| forced_rem_slot.is_none_or(|req| *rm_slot == req))
                .map(|(si, _)| si)
                .collect();
            if applicable_indices.is_empty() {
                continue;
            }
            // Skip Crystallisation if it doesn't narrow the removal set at all.
            if crystal.is_some() && applicable_indices.len() == stripped_exts.len() {
                continue;
            }

            let (action_label, mats): (String, Vec<(&str, u32)>) = match crystal {
                None => (ess.name.clone(), vec![(ess.name.as_str(), 1)]),
                Some(SideOmen::Sinistral) => (
                    format!("{} + Sinistral Crystallisation", ess.name),
                    vec![
                        (ess.name.as_str(), 1),
                        ("Omen of Sinistral Crystallisation", 1),
                    ],
                ),
                Some(SideOmen::Dextral) => (
                    format!("{} + Dextral Crystallisation", ess.name),
                    vec![
                        (ess.name.as_str(), 1),
                        ("Omen of Dextral Crystallisation", 1),
                    ],
                ),
            };
            let Some((cost_ex, cost_label, owned_all, missing_mats)) =
                resolve_mats_cost(&mats, wallet, economy, live_div)
            else {
                continue;
            };

            let n_total = applicable_indices.len() * cand_mods.len();
            let mut outcomes: Vec<(f64, f64)> = Vec::with_capacity(n_total);
            let mut sum_sigma = 0.0f64;
            let mut sum_iqr = 0.0f64;
            let mut best_probe: Option<(f64, ProfitVerifyProbe)> = None;
            let p_each = 1.0 / (n_total as f64);
            for &si in &applicable_indices {
                let s_ext = &stripped_exts[si].1;
                for (ci, cm) in cand_mods.iter().enumerate() {
                    let cached = ess_eval_cache.entry((si, ci)).or_insert_with(|| {
                        let sim = apply_mod_to_v3_extract(s_ext, None, cm, false);
                        let pred = evaluate_v3_raw_mode(&sim, V3EvalMode::RawPointOnly)?;
                        let (fair, _, fam_sig, iqr) = v3_pred_post_lcb(
                            pred,
                            base_pred,
                            live_div,
                            base_cal_ln,
                            price_cap,
                            item.ilvl,
                        );
                        if !fair.is_finite() || fair <= 0.0 {
                            return None;
                        }
                        let forced_lines: Vec<String> = cm
                            .stats
                            .iter()
                            .map(|s| interpolate_stat_line(s, 0.5))
                            .filter(|s| !s.trim().is_empty())
                            .collect();
                        Some((
                            fair,
                            fam_sig,
                            iqr,
                            ProfitVerifyProbe {
                                post_clipboard: render_post_craft_clipboard(item, &sim),
                                forced_mod_lines: forced_lines,
                                is_anchor_ratio: false,
                                is_deterministic_mod: true,
                                ml_probe_price_ex: fair,
                                probe_stratum_prob: 1.0,
                                probe_label: short_mod_snippet(&cm.joined_stats()),
                                category: sim.category.clone(),
                                base_name: item.base_name.clone(),
                                ilvl: sim.ilvl.clamp(0, 100) as u8,
                            },
                        ))
                    });
                    if let Some((fair, fam_sig, iqr, probe_tpl)) = cached {
                        let fair = *fair;
                        outcomes.push((p_each, fair));
                        sum_sigma += p_each * *fam_sig;
                        sum_iqr += p_each * *iqr;
                        if best_probe.as_ref().is_none_or(|(bp, _)| fair > *bp) {
                            let mut pr = probe_tpl.clone();
                            pr.is_anchor_ratio = n_total > 1;
                            best_probe = Some((fair, pr));
                        }
                    }
                }
            }
            if outcomes.is_empty() {
                continue;
            }
            let p_sum: f64 = outcomes.iter().map(|(p, _)| *p).sum();
            let exp_post: f64 = outcomes.iter().map(|(p, px)| (p / p_sum) * px).sum();
            let avg_sigma = sum_sigma / p_sum;
            let avg_iqr = sum_iqr / p_sum;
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
            let verdict =
                classify_profit_verdict(net_profit, profit_prob, current_price_ex, cost_ex);
            let stat_line = if cand_mods.len() == 1 {
                short_mod_snippet(&cand_mods[0].joined_stats())
            } else {
                format!(
                    "{} (1 of {} attrs)",
                    short_mod_snippet(
                        &cand_mods[0]
                            .joined_stats()
                            .replace("Strength", "Str/Dex/Int")
                    ),
                    cand_mods.len()
                )
            };
            let rem_desc = if let Some(req) = forced_rem_slot {
                format!("removes 1 random {}", req.short_label())
            } else {
                "removes 1 random mod".to_string()
            };
            let summary = format!(
                "Guarantees {stat_line} ({rem_desc}) · Now {} · After {} ({} val, -{} cost, {} net)",
                format_ex_compact(current_price_ex, live_div),
                format_ex_compact(exp_post, live_div),
                format_signed_ex(gain, live_div),
                format_ex_compact(cost_ex, live_div),
                format_signed_ex(net_profit, live_div),
            );
            let risk_note = if let Some(req) = forced_rem_slot {
                format!(
                    "⚠ Removes 1 random non-fractured {} (1-in-{})",
                    req.short_label(),
                    applicable_indices.len()
                )
            } else {
                format!(
                    "⚠ Removes 1 random non-fractured mod (1-in-{})",
                    applicable_indices.len()
                )
            };

            recs.push(ProfitMoveRecommendation {
                action_label,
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
                risk_note,
                provenance: WeightProvenance::Deterministic,
                verification: ProfitVerificationState::MlEstimate,
                ood_reason: None,
                ml_post_price_ex: exp_post,
                post_family_sigma: avg_sigma,
                post_iqr_ln: avg_iqr,
                verified_comp_count: None,
                verified_total_matches: None,
                verified_trade_url: None,
                verify_probe: best_probe.map(|(_, p)| p),
            });
        }
    }

    recs.sort_by(|a, b| b.net_profit_ex.total_cmp(&a.net_profit_ex));
    out.extend(recs.into_iter().take(4));
}

