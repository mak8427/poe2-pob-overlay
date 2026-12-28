//! Magic and Rare Essence move evaluators and essence tier-quality scoring.

use std::collections::{HashMap, HashSet};

use super::NextMoveRecommendation;
use super::pricing::build_recommendation_str;
use super::scorer::{BuildModScorer, short_stat_line};
use crate::data::{
    AffixSlot, CraftMod, CraftPool, EssenceResolver, EssenceTier, ResolvedEssenceOutcome,
};
use crate::item_state::CraftItemState;
use crate::rules::{CraftAction, EssenceOmens, RulesConfig, SideOmen, validate_action};
use crate::wallet::WalletState;
use crate::weights::ProbabilityEstimate;
use poe2_core::text::clamp_prob;
use poe2_price::economy::EconomySnapshot;

#[allow(clippy::too_many_arguments)]
pub(super) fn evaluate_magic_essences(
    pool: &CraftPool,
    item: &CraftItemState,
    existing_groups: &HashSet<&str>,
    tier_ranks: &HashMap<&str, (u8, u8)>,
    item_ilvl: u8,
    scorer: &BuildModScorer,
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    div_rate: f64,
    rules_cfg: &RulesConfig,
    recs: &mut Vec<NextMoveRecommendation>,
) {
    let Some(base) = pool.find_base(&item.base_name) else {
        return;
    };

    // Keep the highest-tier legal & affordable essence per essence family (`Greater` > `Normal` > `Lesser`),
    // so a cheap low-tier Lesser Essence never displaces or outranks its Greater counterpart on endgame bases.
    let mut best_per_family: HashMap<String, (u8, f64, NextMoveRecommendation)> = HashMap::new();
    for ess in &pool.essences {
        let tier = ess.tier_enum();
        if !tier.is_magic_only() {
            continue;
        }
        let Some(outcome) = EssenceResolver::resolve_with_pool(ess, base, pool) else {
            continue;
        };
        let (target_slot, base_score, scaled_val, stat_summary, det_prob) =
            match evaluate_essence_outcome(
                pool,
                &outcome,
                tier,
                existing_groups,
                tier_ranks,
                item_ilvl,
                scorer,
            ) {
                Some(v) => v,
                None => continue,
            };
        if base_score < 0.45 {
            continue;
        }
        let action = CraftAction::Essence {
            tier,
            essence_name: ess.name.clone(),
            target_slot,
            omens: EssenceOmens::default(),
        };
        if !validate_action(item, &action, *rules_cfg).legal {
            continue;
        }
        let prob = ProbabilityEstimate::deterministic(det_prob);
        let mats = [(ess.name.as_str(), 1u32)];
        let gain_note = format!("Guarantees {stat_summary}");
        let risk_note = "✓ Safe: upgrades Magic to Rare (+1 guaranteed mod)".to_string();

        if let Some(rec) = build_recommendation_str(
            ess.name.clone(),
            prob,
            &mats,
            scaled_val * det_prob,
            gain_note,
            risk_note,
            wallet,
            economy,
            div_rate,
        ) {
            let tier_pri = match tier {
                EssenceTier::Greater => 3u8,
                EssenceTier::Normal => 2u8,
                EssenceTier::Lesser => 1u8,
                _ => 0u8,
            };
            let fam_key = if !ess.essence_type.is_empty() {
                ess.essence_type.to_ascii_lowercase()
            } else {
                match &outcome {
                    ResolvedEssenceOutcome::GuaranteedMod(mid) => pool
                        .find_mod(mid)
                        .filter(|cm| !cm.group.is_empty())
                        .map(|cm| format!("{:?}:{}", target_slot, cm.group.to_ascii_lowercase()))
                        .unwrap_or_else(|| ess.name.to_ascii_lowercase()),
                    ResolvedEssenceOutcome::AttributeChoice(_) => {
                        format!("{target_slot:?}:attribute_choice")
                    }
                    ResolvedEssenceOutcome::MarkOfTheAbyssalLord => {
                        ess.name.to_ascii_lowercase()
                    }
                }
            };
            let replace = match best_per_family.get(&fam_key) {
                None => true,
                Some((cur_pri, cur_scaled, cur_rec)) => {
                    tier_pri > *cur_pri
                        || (tier_pri == *cur_pri
                            && (scaled_val > *cur_scaled + 1e-6
                                || ((scaled_val - *cur_scaled).abs() <= 1e-6
                                    && rec.ev_score > cur_rec.ev_score)))
                }
            };
            if replace {
                best_per_family.insert(fam_key, (tier_pri, scaled_val, rec));
            }
        }
    }
    let mut ess_candidates: Vec<(f64, NextMoveRecommendation)> = best_per_family
        .into_values()
        .map(|(_, _, r)| (r.ev_score, r))
        .collect();
    ess_candidates.sort_by(|a, b| b.0.total_cmp(&a.0));
    recs.extend(ess_candidates.into_iter().take(3).map(|(_, r)| r));
}

