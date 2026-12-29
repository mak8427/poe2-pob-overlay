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

/// Shared read-only context for rarity-specific advisor evaluators.
struct AdvisorEvalCtx<'a> {
    pool: &'a CraftPool,
    item: &'a CraftItemState,
    weights: &'a WeightTable,
    wallet: &'a WalletState,
    economy: Option<&'a EconomySnapshot>,
    rules_cfg: &'a RulesConfig,
    scorer: &'a BuildModScorer,
    base_bucket: &'a str,
    ilvl: u8,
    is_jewel: bool,
    is_non_equip: bool,
    include_veiled: bool,
    item_pools: &'a [ModPoolKind],
    existing_groups: &'a HashSet<&'a str>,
    tier_ranks: &'a HashMap<&'a str, (u8, u8)>,
    prepared_item_refs: &'a [&'a PreparedMod<'a>],
    prepared_bone_refs: &'a [&'a PreparedMod<'a>],
    target_threshold: f64,
    existing_values: &'a [f64],
    div_rate: f64,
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
    let (is_jewel, is_non_equip, item_pools) = resolve_advisor_item_pools(&item.item_type);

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

    let existing_values: Vec<f64> = item
        .explicit_mods
        .iter()
        .map(|m| scorer.existing_mod_value(m, pool))
        .collect();
    let div_rate = economy
        .map(|e| e.divine_ex_rate)
        .filter(|&r| r.is_finite() && r > 1.0)
        .unwrap_or(100.0);

    let ctx = AdvisorEvalCtx {
        pool,
        item,
        weights,
        wallet,
        economy,
        rules_cfg,
        scorer: &scorer,
        base_bucket,
        ilvl,
        is_jewel,
        is_non_equip,
        include_veiled,
        item_pools,
        existing_groups: &existing_groups,
        tier_ranks: &tier_ranks,
        prepared_item_refs: &prepared_item_refs,
        prepared_bone_refs: &prepared_bone_refs,
        target_threshold,
        existing_values: &existing_values,
        div_rate,
    };

    let mut recs: Vec<NextMoveRecommendation> = Vec::with_capacity(24);
    match item.rarity {
        ItemRarity::Magic => evaluate_magic_advisor_moves(&ctx, &mut recs),
        ItemRarity::Rare => evaluate_rare_advisor_moves(&ctx, &mut recs),
        ItemRarity::Normal => evaluate_normal_advisor_moves(&ctx, &mut recs),
        _ => {}
    }

    finalize_advisor_output(recs)
}

fn resolve_advisor_item_pools(item_type: &str) -> (bool, bool, &'static [ModPoolKind]) {
    let is_jewel = item_type.eq_ignore_ascii_case("Jewel");
    let is_flask = item_type.eq_ignore_ascii_case("Flask");
    let is_charm = item_type.eq_ignore_ascii_case("Charm");
    let is_non_equip = is_jewel || is_flask || is_charm;
    let item_pools: &'static [ModPoolKind] = if is_jewel {
        &[ModPoolKind::Jewel]
    } else if is_flask {
        &[ModPoolKind::Flask]
    } else if is_charm {
        &[ModPoolKind::Charm]
    } else {
        &[ModPoolKind::Item]
    };
    (is_jewel, is_non_equip, item_pools)
}

fn evaluate_magic_advisor_moves(ctx: &AdvisorEvalCtx<'_>, recs: &mut Vec<NextMoveRecommendation>) {
    evaluate_magic_augment_moves(ctx, recs);
    evaluate_magic_regal_moves(ctx, recs);
    evaluate_magic_essences(
        ctx.pool,
        ctx.item,
        ctx.existing_groups,
        ctx.tier_ranks,
        ctx.ilvl,
        ctx.scorer,
        ctx.wallet,
        ctx.economy,
        ctx.div_rate,
        ctx.rules_cfg,
        recs,
    );
    evaluate_annul_moves(
        ctx.item,
        ctx.existing_values,
        ctx.wallet,
        ctx.economy,
        ctx.div_rate,
        ctx.rules_cfg,
        recs,
    );
}

