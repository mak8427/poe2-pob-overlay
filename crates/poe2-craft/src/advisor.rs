//! `< 5 ms` build-aware PoE 2 1.0 next-step analytical EV crafting advisor.
//!
//! Evaluates all legal single-step crafting actions (`validate_action` from `rules.rs`)
//! against the player's live PoB `StatSensitivity` profile, optional guide targets,
//! clean-room 3-tier `WeightTable`, live Alva `EconomySnapshot` rates, and 2-tier
//! `WalletState` (`TradeLiquid` / `SsfOwnedOnly`, `OpportunityCost` / `OwnedFree`).

mod moves_bone;
mod moves_chaos_annul;
mod moves_essence;
mod moves_exalt;
mod prepared;
mod pricing;
mod probability;
mod scorer;
#[cfg(test)]
mod tests;

pub(crate) use moves_exalt::catalyst_matching_tags;
pub(crate) use prepared::unveil_3_hit_prob_scratch;
pub use pricing::price_material_ex;
pub(crate) use pricing::{format_cost_label, price_canon_material_ex};
pub use probability::{
    eval_bone_unveil_prob_with_range, eval_chaos_hit_prob_with_range, filter_eligible_for_roll,
    greater_exaltation_hit_prob_at_alpha, greater_exaltation_hit_prob_at_alpha_with_pool,
    greater_exaltation_hit_prob_with_range, greater_exaltation_hit_prob_with_range_with_pool,
    unveil_3_hit_prob,
};
pub use scorer::BuildModScorer;
pub(crate) use scorer::universal_mod_score;

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

use moves_bone::{evaluate_abyssal_bones, evaluate_desecrate_unveil};
use moves_chaos_annul::{
    evaluate_annul_moves, evaluate_plain_and_erasure_chaos, evaluate_whittling_chaos,
};
use moves_essence::{evaluate_magic_essences, evaluate_rare_perfect_essences};
use moves_exalt::{
    evaluate_alchemy_move, evaluate_fracture_move, evaluate_rare_exalts, slot_list_label,
};
use prepared::{
    PreparedMod, filter_prepared_homogenising, filter_prepared_refs_for_roll,
    prepare_mods_with_threshold,
};
use pricing::score_single_roll_mixed_slots_str;

use crate::data::{AffixSlot, CraftPool, EligibleMod, ModPoolKind};
use crate::item_state::{CraftItemState, ItemRarity};
use crate::rules::{
    CraftAction, CurrencyOrb, RegalOmens, RulesConfig, collect_item_homogenising_tags,
    orb_level_floor, validate_action,
};
use crate::wallet::WalletState;
use crate::weights::{WeightProvenance, WeightTable, normalize_base_bucket};
use poe2_core::types::StatSensitivity;
use poe2_price::economy::EconomySnapshot;

/// Single ranked next-step crafting recommendation surfaced on the Craft HUD.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NextMoveRecommendation {
    pub action_label: String,
    pub hit_prob_mid: f64,
    pub hit_prob_low: f64,
    pub hit_prob_high: f64,
    pub hit_label: String,
    pub provenance: WeightProvenance,
    pub cost_ex: f64,
    pub cost_label: String,
    pub owned_all: bool,
    pub missing_mats: Vec<String>,
    pub gain_note: String,
    pub risk_note: String,
    pub ev_score: f64,
}

/// Complete next-step advisor output carrying Top-5 moves and overall weight provenance.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AdvisorOutput {
    pub next_moves: Vec<NextMoveRecommendation>,
    pub weight_provenance: WeightProvenance,
}

/// Evaluates all legal single-step crafting actions and returns the Top 5 moves
/// sorted by net build value per Exalt, plus the overall weight provenance tier.
#[allow(clippy::too_many_arguments)]
pub fn recommend_next_moves(
    pool: &CraftPool,
    item: &CraftItemState,
    weights: &WeightTable,
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    sensitivities: &[StatSensitivity],
    guide_targets: &[String],
    rules_cfg: &RulesConfig,
) -> AdvisorOutput {
    recommend_next_moves_with_precomputed(
        pool,
        item,
        weights,
        wallet,
        economy,
        sensitivities,
        guide_targets,
        rules_cfg,
        None,
    )
}