#[allow(clippy::too_many_arguments)]
pub(super) fn evaluate_rare_perfect_essences(
    pool: &CraftPool,
    item: &CraftItemState,
    existing_groups: &HashSet<&str>,
    tier_ranks: &HashMap<&str, (u8, u8)>,
    item_ilvl: u8,
    existing_values: &[f64],
    scorer: &BuildModScorer,
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    div_rate: f64,
    rules_cfg: &RulesConfig,
    recs: &mut Vec<NextMoveRecommendation>,
) {
    let Some(base) = pool.find_base(&item.base_name) else {
        return;
    };

    let mut ess_candidates: Vec<(f64, NextMoveRecommendation)> = Vec::new();

    for ess in &pool.essences {
        let tier = ess.tier_enum();
        if !tier.is_rare_only() {
            continue;
        }
        let Some(outcome) = EssenceResolver::resolve_with_pool(ess, base, pool) else {
            continue;
        };
        let (target_slot, base_score, mod_val, stat_summary, det_mod_prob) =
            match evaluate_essence_outcome(
                pool,
                &outcome,
                tier,
                existing_groups,
                tier_ranks,
                item_ilvl,
                scorer,
            ) {
                Some(v) => v,
                None => continue,
            };
        if base_score < 0.55 {
            continue;
        }

        for crystal in [None, Some(SideOmen::Sinistral), Some(SideOmen::Dextral)] {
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

            // When `target_slot` has 0 open slots, even without Crystallisation PoE 2 MUST remove
            // a mod on `target_slot` to make room for the guaranteed Essence mod!
            let target_slot_full = match target_slot {
                AffixSlot::Prefix => item.open_prefixes == 0,
                AffixSlot::Suffix => item.open_suffixes == 0,
                _ => false,
            };
            let forced_slot = crystal
                .map(SideOmen::target_slot)
                .or_else(|| target_slot_full.then_some(target_slot));

            let removable: Vec<usize> = item
                .explicit_mods
                .iter()
                .filter(|m| !m.is_fractured)
                .filter(|m| forced_slot.map(|s| m.slot == s).unwrap_or(true))
                .map(|m| m.index)
                .collect();
            if removable.is_empty() {
                continue;
            }

            // Identify vital mods on the removable side gated strictly on build value
            // (prevents dead T1 Stun Threshold / Light Radius from blocking upgrades!).
            let vital_indices: Vec<usize> = removable
                .iter()
                .copied()
                .filter(|&idx| {
                    let v = existing_values.get(idx).copied().unwrap_or(0.0);
                    v >= 0.65 || (item.explicit_mods[idx].tier_rank == Some(1) && v >= 0.45)
                })
                .collect();

            // Skip if removing a vital mod is unavoidable!
            if vital_indices.len() == removable.len() {
                continue;
            }

            let p_remove_vital = (vital_indices.len() as f64) / (removable.len() as f64);
            let p_clean = (1.0 - p_remove_vital) * det_mod_prob;
            let avg_rem_val: f64 = removable
                .iter()
                .map(|&idx| existing_values.get(idx).copied().unwrap_or(0.0))
                .sum::<f64>()
                / (removable.len() as f64);

            let net_val = (mod_val * det_mod_prob - avg_rem_val * 0.85).max(0.0);
            if net_val <= 0.05 {
                continue;
            }

            let mut mats: [(&str, u32); 2] = [(ess.name.as_str(), 1u32), ("", 0)];
            let mut mats_len = 1usize;
            let action_label = match crystal {
                None => ess.name.clone(),
                Some(SideOmen::Sinistral) => {
                    mats[mats_len] = ("Omen of Sinistral Crystallisation", 1);
                    mats_len += 1;
                    format!("{} + Omen of Sinistral Crystallisation", ess.name)
                }
                Some(SideOmen::Dextral) => {
                    mats[mats_len] = ("Omen of Dextral Crystallisation", 1);
                    mats_len += 1;
                    format!("{} + Omen of Dextral Crystallisation", ess.name)
                }
            };

            let risk_note = if vital_indices.is_empty() {
                match crystal {
                    Some(SideOmen::Sinistral) => "✓ Removes 1 random low-tier Prefix".to_string(),
                    Some(SideOmen::Dextral) => "✓ Removes 1 random low-tier Suffix".to_string(),
                    None => "⚠ Removes 1 random unlocked mod".to_string(),
                }
            } else {
                let sample_vital = short_stat_line(&item.explicit_mods[vital_indices[0]].line);
                format!(
                    "⚠ {:.0}% risk of removing {sample_vital}",
                    p_remove_vital * 100.0
                )
            };

            let gain_note = format!("Guarantees {stat_summary}");
            let prob = ProbabilityEstimate::deterministic(p_clean);

            if let Some(rec) = build_recommendation_str(
                action_label,
                prob,
                &mats[..mats_len],
                net_val,
                gain_note,
                risk_note,
                wallet,
                economy,
                div_rate,
            ) {
                ess_candidates.push((rec.ev_score, rec));
            }
        }
    }

    ess_candidates.sort_by(|a, b| b.0.total_cmp(&a.0));
    recs.extend(ess_candidates.into_iter().take(2).map(|(_, r)| r));
}