fn evaluate_magic_augment_moves(ctx: &AdvisorEvalCtx<'_>, recs: &mut Vec<NextMoveRecommendation>) {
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
        if !validate_action(ctx.item, &CraftAction::Augment(orb), *ctx.rules_cfg).legal {
            continue;
        }
        let open_slots = ctx.item.open_affix_slots();
        let filtered = filter_prepared_refs_for_roll(
            ctx.prepared_item_refs,
            ctx.existing_groups,
            &open_slots,
            orb_level_floor(orb),
            false,
        );
        if let Some(rec) = score_single_roll_mixed_slots_str(
            short_label,
            &[(orb_name, 1)],
            &filtered,
            &open_slots,
            ctx.wallet,
            ctx.economy,
            ctx.div_rate,
            format!(
                "✓ Safe: adds to open Magic {}",
                slot_list_label(&open_slots)
            ),
        ) {
            recs.push(rec);
        }
    }
}

fn evaluate_magic_regal_moves(ctx: &AdvisorEvalCtx<'_>, recs: &mut Vec<NextMoveRecommendation>) {
    let rare_slots = ctx.item.open_rare_affix_slots();
    if rare_slots.is_empty() {
        return;
    }
    let homog_tags = if ctx.rules_cfg.allow_legacy_standard_omens {
        collect_item_homogenising_tags(ctx.item)
    } else {
        HashSet::new()
    };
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
        if !validate_action(ctx.item, &action, *ctx.rules_cfg).legal {
            continue;
        }
        let filtered = filter_prepared_refs_for_roll(
            ctx.prepared_item_refs,
            ctx.existing_groups,
            &rare_slots,
            orb_level_floor(orb),
            false,
        );
        if let Some(rec) = score_single_roll_mixed_slots_str(
            short_label,
            &[(orb_name, 1)],
            &filtered,
            &rare_slots,
            ctx.wallet,
            ctx.economy,
            ctx.div_rate,
            format!(
                "✓ Safe: upgrades Magic to Rare (+1 {})",
                slot_list_label(&rare_slots)
            ),
        ) {
            recs.push(rec);
        }

        // Legacy Standard-only `Omen of Homogenising Coronation` when explicitly enabled.
        if ctx.rules_cfg.allow_legacy_standard_omens && !homog_tags.is_empty() {
            let homog_action = CraftAction::Regal {
                orb,
                omens: RegalOmens {
                    legacy_homogenising_coronation: true,
                },
            };
            if validate_action(ctx.item, &homog_action, *ctx.rules_cfg).legal {
                let homog_filtered = filter_prepared_homogenising(ctx.pool, &filtered, &homog_tags);
                if homog_filtered.len() < filtered.len()
                    && let Some(rec) = score_single_roll_mixed_slots_str(
                        &format!("{short_label} + Omen of Homogenising Coronation"),
                        &[(orb_name, 1), ("Omen of Homogenising Coronation", 1)],
                        &homog_filtered,
                        &rare_slots,
                        ctx.wallet,
                        ctx.economy,
                        ctx.div_rate,
                        "Legacy Standard: matches existing mod tags on Regal".to_string(),
                    )
                {
                    recs.push(rec);
                }
            }
        }
    }
}