/// Internal entry point reusing a precomputed `[Item/Jewel, Veiled]` eligible slice at `item.ilvl`
/// from `CraftService::analyze_item_with_context` (eliminates duplicate `eligible_mods_for_item`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn recommend_next_moves_with_precomputed(
    pool: &CraftPool,
    item: &CraftItemState,
    weights: &WeightTable,
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    sensitivities: &[StatSensitivity],
    guide_targets: &[String],
    rules_cfg: &RulesConfig,
    precomputed_eligible: Option<&[EligibleMod<'_>]>,
) -> AdvisorOutput {
    if !item.is_craftable() {
        return AdvisorOutput {
            next_moves: Vec::new(),
            weight_provenance: WeightProvenance::Deterministic,
        };
    }

    let scorer = BuildModScorer::new(&item.item_type, sensitivities, guide_targets);
    let base_bucket = normalize_base_bucket(&item.item_type);
    let ilvl = if item.ilvl > 0 { item.ilvl } else { 82 };
    let is_jewel = item.item_type.eq_ignore_ascii_case("Jewel");
    let is_flask = item.item_type.eq_ignore_ascii_case("Flask");
    let is_charm = item.item_type.eq_ignore_ascii_case("Charm");
    let is_non_equip = is_jewel || is_flask || is_charm;
    let item_pools: &[ModPoolKind] = if is_jewel {
        &[ModPoolKind::Jewel]
    } else if is_flask {
        &[ModPoolKind::Flask]
    } else if is_charm {
        &[ModPoolKind::Charm]
    } else {
        &[ModPoolKind::Item]
    };

    // Precompute eligible base pools ONCE for `< 5 ms` speed!
    let include_veiled = item.rarity == ItemRarity::Rare
        && !is_non_equip
        && (!item.has_desecrated() || item.has_unrevealed_desecrated());
    let owned_eligible;
    let all_eligible: &[EligibleMod<'_>] = if let Some(pre) = precomputed_eligible {
        pre
    } else {
        let tag_refs = item.effective_tag_refs();
        let query_pools: &[ModPoolKind] = if include_veiled {
            &[ModPoolKind::Item, ModPoolKind::Veiled]
        } else {
            item_pools
        };
        owned_eligible =
            pool.eligible_mods_for_item(&tag_refs, ilvl, query_pools, None, !is_non_equip);
        &owned_eligible
    };
    let existing_groups: HashSet<&str> = item
        .explicit_mods
        .iter()
        .filter(|m| !m.group.is_empty())
        .map(|m| m.group.as_str())
        .collect();
    let tier_ranks: HashMap<&str, (u8, u8)> = all_eligible
        .iter()
        .filter(|em| em.mod_entry.pool != ModPoolKind::Veiled)
        .map(|em| {
            (
                em.mod_entry.id.as_str(),
                (em.tier_rank, em.total_tiers_for_base),
            )
        })
        .collect();

    // Single-pass scoring + threshold derivation + weighting (ZERO duplicate score_mod calls!).
    let (prepared_all, target_threshold) = prepare_mods_with_threshold(
        all_eligible,
        &existing_groups,
        &scorer,
        weights,
        base_bucket,
        include_veiled,
    );
    let prepared_item_refs: Vec<&PreparedMod<'_>> = prepared_all
        .iter()
        .filter(|pm| pm.em.mod_entry.pool != ModPoolKind::Veiled)
        .collect();
    let prepared_bone_refs: Vec<&PreparedMod<'_>> = if include_veiled {
        prepared_all.iter().collect()
    } else {
        Vec::new()
    };

    // Precompute existing explicit mod values once for removal-risk & fracture analysis.
    let existing_values: Vec<f64> = item
        .explicit_mods
        .iter()
        .map(|m| scorer.existing_mod_value(m, pool))
        .collect();

    let div_rate = economy
        .map(|e| e.divine_ex_rate)
        .filter(|&r| r.is_finite() && r > 1.0)
        .unwrap_or(100.0);

    let mut recs: Vec<NextMoveRecommendation> = Vec::with_capacity(24);

    match item.rarity {
        ItemRarity::Magic => {
            // 1. Augment / Greater Augment / Perfect Augment (if an open Magic slot exists)
            for (orb, orb_name, short_label) in [
                (CurrencyOrb::Augmentation, "Orb of Augmentation", "Augment"),
                (
                    CurrencyOrb::GreaterAugmentation,
                    "Greater Orb of Augmentation",
                    "Greater Augment",
                ),
                (
                    CurrencyOrb::PerfectAugmentation,
                    "Perfect Orb of Augmentation",
                    "Perfect Augment",
                ),
            ] {
                let action = CraftAction::Augment(orb);
                if !validate_action(item, &action, *rules_cfg).legal {
                    continue;
                }
                let open_slots = item.open_affix_slots();
                let filtered = filter_prepared_refs_for_roll(
                    &prepared_item_refs,
                    &existing_groups,
                    &open_slots,
                    orb_level_floor(orb),
                    false,
                );
                if let Some(rec) = score_single_roll_mixed_slots_str(
                    short_label,
                    &[(orb_name, 1)],
                    &filtered,
                    &open_slots,
                    wallet,
                    economy,
                    div_rate,
                    format!(
                        "✓ Safe: adds to open Magic {}",
                        slot_list_label(&open_slots)
                    ),
                ) {
                    recs.push(rec);
                }
            }

            // 2. Regal / Greater Regal / Perfect Regal (respecting true Rare caps & optional legacy Homogenising Coronation)
            let rare_slots = item.open_rare_affix_slots();
            let homog_tags = if rules_cfg.allow_legacy_standard_omens {
                collect_item_homogenising_tags(item)
            } else {
                HashSet::new()
            };
            if !rare_slots.is_empty() {
                for (orb, orb_name, short_label) in [
                    (CurrencyOrb::Regal, "Regal Orb", "Regal Orb"),
                    (
                        CurrencyOrb::GreaterRegal,
                        "Greater Regal Orb",
                        "Greater Regal",
                    ),
                    (
                        CurrencyOrb::PerfectRegal,
                        "Perfect Regal Orb",
                        "Perfect Regal",
                    ),
                ] {
                    let action = CraftAction::Regal {
                        orb,
                        omens: RegalOmens::default(),
                    };
                    if !validate_action(item, &action, *rules_cfg).legal {
                        continue;
                    }
                    let filtered = filter_prepared_refs_for_roll(
                        &prepared_item_refs,
                        &existing_groups,
                        &rare_slots,
                        orb_level_floor(orb),
                        false,
                    );
                    if let Some(rec) = score_single_roll_mixed_slots_str(
                        short_label,
                        &[(orb_name, 1)],
                        &filtered,
                        &rare_slots,
                        wallet,
                        economy,
                        div_rate,
                        format!(
                            "✓ Safe: upgrades Magic to Rare (+1 {})",
                            slot_list_label(&rare_slots)
                        ),
                    ) {
                        recs.push(rec);
                    }

                    // Legacy Standard-only `Omen of Homogenising Coronation` when explicitly enabled.
                    if rules_cfg.allow_legacy_standard_omens && !homog_tags.is_empty() {
                        let homog_action = CraftAction::Regal {
                            orb,
                            omens: RegalOmens {
                                legacy_homogenising_coronation: true,
                            },
                        };
                        if validate_action(item, &homog_action, *rules_cfg).legal {
                            let homog_filtered =
                                filter_prepared_homogenising(pool, &filtered, &homog_tags);
                            if homog_filtered.len() < filtered.len()
                                && let Some(rec) = score_single_roll_mixed_slots_str(
                                    &format!("{short_label} + Omen of Homogenising Coronation"),
                                    &[(orb_name, 1), ("Omen of Homogenising Coronation", 1)],
                                    &homog_filtered,
                                    &rare_slots,
                                    wallet,
                                    economy,
                                    div_rate,
                                    "Legacy Standard: matches existing mod tags on Regal"
                                        .to_string(),
                                )
                            {
                                recs.push(rec);
                            }
                        }
                    }
                }
            }

            // 3. Top applicable Lesser / Normal / Greater Essences
            evaluate_magic_essences(
                pool,
                item,
                &existing_groups,
                &tier_ranks,
                ilvl,
                &scorer,
                wallet,
                economy,
                div_rate,
                rules_cfg,
                &mut recs,
            );

            // 4. Magic 2-mod Annul (isolate a single high-tier keeper from a dead 2nd mod)
            evaluate_annul_moves(
                item,
                &existing_values,
                wallet,
                economy,
                div_rate,
                rules_cfg,
                &mut recs,
            );
        }

        ItemRarity::Rare => {
            // 1. Exalted / Greater Exalted / Perfect Exalted × {None, Sinistral, Dextral} × {None, Greater Exaltation, Catalysing}
            evaluate_rare_exalts(
                pool,
                item,
                &prepared_item_refs,
                &existing_groups,
                wallet,
                economy,
                div_rate,
                rules_cfg,
                &mut recs,
            );

            // 2. Chaos / Greater / Perfect Chaos + Omen of Whittling (× {None, Sinistral/Dextral Erasure})
            //    + Plain/Greater/Perfect Chaos & standalone Erasure on Fractured / full-junk Rares
            let mut post_removal_item_cache: [Option<Vec<PreparedMod<'_>>>; 8] = Default::default();
            evaluate_whittling_chaos(
                pool,
                item,
                &prepared_item_refs,
                &mut post_removal_item_cache,
                &existing_values,
                ilvl,
                is_non_equip,
                item_pools,
                &scorer,
                target_threshold,
                weights,
                base_bucket,
                wallet,
                economy,
                div_rate,
                rules_cfg,
                &mut recs,
            );
            evaluate_plain_and_erasure_chaos(
                pool,
                item,
                &prepared_item_refs,
                &mut post_removal_item_cache,
                &existing_values,
                ilvl,
                is_non_equip,
                item_pools,
                &scorer,
                target_threshold,
                weights,
                base_bucket,
                wallet,
                economy,
                div_rate,
                rules_cfg,
                &mut recs,
            );

            // 3. Top applicable Perfect & Corrupted Essences × {None, Sinistral/Dextral Crystallisation}
            evaluate_rare_perfect_essences(
                pool,
                item,
                &existing_groups,
                &tier_ranks,
                ilvl,
                &existing_values,
                &scorer,
                wallet,
                economy,
                div_rate,
                rules_cfg,
                &mut recs,
            );

            // 4. Annulment (Omen of Light to clear bricked Desecrated mod + Sinistral/Dextral/Plain Annul)
            evaluate_annul_moves(
                item,
                &existing_values,
                wallet,
                economy,
                div_rate,
                rules_cfg,
                &mut recs,
            );

            // 5. Gnawed / Preserved / Ancient Abyssal Bone × {None, Sinistral/Dextral Necromancy} × {None, AbyssalLordOmen} × {None, Abyssal Echoes}
            //    OR Well of Souls Unveil (+ optional Omen of Abyssal Echoes) when an unrevealed Desecrated mod is present!
            if include_veiled {
                if item.has_unrevealed_desecrated() {
                    evaluate_desecrate_unveil(
                        item,
                        &prepared_bone_refs,
                        &existing_groups,
                        wallet,
                        economy,
                        div_rate,
                        rules_cfg,
                        &mut recs,
                    );
                } else {
                    evaluate_abyssal_bones(
                        pool,
                        item,
                        &prepared_bone_refs,
                        &existing_groups,
                        &existing_values,
                        ilvl,
                        is_jewel,
                        &scorer,
                        target_threshold,
                        weights,
                        base_bucket,
                        wallet,
                        economy,
                        div_rate,
                        rules_cfg,
                        &mut recs,
                    );
                }
            }

            // 6. Fracturing Orb (highlighting 33.3% unrevealed-desecrated bonus & 3-mod stage setup!)
            evaluate_fracture_move(
                item,
                &existing_values,
                wallet,
                economy,
                div_rate,
                rules_cfg,
                &mut recs,
            );
        }

        ItemRarity::Normal => {
            // Concise baseline starter recommendations for Normal bases:
            // Evaluate Orb of Alchemy across all legal `alchemy_affix_splits(max_p, max_s)`
            // with sequential without-replacement group draws (not a 1-mod roll!).
            if validate_action(item, &CraftAction::Alchemy, *rules_cfg).legal {
                evaluate_alchemy_move(
                    item,
                    &prepared_item_refs,
                    &existing_groups,
                    wallet,
                    economy,
                    div_rate,
                    &mut recs,
                );
            }
            // Normal Transmute upgrades to Magic — compute true Magic affix caps (skipping
            // `(0, 0)` Absent Amulets and restricting asymmetric Dusk/Gloam bases to legal sides).
            let mut extra_cap_lines: Vec<String> = Vec::with_capacity(
                item.runes.len() + item.enchant_lines.len() + item.explicit_mods.len(),
            );
            extra_cap_lines.extend(item.runes.iter().cloned());
            extra_cap_lines.extend(item.enchant_lines.iter().cloned());
            extra_cap_lines.extend(item.explicit_mods.iter().map(|m| m.line.clone()));
            let (magic_p, magic_s) = pool.max_affix_caps_detailed(
                &item.base_name,
                &item.item_type,
                "Magic",
                &item.implicit_lines,
                &extra_cap_lines,
                item.corrupted,
            );
            let mut magic_slots = Vec::with_capacity(2);
            if magic_p > 0 {
                magic_slots.push(AffixSlot::Prefix);
            }
            if magic_s > 0 {
                magic_slots.push(AffixSlot::Suffix);
            }
            if !magic_slots.is_empty() {
                for (orb, orb_name, label, note) in [
                    (
                        CurrencyOrb::Transmutation,
                        "Orb of Transmutation",
                        "Transmute",
                        "✓ Safe: upgrades Normal base to Magic (+1 affix)",
                    ),
                    (
                        CurrencyOrb::GreaterTransmutation,
                        "Greater Orb of Transmutation",
                        "Greater Transmute",
                        "✓ Safe: starts Magic canvas with iLv 44 tier floor",
                    ),
                    (
                        CurrencyOrb::PerfectTransmutation,
                        "Perfect Orb of Transmutation",
                        "Perfect Transmute",
                        "✓ Safe: starts Magic canvas with iLv 70 tier floor",
                    ),
                ] {
                    let action = CraftAction::Transmute(orb);
                    if !validate_action(item, &action, *rules_cfg).legal {
                        continue;
                    }
                    let filtered = filter_prepared_refs_for_roll(
                        &prepared_item_refs,
                        &existing_groups,
                        &magic_slots,
                        orb_level_floor(orb),
                        false,
                    );
                    if let Some(rec) = score_single_roll_mixed_slots_str(
                        label,
                        &[(orb_name, 1)],
                        &filtered,
                        &magic_slots,
                        wallet,
                        economy,
                        div_rate,
                        note.to_string(),
                    ) {
                        recs.push(rec);
                    }
                }
            }
        }

        _ => {}
    }

    // Sort descending by net build value / Exalt, tie-breaking on hit prob then lower cost.
    recs.sort_by(|a, b| {
        b.ev_score
            .total_cmp(&a.ev_score)
            .then_with(|| b.hit_prob_mid.total_cmp(&a.hit_prob_mid))
            .then_with(|| a.cost_ex.total_cmp(&b.cost_ex))
            .then_with(|| a.action_label.cmp(&b.action_label))
    });
    recs.truncate(5);

    let overall_prov = if recs.is_empty() {
        WeightProvenance::Deterministic
    } else {
        recs.iter().fold(WeightProvenance::Deterministic, |acc, r| {
            acc.combine(r.provenance)
        })
    };

    AdvisorOutput {
        next_moves: recs,
        weight_provenance: overall_prov,
    }
}
