//! Deterministic Magic (Lesser/Normal/Greater) and Perfect/Corrupted Essence
//! market-profit evaluators.

use super::orchestrator::{resolve_mats_cost, short_mod_snippet, with_canon_currency_name};
use super::strata::{eval_v3_raw_point_batch, market_tier_factor};
use super::v3_mutate::{BaseMutateContext, StrippedExtsCache, apply_mod_to_v3_extract_with_ctx};
use super::verify::{classify_profit_verdict, render_post_craft_clipboard, v3_pred_post_lcb};
use super::{
    ProfitMoveRecommendation, ProfitVerificationState, ProfitVerifyProbe, format_ex_compact,
    format_signed_ex,
};
use crate::advisor::{price_canon_material_ex, universal_mod_score};
use crate::data::{
    AffixSlot, CraftMod, CraftPool, EssenceResolver, EssenceTier, ResolvedEssenceOutcome,
};
use crate::item_state::CraftItemState;
use crate::rules::{CraftAction, EssenceOmens, RulesConfig, SideOmen, validate_action};
use crate::sim::interpolate_stat_line;
use crate::wallet::WalletState;
use crate::weights::WeightProvenance;
use poe2_price::economy::EconomySnapshot;
use poe2_price::model_v3::{V3Prediction, V3RawExtract};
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
    base_ctx: &BaseMutateContext,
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
    struct MagicCand<'a> {
        pre_rank: f64,
        ess: &'a crate::data::CraftEssence,
        cand_mods: Vec<&'a CraftMod>,
        cost_ex: f64,
        cost_label: String,
        owned_all: bool,
        missing_mats: Vec<String>,
    }
    let mut greater_cands: Vec<MagicCand<'_>> = Vec::new();
    let mut normal_cands: Vec<MagicCand<'_>> = Vec::new();
    let mut lesser_cands: Vec<MagicCand<'_>> = Vec::new();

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
        let Some((cost_ex, cost_label, owned_all, missing_mats)) =
            resolve_mats_cost(&[(ess.name.as_str(), 1)], wallet, economy, live_div)
        else {
            continue;
        };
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
        let pre_rank = avg_mkt / cost_ex.max(0.25);
        let entry = MagicCand {
            pre_rank,
            ess,
            cand_mods,
            cost_ex,
            cost_label,
            owned_all,
            missing_mats,
        };
        match tier {
            EssenceTier::Greater => greater_cands.push(entry),
            EssenceTier::Normal => normal_cands.push(entry),
            EssenceTier::Lesser => lesser_cands.push(entry),
            _ => {}
        }
    }

    greater_cands.sort_by(|a, b| b.pre_rank.total_cmp(&a.pre_rank));
    normal_cands.sort_by(|a, b| b.pre_rank.total_cmp(&a.pre_rank));
    lesser_cands.sort_by(|a, b| b.pre_rank.total_cmp(&a.pre_rank));

    let mut shortlist: Vec<MagicCand<'_>> = Vec::with_capacity(8);
    shortlist.extend(greater_cands.into_iter().take(4));
    shortlist.extend(normal_cands.into_iter().take(2));
    shortlist.extend(lesser_cands.into_iter().take(2));
    if shortlist.is_empty() {
        return;
    }

    // Build all candidate post-craft extracts and evaluate them in ONE parallel batch!
    let total_jobs: usize = shortlist.iter().map(|c| c.cand_mods.len()).sum();
    let mut sim_exts: Vec<V3RawExtract> = Vec::with_capacity(total_jobs);
    let mut job_ranges: Vec<(usize, usize)> = Vec::with_capacity(shortlist.len());
    for cand in &shortlist {
        let start = sim_exts.len();
        for cm in &cand.cand_mods {
            sim_exts.push(apply_mod_to_v3_extract_with_ctx(
                base_ext,
                base_ctx,
                Some("Rare"),
                cm,
                false,
            ));
        }
        job_ranges.push((start, sim_exts.len()));
    }
    let preds = eval_v3_raw_point_batch(&sim_exts);

    // Defer `render_post_craft_clipboard` strictly to the single winning outcome of the top 3 recs!
    struct DeferredMagicRec<'a> {
        rec: ProfitMoveRecommendation,
        winner: Option<(f64, usize, &'a CraftMod, bool)>,
    }
    let mut ess_recs: Vec<DeferredMagicRec<'_>> = Vec::with_capacity(shortlist.len());

    for (cand, (start, end)) in shortlist.into_iter().zip(job_ranges) {
        let mut post_prices: Vec<(f64, f64)> = Vec::with_capacity(cand.cand_mods.len());
        let mut max_upside = 0.0f64;
        let mut sum_sigma = 0.0f64;
        let mut sum_iqr = 0.0f64;
        let mut best_winner: Option<(f64, usize, &CraftMod, bool)> = None;
        for (ci, job_idx) in (start..end).enumerate() {
            let Some(pred) = preds[job_idx] else {
                continue;
            };
            let (fair_post, q75_post, fam_sig, iqr) =
                v3_pred_post_lcb(pred, base_pred, live_div, base_cal_ln, price_cap, item.ilvl);
            if fair_post.is_finite() && fair_post > 0.0 {
                let px = fair_post;
                let up = q75_post.max(px);
                if up > max_upside {
                    max_upside = up;
                }
                post_prices.push((1.0, px));
                sum_sigma += fam_sig;
                sum_iqr += iqr;
                if best_winner.as_ref().is_none_or(|(bp, _, _, _)| px > *bp) {
                    best_winner = Some((px, job_idx, cand.cand_mods[ci], cand.cand_mods.len() > 1));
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
        let net_profit = gain - cand.cost_ex;
        let profit_prob = post_prices
            .iter()
            .filter(|(_, px)| *px - current_price_ex - cand.cost_ex > 0.0)
            .count() as f64
            / n_out;
        let verdict =
            classify_profit_verdict(net_profit, profit_prob, current_price_ex, cand.cost_ex);

        let stat_line = if cand.cand_mods.len() == 1 {
            short_mod_snippet(&cand.cand_mods[0].joined_stats())
        } else {
            format!(
                "{} (1 of {} attrs)",
                short_mod_snippet(
                    &cand.cand_mods[0]
                        .joined_stats()
                        .replace("Strength", "Str/Dex/Int")
                ),
                cand.cand_mods.len()
            )
        };
        let summary = format!(
            "Guarantees {stat_line} · Now {} · After {} ({} val, -{} cost, {} net)",
            format_ex_compact(current_price_ex, live_div),
            format_ex_compact(post_ex, live_div),
            format_signed_ex(gain, live_div),
            format_ex_compact(cand.cost_ex, live_div),
            format_signed_ex(net_profit, live_div),
        );

        ess_recs.push(DeferredMagicRec {
            rec: ProfitMoveRecommendation {
                action_label: cand.ess.name.clone(),
                expected_post_price_ex: post_ex,
                expected_value_gain_ex: gain,
                cost_ex: cand.cost_ex,
                cost_label: cand.cost_label,
                net_profit_ex: net_profit,
                profit_prob,
                upside_price_ex: upside_ex,
                verdict,
                owned_all: cand.owned_all,
                missing_mats: cand.missing_mats,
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
                verify_probe: None,
            },
            winner: best_winner,
        });
    }

    ess_recs.sort_by(|a, b| b.rec.net_profit_ex.total_cmp(&a.rec.net_profit_ex));
    for mut item_rec in ess_recs.into_iter().take(3) {
        if let Some((px, job_idx, cm, is_multi)) = item_rec.winner {
            let sim_ext = &sim_exts[job_idx];
            let forced_lines: Vec<String> = cm
                .stats
                .iter()
                .map(|s| interpolate_stat_line(s, 0.5))
                .filter(|s| !s.trim().is_empty())
                .collect();
            item_rec.rec.verify_probe = Some(ProfitVerifyProbe {
                post_clipboard: render_post_craft_clipboard(item, sim_ext),
                forced_mod_lines: forced_lines,
                is_anchor_ratio: is_multi,
                is_deterministic_mod: true,
                ml_probe_price_ex: px,
                probe_stratum_prob: 1.0,
                probe_label: short_mod_snippet(&cm.joined_stats()),
                category: sim_ext.category.clone(),
                base_name: item.base_name.clone(),
                ilvl: sim_ext.ilvl.clamp(0, 100) as u8,
            });
        }
        out.push(item_rec.rec);
    }
}

/// Evaluates top market-demand Perfect Essences on Rare items (exact uniform-removal averaging).
#[allow(clippy::too_many_arguments)]
pub(super) fn evaluate_perfect_essences_profit(
    stripped_cache: &mut StrippedExtsCache<'_>,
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
    let removable: Vec<(usize, AffixSlot)> = item
        .explicit_mods
        .iter()
        .enumerate()
        .filter(|(_, m)| !m.is_fractured)
        .map(|(idx, m)| (idx, m.slot))
        .collect();
    if removable.is_empty() {
        return;
    }

    // Filter unaffordable base essences BEFORE building the top 5+5 shortlist so unaffordable
    // essences never evict affordable candidates AND zero ML calls run when none are affordable!
    struct PerfCand<'a> {
        avg_mkt: f64,
        roi: f64,
        ess: &'a crate::data::CraftEssence,
        cand_mods: Vec<&'a CraftMod>,
        slot: AffixSlot,
        base_cost: (f64, String, bool, Vec<String>),
    }
    let mut all_cands: Vec<PerfCand<'_>> = Vec::new();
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
        let Some(base_cost) =
            resolve_mats_cost(&[(ess.name.as_str(), 1)], wallet, economy, live_div)
        else {
            continue;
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
        let unit_ex =
            with_canon_currency_name(&ess.name, |canon| price_canon_material_ex(canon, economy).0);
        all_cands.push(PerfCand {
            avg_mkt,
            roi: avg_mkt / unit_ex.max(1.0),
            ess,
            cand_mods,
            slot,
            base_cost,
        });
    }
    if all_cands.is_empty() {
        return;
    }

    let mut by_mkt_idx: Vec<usize> = (0..all_cands.len()).collect();
    by_mkt_idx.sort_by(|&a, &b| all_cands[b].avg_mkt.total_cmp(&all_cands[a].avg_mkt));
    let mut by_roi_idx: Vec<usize> = (0..all_cands.len()).collect();
    by_roi_idx.sort_by(|&a, &b| all_cands[b].roi.total_cmp(&all_cands[a].roi));
    let mut picked: Vec<usize> = Vec::with_capacity(10);
    for idx in by_mkt_idx
        .into_iter()
        .take(5)
        .chain(by_roi_idx.into_iter().take(5))
    {
        if !picked.contains(&idx) {
            picked.push(idx);
        }
    }

    // Stage 1: Collect all legal & wallet-permitted `(picked_idx, crystal)` plans and the exact
    // deduplicated set of `(rem_mod_idx, cand_idx, cm_idx)` simulation jobs needed.
    struct CrystalPlan {
        cand_idx: usize,
        action_label: String,
        forced_rem_slot: Option<AffixSlot>,
        applicable_rem_indices: Vec<usize>,
        cost_ex: f64,
        cost_label: String,
        owned_all: bool,
        missing_mats: Vec<String>,
    }
    let mut plans: Vec<CrystalPlan> = Vec::new();
    let mut unique_jobs: HashMap<(usize, usize, usize), usize> = HashMap::new();
    let mut job_keys: Vec<(usize, usize, usize)> = Vec::new();
    let mut needed_rem_indices: Vec<usize> = Vec::new();

    for &cand_idx in &picked {
        let cand = &all_cands[cand_idx];
        let tier = cand.ess.tier_enum();
        let target_slot = cand.slot;
        let target_full = match target_slot {
            AffixSlot::Prefix => item.open_prefixes == 0,
            AffixSlot::Suffix => item.open_suffixes == 0,
            _ => false,
        };

        for crystal in [None, Some(SideOmen::Sinistral), Some(SideOmen::Dextral)] {
            if target_full && crystal.map(SideOmen::target_slot) == Some(target_slot) {
                continue;
            }
            let action = CraftAction::Essence {
                tier,
                essence_name: cand.ess.name.clone(),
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
            let applicable_rem_indices: Vec<usize> = removable
                .iter()
                .filter(|&&(_, rm_slot)| forced_rem_slot.is_none_or(|req| rm_slot == req))
                .map(|&(rem_idx, _)| rem_idx)
                .collect();
            if applicable_rem_indices.is_empty() {
                continue;
            }
            if crystal.is_some() && applicable_rem_indices.len() == removable.len() {
                continue;
            }

            let (action_label, cost_tuple) = match crystal {
                None => (cand.ess.name.clone(), cand.base_cost.clone()),
                Some(SideOmen::Sinistral) => {
                    let mats = [
                        (cand.ess.name.as_str(), 1),
                        ("Omen of Sinistral Crystallisation", 1),
                    ];
                    let Some(c) = resolve_mats_cost(&mats, wallet, economy, live_div) else {
                        continue;
                    };
                    (format!("{} + Sinistral Crystallisation", cand.ess.name), c)
                }
                Some(SideOmen::Dextral) => {
                    let mats = [
                        (cand.ess.name.as_str(), 1),
                        ("Omen of Dextral Crystallisation", 1),
                    ];
                    let Some(c) = resolve_mats_cost(&mats, wallet, economy, live_div) else {
                        continue;
                    };
                    (format!("{} + Dextral Crystallisation", cand.ess.name), c)
                }
            };

            for &rem_idx in &applicable_rem_indices {
                if !needed_rem_indices.contains(&rem_idx) {
                    needed_rem_indices.push(rem_idx);
                }
                for ci in 0..cand.cand_mods.len() {
                    let key = (rem_idx, cand_idx, ci);
                    unique_jobs.entry(key).or_insert_with(|| {
                        let id = job_keys.len();
                        job_keys.push(key);
                        id
                    });
                }
            }

            plans.push(CrystalPlan {
                cand_idx,
                action_label,
                forced_rem_slot,
                applicable_rem_indices,
                cost_ex: cost_tuple.0,
                cost_label: cost_tuple.1,
                owned_all: cost_tuple.2,
                missing_mats: cost_tuple.3,
            });
        }
    }
    if plans.is_empty() || job_keys.is_empty() {
        return;
    }

    // Stage 2: Lazily populate shared `stripped_cache` and run ONE parallel batch of ML evals!
    for &rem_idx in &needed_rem_indices {
        stripped_cache.ensure(rem_idx, &item.explicit_mods[rem_idx]);
    }
    let mut sim_exts: Vec<V3RawExtract> = Vec::with_capacity(job_keys.len());
    for &(rem_idx, cand_idx, ci) in &job_keys {
        let (s_ext, s_ctx) = stripped_cache.get(rem_idx).expect("stripped_cache ensured");
        let cm = all_cands[cand_idx].cand_mods[ci];
        sim_exts.push(apply_mod_to_v3_extract_with_ctx(
            s_ext, s_ctx, None, cm, false,
        ));
    }
    let preds = eval_v3_raw_point_batch(&sim_exts);
    let eval_results: Vec<Option<(f64, f64, f64)>> = preds
        .into_iter()
        .map(|pred_opt| {
            let pred = pred_opt?;
            let (fair, _, fam_sig, iqr) =
                v3_pred_post_lcb(pred, base_pred, live_div, base_cal_ln, price_cap, item.ilvl);
            (fair.is_finite() && fair > 0.0).then_some((fair, fam_sig, iqr))
        })
        .collect();

    // Stage 3: Score each plan from `eval_results`, deferring clipboard rendering strictly to
    // the winning outcome of the top 4 recommendations!
    struct DeferredPerfRec<'a> {
        rec: ProfitMoveRecommendation,
        winner: Option<(f64, usize, &'a CraftMod, bool)>,
    }
    let mut recs: Vec<DeferredPerfRec<'_>> = Vec::with_capacity(plans.len());

    for plan in plans {
        let cand = &all_cands[plan.cand_idx];
        let n_total = plan.applicable_rem_indices.len() * cand.cand_mods.len();
        let mut outcomes: Vec<(f64, f64)> = Vec::with_capacity(n_total);
        let mut sum_sigma = 0.0f64;
        let mut sum_iqr = 0.0f64;
        let mut best_winner: Option<(f64, usize, &CraftMod, bool)> = None;
        let p_each = 1.0 / (n_total as f64);

        for &rem_idx in &plan.applicable_rem_indices {
            for (ci, &cm) in cand.cand_mods.iter().enumerate() {
                let job_id = unique_jobs[&(rem_idx, plan.cand_idx, ci)];
                if let Some((fair, fam_sig, iqr)) = eval_results[job_id] {
                    outcomes.push((p_each, fair));
                    sum_sigma += p_each * fam_sig;
                    sum_iqr += p_each * iqr;
                    if best_winner.as_ref().is_none_or(|(bp, _, _, _)| fair > *bp) {
                        best_winner = Some((fair, job_id, cm, n_total > 1));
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
            .filter(|(_, px)| *px - current_price_ex - plan.cost_ex > 0.0)
            .map(|(p, _)| *p / p_sum)
            .sum::<f64>()
            .clamp(0.0, 1.0);
        let upside = outcomes.iter().map(|(_, px)| *px).fold(exp_post, f64::max);

        let gain = exp_post - current_price_ex;
        let net_profit = gain - plan.cost_ex;
        let verdict =
            classify_profit_verdict(net_profit, profit_prob, current_price_ex, plan.cost_ex);
        let stat_line = if cand.cand_mods.len() == 1 {
            short_mod_snippet(&cand.cand_mods[0].joined_stats())
        } else {
            format!(
                "{} (1 of {} attrs)",
                short_mod_snippet(
                    &cand.cand_mods[0]
                        .joined_stats()
                        .replace("Strength", "Str/Dex/Int")
                ),
                cand.cand_mods.len()
            )
        };
        let rem_desc = if let Some(req) = plan.forced_rem_slot {
            format!("removes 1 random {}", req.short_label())
        } else {
            "removes 1 random mod".to_string()
        };
        let summary = format!(
            "Guarantees {stat_line} ({rem_desc}) · Now {} · After {} ({} val, -{} cost, {} net)",
            format_ex_compact(current_price_ex, live_div),
            format_ex_compact(exp_post, live_div),
            format_signed_ex(gain, live_div),
            format_ex_compact(plan.cost_ex, live_div),
            format_signed_ex(net_profit, live_div),
        );
        let risk_note = if let Some(req) = plan.forced_rem_slot {
            format!(
                "⚠ Removes 1 random non-fractured {} (1-in-{})",
                req.short_label(),
                plan.applicable_rem_indices.len()
            )
        } else {
            format!(
                "⚠ Removes 1 random non-fractured mod (1-in-{})",
                plan.applicable_rem_indices.len()
            )
        };

        recs.push(DeferredPerfRec {
            rec: ProfitMoveRecommendation {
                action_label: plan.action_label,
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
                verify_probe: None,
            },
            winner: best_winner,
        });
    }

    recs.sort_by(|a, b| b.rec.net_profit_ex.total_cmp(&a.rec.net_profit_ex));
    for mut item_rec in recs.into_iter().take(4) {
        if let Some((fair, job_id, cm, is_multi)) = item_rec.winner {
            let sim = &sim_exts[job_id];
            let forced_lines: Vec<String> = cm
                .stats
                .iter()
                .map(|s| interpolate_stat_line(s, 0.5))
                .filter(|s| !s.trim().is_empty())
                .collect();
            item_rec.rec.verify_probe = Some(ProfitVerifyProbe {
                post_clipboard: render_post_craft_clipboard(item, sim),
                forced_mod_lines: forced_lines,
                is_anchor_ratio: is_multi,
                is_deterministic_mod: true,
                ml_probe_price_ex: fair,
                probe_stratum_prob: 1.0,
                probe_label: short_mod_snippet(&cm.joined_stats()),
                category: sim.category.clone(),
                base_name: item.base_name.clone(),
                ilvl: sim.ilvl.clamp(0, 100) as u8,
            });
        }
        out.push(item_rec.rec);
    }
}