fn evaluate_rare_advisor_moves(ctx: &AdvisorEvalCtx<'_>, recs: &mut Vec<NextMoveRecommendation>) {
    evaluate_rare_exalts(
        ctx.pool,
        ctx.item,
        ctx.prepared_item_refs,
        ctx.existing_groups,
        ctx.wallet,
        ctx.economy,
        ctx.div_rate,
        ctx.rules_cfg,
        recs,
    );

    let mut post_removal_item_cache: [Option<Vec<PreparedMod<'_>>>; 8] = Default::default();
    evaluate_whittling_chaos(
        ctx.pool,
        ctx.item,
        ctx.prepared_item_refs,
        &mut post_removal_item_cache,
        ctx.existing_values,
        ctx.ilvl,
        ctx.is_non_equip,
        ctx.item_pools,
        ctx.scorer,
        ctx.target_threshold,
        ctx.weights,
        ctx.base_bucket,
        ctx.wallet,
        ctx.economy,
        ctx.div_rate,
        ctx.rules_cfg,
        recs,
    );
    evaluate_plain_and_erasure_chaos(
        ctx.pool,
        ctx.item,
        ctx.prepared_item_refs,
        &mut post_removal_item_cache,
        ctx.existing_values,
        ctx.ilvl,
        ctx.is_non_equip,
        ctx.item_pools,
        ctx.scorer,
        ctx.target_threshold,
        ctx.weights,
        ctx.base_bucket,
        ctx.wallet,
        ctx.economy,
        ctx.div_rate,
        ctx.rules_cfg,
        recs,
    );

    evaluate_rare_perfect_essences(
        ctx.pool,
        ctx.item,
        ctx.existing_groups,
        ctx.tier_ranks,
        ctx.ilvl,
        ctx.existing_values,
        ctx.scorer,
        ctx.wallet,
        ctx.economy,
        ctx.div_rate,
        ctx.rules_cfg,
        recs,
    );

    evaluate_annul_moves(
        ctx.item,
        ctx.existing_values,
        ctx.wallet,
        ctx.economy,
        ctx.div_rate,
        ctx.rules_cfg,
        recs,
    );

    if ctx.include_veiled {
        if ctx.item.has_unrevealed_desecrated() {
            evaluate_desecrate_unveil(
                ctx.item,
                ctx.prepared_bone_refs,
                ctx.existing_groups,
                ctx.wallet,
                ctx.economy,
                ctx.div_rate,
                ctx.rules_cfg,
                recs,
            );
        } else {
            evaluate_abyssal_bones(
                ctx.pool,
                ctx.item,
                ctx.prepared_bone_refs,
                ctx.existing_groups,
                ctx.existing_values,
                ctx.ilvl,
                ctx.is_jewel,
                ctx.scorer,
                ctx.target_threshold,
                ctx.weights,
                ctx.base_bucket,
                ctx.wallet,
                ctx.economy,
                ctx.div_rate,
                ctx.rules_cfg,
                recs,
            );
        }
    }

    evaluate_fracture_move(
        ctx.item,
        ctx.existing_values,
        ctx.wallet,
        ctx.economy,
        ctx.div_rate,
        ctx.rules_cfg,
        recs,
    );
}

fn evaluate_normal_advisor_moves(ctx: &AdvisorEvalCtx<'_>, recs: &mut Vec<NextMoveRecommendation>) {
    if validate_action(ctx.item, &CraftAction::Alchemy, *ctx.rules_cfg).legal {
        evaluate_alchemy_move(
            ctx.item,
            ctx.prepared_item_refs,
            ctx.existing_groups,
            ctx.wallet,
            ctx.economy,
            ctx.div_rate,
            recs,
        );
    }

    let mut extra_cap_lines: Vec<String> = Vec::with_capacity(
        ctx.item.runes.len() + ctx.item.enchant_lines.len() + ctx.item.explicit_mods.len(),
    );
    extra_cap_lines.extend(ctx.item.runes.iter().cloned());
    extra_cap_lines.extend(ctx.item.enchant_lines.iter().cloned());
    extra_cap_lines.extend(ctx.item.explicit_mods.iter().map(|m| m.line.clone()));
    let (magic_p, magic_s) = ctx.pool.max_affix_caps_detailed(
        &ctx.item.base_name,
        &ctx.item.item_type,
        "Magic",
        &ctx.item.implicit_lines,
        &extra_cap_lines,
        ctx.item.corrupted,
    );
    let mut magic_slots = Vec::with_capacity(2);
    if magic_p > 0 {
        magic_slots.push(AffixSlot::Prefix);
    }
    if magic_s > 0 {
        magic_slots.push(AffixSlot::Suffix);
    }
    if magic_slots.is_empty() {
        return;
    }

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
        if !validate_action(ctx.item, &CraftAction::Transmute(orb), *ctx.rules_cfg).legal {
            continue;
        }
        let filtered = filter_prepared_refs_for_roll(
            ctx.prepared_item_refs,
            ctx.existing_groups,
            &magic_slots,
            orb_level_floor(orb),
            false,
        );
        if let Some(rec) = score_single_roll_mixed_slots_str(
            label,
            &[(orb_name, 1)],
            &filtered,
            &magic_slots,
            ctx.wallet,
            ctx.economy,
            ctx.div_rate,
            note.to_string(),
        ) {
            recs.push(rec);
        }
    }
}

fn finalize_advisor_output(mut recs: Vec<NextMoveRecommendation>) -> AdvisorOutput {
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
