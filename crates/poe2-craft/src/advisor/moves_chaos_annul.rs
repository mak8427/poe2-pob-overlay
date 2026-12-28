//! Chaos (Whittling, Erasure, Plain) and Annulment move evaluators.

use std::collections::HashSet;

use super::NextMoveRecommendation;
use super::moves_exalt::effective_tags_without_mod;
use super::prepared::{
    PreparedMod, filter_prepared_excluding_into, format_targets_note_prepared, prepare_mods,
    single_roll_stats_mixed_slots,
};
use super::pricing::{build_recommendation_str, mats_permitted_by_wallet};
use super::scorer::{BuildModScorer, short_stat_line};
use crate::data::{AffixSlot, CraftPool, ModPoolKind};
use crate::item_state::{CraftItemState, ItemRarity};
use crate::rules::{
    AnnulOmen, ChaosOmens, CraftAction, CurrencyOrb, RulesConfig, SideOmen,
    annul_removal_distribution, chaos_add_possible_slots, chaos_removal_distribution,
    orb_level_floor, validate_action,
};
use crate::wallet::WalletState;
use crate::weights::{ProbabilityEstimate, WeightProvenance, WeightTable};
use poe2_core::text::clamp_prob;
use poe2_price::economy::EconomySnapshot;

#[allow(clippy::too_many_arguments)]
pub(super) fn evaluate_whittling_chaos<'a>(
    pool: &'a CraftPool,
    item: &CraftItemState,
    prepared_item: &[&PreparedMod<'a>],
    post_removal_cache: &mut [Option<Vec<PreparedMod<'a>>>; 8],
    existing_values: &[f64],
    ilvl: u8,
    is_jewel: bool,
    item_pools: &[ModPoolKind],
    scorer: &BuildModScorer,
    target_threshold: f64,
    weights: &WeightTable,
    base_bucket: &str,
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    div_rate: f64,
    rules_cfg: &RulesConfig,
    recs: &mut Vec<NextMoveRecommendation>,
) {
    if item.has_unrevealed_desecrated() {
        // Never recommend Whittling while an unrevealed Desecrated mod causes preview desync.
        return;
    }

    let plain_whittle = item.whittling_target();
    let candidates: [(Option<SideOmen>, &str); 3] = [
        (None, "Chaos Orb + Omen of Whittling"),
        (
            Some(SideOmen::Sinistral),
            "Chaos Orb + Omen of Whittling + Sinistral Erasure",
        ),
        (
            Some(SideOmen::Dextral),
            "Chaos Orb + Omen of Whittling + Dextral Erasure",
        ),
    ];

    for (erasure, label) in candidates {
        let assess = match erasure {
            Some(SideOmen::Sinistral) => item.whittling_with_erasure_target(AffixSlot::Prefix),
            Some(SideOmen::Dextral) => item.whittling_with_erasure_target(AffixSlot::Suffix),
            None => plain_whittle.clone(),
        };
        if assess.target_indices.is_empty()
            || assess.blocked_by_unrevealed_desecrated
            || assess.is_ambiguous
        {
            continue;
        }
        // Skip redundant Erasure when plain Whittling is unambiguous and already targets the exact same mod(s)!
        if erasure.is_some()
            && !plain_whittle.is_ambiguous
            && assess.target_indices == plain_whittle.target_indices
        {
            continue;
        }

        // Only recommend Whittling when a low-iLv junk mod is targeted (expected removed value < 0.50).
        let avg_removed_val: f64 = assess
            .target_indices
            .iter()
            .map(|&idx| existing_values.get(idx).copied().unwrap_or(0.5))
            .sum::<f64>()
            / (assess.target_indices.len() as f64);
        let is_low_ilvl_junk = avg_removed_val < 0.50
            || assess
                .target_ilvl
                .is_some_and(|lvl| lvl <= 45 && avg_removed_val < 0.65);
        if !is_low_ilvl_junk {
            continue;
        }

        let omens = ChaosOmens {
            whittling: true,
            erasure,
        };
        let rem_dist = chaos_removal_distribution(item, omens);
        if rem_dist.is_empty() {
            continue;
        }

        let mut filt_buf: Vec<&PreparedMod<'_>> = Vec::with_capacity(prepared_item.len());
        let mut post_groups_stack: [&str; 8] = [""; 8];

        // Evaluate Chaos, Greater Chaos (iLv 35+), and Perfect Chaos (iLv 50+) with Whittling!
        let chaos_orbs: [(CurrencyOrb, &str, &str); 3] = [
            (CurrencyOrb::Chaos, "Chaos Orb", ""),
            (CurrencyOrb::GreaterChaos, "Greater Chaos Orb", "Greater "),
            (CurrencyOrb::PerfectChaos, "Perfect Chaos Orb", "Perfect "),
        ];

        for (orb, orb_mat, orb_prefix) in chaos_orbs {
            let action = CraftAction::Chaos { orb, omens };
            if !validate_action(item, &action, *rules_cfg).legal {
                continue;
            }
            let mut mats: [(&str, u32); 3] = [(orb_mat, 1), ("Omen of Whittling", 1), ("", 0)];
            let mut mats_len = 2usize;
            if let Some(side) = erasure {
                let e_name = match side {
                    SideOmen::Sinistral => "Omen of Sinistral Erasure",
                    SideOmen::Dextral => "Omen of Dextral Erasure",
                };
                mats[mats_len] = (e_name, 1);
                mats_len += 1;
            }
            if !mats_permitted_by_wallet(&mats[..mats_len], wallet, economy) {
                continue;
            }
            let floor = orb_level_floor(orb);

            let mut mid_acc = 0.0f64;
            let mut low_acc = 0.0f64;
            let mut high_acc = 0.0f64;
            let mut exp_val_acc = 0.0f64;
            let mut prov = WeightProvenance::Deterministic;
            let mut gain_note = String::new();

            for (step_idx, &(rem_idx, p_rem)) in rem_dist.iter().enumerate() {
                let rem_mod = &item.explicit_mods[rem_idx];
                let add_slots = chaos_add_possible_slots(item, rem_mod.slot);
                if add_slots.is_empty() {
                    continue;
                }
                let mut pg_len = 0usize;
                for (i, m) in item.explicit_mods.iter().enumerate() {
                    if i != rem_idx && !m.group.is_empty() && pg_len < post_groups_stack.len() {
                        post_groups_stack[pg_len] = m.group.as_str();
                        pg_len += 1;
                    }
                }
                let post_groups = &post_groups_stack[..pg_len];

                let (est, rep_ev, note_opt) = if rem_mod.added_tags.is_empty() {
                    filter_prepared_excluding_into(
                        prepared_item.iter().copied(),
                        post_groups,
                        &add_slots,
                        floor,
                        false,
                        &mut filt_buf,
                    );
                    let (e, ev, _) = single_roll_stats_mixed_slots(&filt_buf, &add_slots);
                    let note = if step_idx == 0 {
                        Some(format_targets_note_prepared(&filt_buf))
                    } else {
                        None
                    };
                    (e, ev, note)
                } else {
                    let owned_fallback;
                    let prep: &[PreparedMod<'a>] = if rem_idx < post_removal_cache.len() {
                        post_removal_cache[rem_idx].get_or_insert_with(|| {
                            let post_tags = effective_tags_without_mod(pool, item, rem_idx);
                            let post_tag_refs: HashSet<&str> =
                                post_tags.iter().map(String::as_str).collect();
                            let elig = pool.eligible_mods_for_item(
                                &post_tag_refs,
                                ilvl,
                                item_pools,
                                None,
                                !is_jewel,
                            );
                            prepare_mods(&elig, scorer, target_threshold, weights, base_bucket)
                        })
                    } else {
                        let post_tags = effective_tags_without_mod(pool, item, rem_idx);
                        let post_tag_refs: HashSet<&str> =
                            post_tags.iter().map(String::as_str).collect();
                        let elig = pool.eligible_mods_for_item(
                            &post_tag_refs,
                            ilvl,
                            item_pools,
                            None,
                            !is_jewel,
                        );
                        owned_fallback =
                            prepare_mods(&elig, scorer, target_threshold, weights, base_bucket);
                        &owned_fallback
                    };
                    let mut local_filt: Vec<&PreparedMod<'a>> = Vec::with_capacity(prep.len());
                    filter_prepared_excluding_into(
                        prep,
                        post_groups,
                        &add_slots,
                        floor,
                        false,
                        &mut local_filt,
                    );
                    let (e, ev, _) = single_roll_stats_mixed_slots(&local_filt, &add_slots);
                    let note = if step_idx == 0 {
                        Some(format_targets_note_prepared(&local_filt))
                    } else {
                        None
                    };
                    (e, ev, note)
                };

                mid_acc += p_rem * est.mid;
                low_acc += p_rem * est.low;
                high_acc += p_rem * est.high;
                exp_val_acc += p_rem * rep_ev;
                prov = prov.combine(est.provenance);
                if let Some(n) = note_opt {
                    gain_note = n;
                }
            }

            let mid = clamp_prob(mid_acc);
            let prob_est = ProbabilityEstimate {
                mid,
                low: clamp_prob(low_acc).min(mid),
                high: clamp_prob(high_acc).max(mid),
                provenance: prov,
            };
            if prob_est.mid <= 0.0 {
                continue;
            }

            let rem_mod = &item.explicit_mods[assess.target_indices[0]];
            let risk_note = if assess.is_tie {
                format!(
                    "⚠ Removes 1 of {} tied iLv {} mods",
                    assess.target_indices.len(),
                    assess.target_ilvl.unwrap_or(0)
                )
            } else {
                format!(
                    "⚒ Removes {} (iLv {})",
                    short_stat_line(&rem_mod.line),
                    assess.target_ilvl.unwrap_or(0)
                )
            };

            let net_val = exp_val_acc - avg_removed_val;
            if !net_val.is_finite() || net_val <= 0.0 {
                continue;
            }

            let eff_label = if orb_prefix.is_empty() {
                label.to_string()
            } else {
                format!("{orb_prefix}{label}")
            };

            if let Some(rec) = build_recommendation_str(
                eff_label,
                prob_est,
                &mats[..mats_len],
                net_val,
                gain_note,
                risk_note,
                wallet,
                economy,
                div_rate,
            ) {
                recs.push(rec);
            }
        }
    }
}

/// Evaluates Plain / Greater / Perfect Chaos Orb (without Whittling) and standalone
/// `Sinistral/Dextral Erasure` on Rare items — essential for Fractured T1 bases and budget
/// rerolling on full 6-mod Rares when 1,200 Ex Whittling is overkill.
#[allow(clippy::too_many_arguments)]
pub(super) fn evaluate_plain_and_erasure_chaos<'a>(
    pool: &'a CraftPool,
    item: &CraftItemState,
    prepared_item: &[&PreparedMod<'a>],
    post_removal_cache: &mut [Option<Vec<PreparedMod<'a>>>; 8],
    existing_values: &[f64],
    ilvl: u8,
    is_jewel: bool,
    item_pools: &[ModPoolKind],
    scorer: &BuildModScorer,
    target_threshold: f64,
    weights: &WeightTable,
    base_bucket: &str,
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    div_rate: f64,
    rules_cfg: &RulesConfig,
    recs: &mut Vec<NextMoveRecommendation>,
) {
    let is_full = item.open_prefixes == 0 && item.open_suffixes == 0;
    let has_fractured = item.has_fractured();
    if !has_fractured && !is_full && item.explicit_mods.len() < 4 {
        return;
    }

    let mut filt_buf: Vec<&PreparedMod<'_>> = Vec::with_capacity(prepared_item.len());
    let mut post_groups_stack: [&str; 8] = [""; 8];
    let mut best_plain: Option<(f64, NextMoveRecommendation)> = None;

    for erasure in [None, Some(SideOmen::Sinistral), Some(SideOmen::Dextral)] {
        let omens = ChaosOmens {
            whittling: false,
            erasure,
        };
        let rem_dist = chaos_removal_distribution(item, omens);
        if rem_dist.is_empty() {
            continue;
        }
        let avg_rem: f64 = rem_dist
            .iter()
            .map(|&(idx, p)| p * existing_values.get(idx).copied().unwrap_or(0.0))
            .sum();
        let vital_risk: f64 = rem_dist
            .iter()
            .filter(|&&(idx, _)| existing_values.get(idx).copied().unwrap_or(0.0) >= 0.65)
            .map(|&(_, p)| p)
            .sum();
        // Only recommend blind/side Chaos if expected removed value is modest and vital risk is acceptable.
        if avg_rem >= 0.52 || vital_risk > 0.50 {
            continue;
        }
        // Skip standalone Erasure unless it meaningfully reduces vital-mod risk vs plain Chaos.
        if erasure.is_some() && vital_risk > 0.25 {
            continue;
        }

        for (orb, orb_mat, orb_short) in [
            (CurrencyOrb::Chaos, "Chaos Orb", "Chaos Orb"),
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
            let action = CraftAction::Chaos { orb, omens };
            if !validate_action(item, &action, *rules_cfg).legal {
                continue;
            }
            let mut mats: [(&str, u32); 2] = [(orb_mat, 1), ("", 0)];
            let mats_len = match erasure {
                None => 1,
                Some(SideOmen::Sinistral) => {
                    mats[1] = ("Omen of Sinistral Erasure", 1);
                    2
                }
                Some(SideOmen::Dextral) => {
                    mats[1] = ("Omen of Dextral Erasure", 1);
                    2
                }
            };
            if !mats_permitted_by_wallet(&mats[..mats_len], wallet, economy) {
                continue;
            }
            let floor = orb_level_floor(orb);

            let mut mid_acc = 0.0f64;
            let mut low_acc = 0.0f64;
            let mut high_acc = 0.0f64;
            let mut exp_val_acc = 0.0f64;
            let mut prov = WeightProvenance::Deterministic;
            let mut gain_note = String::new();

            for (step_idx, &(rem_idx, p_rem)) in rem_dist.iter().enumerate() {
                let rem_mod = &item.explicit_mods[rem_idx];
                let add_slots = chaos_add_possible_slots(item, rem_mod.slot);
                if add_slots.is_empty() {
                    continue;
                }
                let mut pg_len = 0usize;
                for (i, m) in item.explicit_mods.iter().enumerate() {
                    if i != rem_idx && !m.group.is_empty() && pg_len < post_groups_stack.len() {
                        post_groups_stack[pg_len] = m.group.as_str();
                        pg_len += 1;
                    }
                }
                let post_groups = &post_groups_stack[..pg_len];
                let (est, rep_ev, note_opt) = if rem_mod.added_tags.is_empty() {
                    filter_prepared_excluding_into(
                        prepared_item.iter().copied(),
                        post_groups,
                        &add_slots,
                        floor,
                        false,
                        &mut filt_buf,
                    );
                    let (e, ev, _) = single_roll_stats_mixed_slots(&filt_buf, &add_slots);
                    (
                        e,
                        ev,
                        (step_idx == 0).then(|| format_targets_note_prepared(&filt_buf)),
                    )
                } else {
                    let owned_fallback;
                    let prep: &[PreparedMod<'a>] = if rem_idx < post_removal_cache.len() {
                        post_removal_cache[rem_idx].get_or_insert_with(|| {
                            let post_tags = effective_tags_without_mod(pool, item, rem_idx);
                            let post_tag_refs: HashSet<&str> =
                                post_tags.iter().map(String::as_str).collect();
                            let elig = pool.eligible_mods_for_item(
                                &post_tag_refs,
                                ilvl,
                                item_pools,
                                None,
                                !is_jewel,
                            );
                            prepare_mods(&elig, scorer, target_threshold, weights, base_bucket)
                        })
                    } else {
                        let post_tags = effective_tags_without_mod(pool, item, rem_idx);
                        let post_tag_refs: HashSet<&str> =
                            post_tags.iter().map(String::as_str).collect();
                        let elig = pool.eligible_mods_for_item(
                            &post_tag_refs,
                            ilvl,
                            item_pools,
                            None,
                            !is_jewel,
                        );
                        owned_fallback =
                            prepare_mods(&elig, scorer, target_threshold, weights, base_bucket);
                        &owned_fallback
                    };
                    let mut local_filt: Vec<&PreparedMod<'a>> = Vec::with_capacity(prep.len());
                    filter_prepared_excluding_into(
                        prep,
                        post_groups,
                        &add_slots,
                        floor,
                        false,
                        &mut local_filt,
                    );
                    let (e, ev, _) = single_roll_stats_mixed_slots(&local_filt, &add_slots);
                    (
                        e,
                        ev,
                        (step_idx == 0).then(|| format_targets_note_prepared(&local_filt)),
                    )
                };
                mid_acc += p_rem * est.mid;
                low_acc += p_rem * est.low;
                high_acc += p_rem * est.high;
                exp_val_acc += p_rem * rep_ev;
                prov = prov.combine(est.provenance);
                if let Some(n) = note_opt {
                    gain_note = n;
                }
            }

            let net_val = exp_val_acc - avg_rem;
            if !net_val.is_finite() || net_val <= 0.08 {
                continue;
            }
            let mid = clamp_prob(mid_acc);
            let prob_est = ProbabilityEstimate {
                mid,
                low: clamp_prob(low_acc).min(mid),
                high: clamp_prob(high_acc).max(mid),
                provenance: prov,
            };
            let (label, risk_note): (String, String) = match erasure {
                None => (
                    orb_short.to_string(),
                    if has_fractured {
                        "✓ Fractured mod protected · swaps 1 random non-fractured mod".to_string()
                    } else {
                        format!(
                            "⚠ Swaps 1 random mod ({:.0}% risk to hit a keeper)",
                            vital_risk * 100.0
                        )
                    },
                ),
                Some(SideOmen::Sinistral) => (
                    format!("{orb_short} + Omen of Sinistral Erasure"),
                    "⚠ Removes a random Prefix (protects all Suffixes)".to_string(),
                ),
                Some(SideOmen::Dextral) => (
                    format!("{orb_short} + Omen of Dextral Erasure"),
                    "⚠ Removes a random Suffix (protects all Prefixes)".to_string(),
                ),
            };
            if let Some(rec) = build_recommendation_str(
                label,
                prob_est,
                &mats[..mats_len],
                net_val,
                gain_note,
                risk_note,
                wallet,
                economy,
                div_rate,
            ) {
                if erasure.is_some() {
                    recs.push(rec);
                } else if best_plain.as_ref().is_none_or(|(ev, _)| rec.ev_score > *ev) {
                    best_plain = Some((rec.ev_score, rec));
                }
            }
        }
    }
    if let Some((_, rec)) = best_plain {
        recs.push(rec);
    }
}

/// Evaluates `Orb of Annulment` (+ `Omen of Light` to clear bricked Desecrated mods, plus
/// `Sinistral/Dextral Annulment` and Magic 2-mod isolation).
#[allow(clippy::too_many_arguments)]
pub(super) fn evaluate_annul_moves(
    item: &CraftItemState,
    existing_values: &[f64],
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    div_rate: f64,
    rules_cfg: &RulesConfig,
    recs: &mut Vec<NextMoveRecommendation>,
) {
    // 1. Omen of Light + Orb of Annulment (100% deterministic removal of a weak Desecrated mod!)
    let light_action = CraftAction::Annul {
        omen: Some(AnnulOmen::Light),
    };
    if validate_action(item, &light_action, *rules_cfg).legal
        && let Some(desec_mod) = item
            .explicit_mods
            .iter()
            .find(|m| (m.is_desecrated || m.is_unrevealed_desecrated) && !m.is_fractured)
    {
        let desec_val = existing_values.get(desec_mod.index).copied().unwrap_or(0.0);
        if !desec_mod.is_unrevealed_desecrated && desec_val < 0.55 {
            let net_val = (0.75 - desec_val).clamp(0.15, 0.70);
            if let Some(rec) = build_recommendation_str(
                "Orb of Annulment + Omen of Light".to_string(),
                ProbabilityEstimate::deterministic(1.0),
                &[("Orb of Annulment", 1), ("Omen of Light", 1)],
                net_val,
                format!(
                    "Cleanly strips weak Desecrated mod ({}) so you can re-Desecrate",
                    short_stat_line(&desec_mod.line)
                ),
                "✓ Safe: removes ONLY the Desecrated modifier".to_string(),
                wallet,
                economy,
                div_rate,
            ) {
                recs.push(rec);
            }
        }
    }

    // 2. Magic 2-mod Annul (isolate a single T1 keeper when the 2nd mod is dead)
    if item.rarity == ItemRarity::Magic && item.explicit_mods.len() == 2 {
        let v0 = existing_values.first().copied().unwrap_or(0.0);
        let v1 = existing_values.get(1).copied().unwrap_or(0.0);
        let (hi, lo, lo_idx) = if v0 >= v1 { (v0, v1, 1) } else { (v1, v0, 0) };
        if hi >= 0.72
            && lo < 0.25
            && validate_action(item, &CraftAction::Annul { omen: None }, *rules_cfg).legal
            && let Some(rec) = build_recommendation_str(
                "Orb of Annulment".to_string(),
                ProbabilityEstimate::deterministic(0.5),
                &[("Orb of Annulment", 1)],
                0.22,
                format!(
                    "50% chance to isolate keeper by removing {}",
                    short_stat_line(&item.explicit_mods[lo_idx].line)
                ),
                "⚠ 50% risk of deleting your keeper mod".to_string(),
                wallet,
                economy,
                div_rate,
            )
        {
            recs.push(rec);
        }
        return;
    }

    // 3. Rare Sinistral / Dextral Annulment to free a full side when all mods on that side are weak
    if item.rarity == ItemRarity::Rare {
        for (omen, omen_mat, slot, side_name) in [
            (
                AnnulOmen::SinistralAnnulment,
                "Omen of Sinistral Annulment",
                AffixSlot::Prefix,
                "Prefix",
            ),
            (
                AnnulOmen::DextralAnnulment,
                "Omen of Dextral Annulment",
                AffixSlot::Suffix,
                "Suffix",
            ),
        ] {
            let side_full = match slot {
                AffixSlot::Prefix => item.open_prefixes == 0,
                AffixSlot::Suffix => item.open_suffixes == 0,
                _ => false,
            };
            if !side_full {
                continue;
            }
            let act = CraftAction::Annul { omen: Some(omen) };
            if !validate_action(item, &act, *rules_cfg).legal {
                continue;
            }
            let dist = annul_removal_distribution(item, Some(omen));
            if dist.is_empty() {
                continue;
            }
            let junk_prob: f64 = dist
                .iter()
                .filter(|&&(idx, _)| existing_values.get(idx).copied().unwrap_or(0.0) < 0.35)
                .map(|&(_, p)| p)
                .sum();
            let vital_prob: f64 = dist
                .iter()
                .filter(|&&(idx, _)| existing_values.get(idx).copied().unwrap_or(0.0) >= 0.65)
                .map(|&(_, p)| p)
                .sum();
            if junk_prob >= 0.50 && vital_prob <= 0.34 {
                let net_val = (junk_prob * 0.48 - vital_prob * 0.55).max(0.0);
                if net_val > 0.08
                    && let Some(rec) = build_recommendation_str(
                        format!("Orb of Annulment + {omen_mat}"),
                        ProbabilityEstimate::deterministic(junk_prob),
                        &[("Orb of Annulment", 1), (omen_mat, 1)],
                        net_val,
                        format!("Frees a full {side_name} slot for Exalt / Bone / Essence"),
                        if vital_prob <= 0.01 {
                            format!("✓ Safe: only weak {side_name} mods can be removed")
                        } else {
                            format!(
                                "⚠ {:.0}% risk to hit a keeper {side_name}",
                                vital_prob * 100.0
                            )
                        },
                        wallet,
                        economy,
                        div_rate,
                    )
                {
                    recs.push(rec);
                }
            }
        }
    }
}