pub(super) fn essence_tier_quality_factor(
    cm: &CraftMod,
    essence_tier: EssenceTier,
    tier_ranks: &HashMap<&str, (u8, u8)>,
    item_ilvl: u8,
) -> f64 {
    if let Some(&(rank, total)) = tier_ranks.get(cm.id.as_str()) {
        if total <= 1 {
            return 1.0;
        }
        let r = rank.clamp(1, total);
        let ratio = f64::from(total - r) / f64::from(total - 1);
        return match essence_tier {
            EssenceTier::Perfect | EssenceTier::Corrupted => 1.0,
            // Smooth rank-ratio curve floored >= 0.72 so deep 10–13 tier Greater Essences
            // (e.g. T6/13 Life, T4/10 Weapon flat ele) retain realistic top-tier quality.
            EssenceTier::Greater => 0.72 + 0.28 * ratio,
            EssenceTier::Normal => 0.38 + 0.32 * ratio,
            // Cap Lesser Essences <= 0.25 on multi-tier bases (including 3-tier groups like
            // `ItemFoundRarityIncrease`) so low-tier filler never beats Greater Essences.
            EssenceTier::Lesser => 0.06 + 0.19 * ratio,
        };
    }
    if cm.level > item_ilvl && matches!(essence_tier, EssenceTier::Greater | EssenceTier::Normal) {
        return 1.0;
    }
    match essence_tier {
        EssenceTier::Perfect | EssenceTier::Corrupted => 1.0,
        EssenceTier::Greater => 0.82,
        EssenceTier::Normal => 0.45,
        EssenceTier::Lesser => 0.12,
    }
}

/// Evaluates an Essence outcome and returns `(slot, base_score, scaled_val, stat_summary, det_prob)`.
pub(super) fn evaluate_essence_outcome(
    pool: &CraftPool,
    outcome: &ResolvedEssenceOutcome,
    essence_tier: EssenceTier,
    existing_groups: &HashSet<&str>,
    tier_ranks: &HashMap<&str, (u8, u8)>,
    item_ilvl: u8,
    scorer: &BuildModScorer,
) -> Option<(AffixSlot, f64, f64, String, f64)> {
    match outcome {
        ResolvedEssenceOutcome::GuaranteedMod(mid) => {
            let cm = pool.find_mod(mid)?;
            if !cm.group.is_empty() && existing_groups.contains(cm.group.as_str()) {
                return None;
            }
            let base_score = scorer.score_mod(cm);
            let tq = essence_tier_quality_factor(cm, essence_tier, tier_ranks, item_ilvl);
            let scaled_val = base_score * tq;
            Some((
                cm.slot(),
                base_score,
                scaled_val,
                cm.primary_stat().trim().to_string(),
                1.0,
            ))
        }
        ResolvedEssenceOutcome::AttributeChoice(mids) => {
            // Exclude attribute mod groups already present on the item!
            let eligible_mods: Vec<&CraftMod> = mids
                .iter()
                .filter_map(|mid| pool.find_mod(mid))
                .filter(|cm| cm.group.is_empty() || !existing_groups.contains(cm.group.as_str()))
                .collect();
            if eligible_mods.is_empty() {
                return None;
            }
            let mut desired_base_sum = 0.0f64;
            let mut desired_scaled_sum = 0.0f64;
            let mut desired = 0usize;
            let mut slot = AffixSlot::Suffix;
            for cm in &eligible_mods {
                slot = cm.slot();
                let base_s = scorer.score_mod(cm);
                if base_s >= 0.50 {
                    let tq = essence_tier_quality_factor(cm, essence_tier, tier_ranks, item_ilvl);
                    desired += 1;
                    desired_base_sum += base_s;
                    desired_scaled_sum += base_s * tq;
                }
            }
            if desired == 0 {
                return None;
            }
            let avg_base = desired_base_sum / (desired as f64);
            let avg_scaled = desired_scaled_sum / (desired as f64);
            let prob = clamp_prob((desired as f64) / (eligible_mods.len() as f64));
            let label = if eligible_mods.len() == 1 {
                eligible_mods[0].primary_stat().trim().to_string()
            } else {
                "Attributes (Str/Dex/Int)".to_string()
            };
            Some((slot, avg_base, avg_scaled, label, prob))
        }
        ResolvedEssenceOutcome::MarkOfTheAbyssalLord => None,
    }
}
