//! Market-profit crafting advisor (`For Profit` mode) powered by the zero-copy offline
//! Wave-7 `v3` (`POE2M3`) pricing model (`crate::price::model_v3`).
//!
//! Unlike `advisor.rs` (which ranks orbs by *build stat gain per Exalt* for the player's
//! own Path of Building 2 character), this module answers a different question:
//!
//! > **"If I click this orb to sell the result, does expected market resale value rise
//! > by more than the currency I spend?"**
//!
//! ```text
//! expected_net_profit_ex = E[v3_price(post_craft_item)] - v3_price(current_item) - orb_cost_ex
//! ```
//!
//! Speed & statistical design:
//! - Parses `V3RawExtract` from clipboard text ONCE, then mutates lightweight clones in memory.
//! - Uses **exact `v3` simulation** for deterministic Essence outcomes (top market-demand essences
//!   across ALL archetypes, not just the player's own build).
//! - Uses **4-stratum market-quality quadrature** per affix side (Jackpot / Strong / Mid / Filler)
//!   with exact PoE 2 `level_floor` + Max-Tier Retention pool weights for random rolls (Augment,
//!   Regal, Exalt, Greater/Perfect tiers, Whittling Chaos, Abyssal Bone 3-choice unveil).
//! - Total runtime is ~`8–14 ms` in release mode on the async background craft thread (0 network
//!   calls, 0 UI freeze).
//! - Applies a noise-aware threshold (`max(15% of item price, 0.40 Ex, 25% of orb cost)`) so tiny
//!   model-noise fluctuations are honestly labeled `Marginal` rather than fake profit, and keeps
//!   negative-EV moves visible so the player sees *why* crafting a low-iLv base loses Exalts.

use crate::craft::advisor::{format_cost_label, price_canon_material_ex, universal_mod_score};
use crate::craft::data::{
    AffixSlot, CraftMod, CraftPool, EligibleMod, EssenceResolver, ModPoolKind,
    ResolvedEssenceOutcome,
};
use crate::craft::item_state::{CraftItemState, ItemRarity, ResolvedCraftMod};
use crate::craft::rules::{
    AbyssalBoneTier, ChaosOmens, CraftAction, CurrencyOrb, DesecrateApplyOmens, EssenceOmens,
    ExaltOmens, RegalOmens, RulesConfig, SideOmen, orb_level_floor, validate_action,
};
use crate::craft::sim::interpolate_stat_line;
use crate::craft::wallet::{WalletState, WalletValuationMode, canonicalize_currency_name};
use crate::craft::weights::{ALPHA_MID, WeightProvenance, WeightTable, normalize_base_bucket};
use crate::item_text::{clean_mod_multiline, first_signed_num, parse_range_avg};
use crate::price::economy::EconomySnapshot;
use crate::price::estimator::map_item_class_to_category;
use crate::price::model_v3::{V3Prediction, V3RawExtract, evaluate_v3_raw, extract_v3_from_clipboard};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// Overall verdict on whether crafting an item to sell is expected to make or lose Exalts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ProfitCraftVerdict {
    /// Expected resale value gain meaningfully exceeds orb cost + model uncertainty margin.
    Profitable,
    /// Slightly positive expected profit, but inside pricing-model uncertainty (~15–25% band).
    Marginal,
    /// Every legal single-step craft loses Exalts on average (do not craft to flip).
    NegativeEv,
    /// Item cannot be priced by the offline `v3` model (Unique, Waystone, Relic, or locked).
    #[default]
    Unavailable,
}

/// Single ranked next-step move evaluated strictly by expected resale profit in Exalts.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProfitMoveRecommendation {
    pub action_label: String,
    /// Expected resale value of the item AFTER this craft (`v3` model, live Exalts).
    pub expected_post_price_ex: f64,
    /// Expected resale value change (`expected_post_price_ex - current_price_ex`).
    pub expected_value_gain_ex: f64,
    /// Currency cost of performing this move (live Exalts, honoring wallet valuation mode).
    pub cost_ex: f64,
    pub cost_label: String,
    /// Expected net profit (`expected_value_gain_ex - cost_ex`).
    pub net_profit_ex: f64,
    /// Probability `[0.0..=1.0]` that a single click ends in net profit (`post - now - cost > 0`).
    pub profit_prob: f64,
    /// High-roll upside resale value (`~90th percentile` outcome, Exalts).
    pub upside_price_ex: f64,
    pub verdict: ProfitCraftVerdict,
    pub owned_all: bool,
    pub missing_mats: Vec<String>,
    /// Plain-English explanation of the expected value math and what mod(s) drive it.
    pub summary: String,
    pub risk_note: String,
    pub provenance: WeightProvenance,
}

/// Complete market-profit analysis surfaced in the Craft tab's `For Profit` mode.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProfitCraftReport {
    /// Offline `v3` baseline resale value of the item right now (live Exalts).
    pub current_price_ex: f64,
    pub current_q25_ex: f64,
    pub current_q75_ex: f64,
    pub verdict: ProfitCraftVerdict,
    pub verdict_summary: String,
    /// Top 5 legal moves sorted descending by `net_profit_ex` (including negative-EV moves so
    /// the player can see *why* crafting loses Exalts when no profitable move exists).
    pub moves: Vec<ProfitMoveRecommendation>,
}

/// Honest build-side worthiness verdict for `For My Build` mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum BuildCraftWorth {
    /// Endgame/strong base or already close to an upgrade — worth crafting for your build.
    WorthCrafting,
    /// Low iLvl or clear downgrade without strong keepers — skip or use spare leveling orbs only.
    CautionLowBase,
    /// Item is uncraftable or has no positive-value moves.
    #[default]
    Skip,
}

/// Summary banner explaining whether an item is actually worth spending orbs on for your build.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BuildCraftAssessment {
    pub worth: BuildCraftWorth,
    pub headline: String,
    pub detail: String,
}

/// Computes `v3`-backed market-profit crafting recommendations for all legal single-step moves.
#[allow(clippy::too_many_arguments)]
pub(crate) fn recommend_profit_moves(
    raw_text: &str,
    pool: &CraftPool,
    item: &CraftItemState,
    weights: &WeightTable,
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    rules_cfg: &RulesConfig,
    precomputed_eligible: &[EligibleMod<'_>],
) -> ProfitCraftReport {
    if !item.is_craftable() {
        return ProfitCraftReport {
            verdict: ProfitCraftVerdict::Unavailable,
            verdict_summary: item
                .lock_reason()
                .unwrap_or("Item cannot be crafted.")
                .to_string(),
            ..Default::default()
        };
    }

    let rarity_str = match item.rarity {
        ItemRarity::Normal => "Normal",
        ItemRarity::Magic => "Magic",
        ItemRarity::Rare => "Rare",
        _ => {
            return ProfitCraftReport {
                verdict: ProfitCraftVerdict::Unavailable,
                verdict_summary: "Market-profit crafting applies to Normal, Magic, and Rare gear."
                    .to_string(),
                ..Default::default()
            };
        }
    };

    let mut category = map_item_class_to_category(&item.item_class);
    if category.is_empty() {
        category = map_item_class_to_category(&item.item_type);
    }
    if category.is_empty() {
        return ProfitCraftReport {
            verdict: ProfitCraftVerdict::Unavailable,
            verdict_summary:
                "Offline v3 market pricing is not available for this item class.".to_string(),
            ..Default::default()
        };
    }

    let Some(base_ext) = extract_v3_from_clipboard(
        raw_text,
        category,
        rarity_str,
        &item.item_name,
        &item.base_name,
    ) else {
        return ProfitCraftReport {
            verdict: ProfitCraftVerdict::Unavailable,
            verdict_summary:
                "Offline v3 market pricing is only available for non-Unique equipment & jewels."
                    .to_string(),
            ..Default::default()
        };
    };

    let live_div = economy
        .map(|e| e.divine_ex_rate)
        .filter(|&r| r.is_finite() && r > 1.0)
        .unwrap_or(100.0);

    let Some(base_pred) = evaluate_v3_raw(&base_ext) else {
        return ProfitCraftReport {
            verdict: ProfitCraftVerdict::Unavailable,
            verdict_summary: "Offline v3 pricing model could not price this base.".to_string(),
            ..Default::default()
        };
    };
    let (current_price_ex, current_q25_ex, current_q75_ex) = v3_pred_to_ex(base_pred, live_div);
    if !current_price_ex.is_finite() || current_price_ex <= 0.0 {
        return ProfitCraftReport {
            verdict: ProfitCraftVerdict::Unavailable,
            verdict_summary: "Baseline market price unavailable.".to_string(),
            ..Default::default()
        };
    }

    let price_cap = (current_price_ex * 25.0 + 500.0).min(25_000.0);
    let base_bucket = normalize_base_bucket(&item.item_type);
    let existing_groups: HashSet<&str> = item
        .explicit_mods
        .iter()
        .filter(|m| !m.group.is_empty())
        .map(|m| m.group.as_str())
        .collect();

    let item_pool_mods: Vec<MarketMod<'_>> = precomputed_eligible
        .iter()
        .filter(|em| {
            em.mod_entry.pool != ModPoolKind::Veiled
                && (em.mod_entry.group.is_empty()
                    || !existing_groups.contains(em.mod_entry.group.as_str()))
        })
        .map(|em| build_market_mod(em, weights, &item.item_type, base_bucket))
        .collect();

    // Group-max level lookup for PoE 2's Max-Tier Retention rule.
    let group_max_lvl = compute_group_max_levels(&item_pool_mods);

    let mut moves: Vec<ProfitMoveRecommendation> = Vec::with_capacity(20);

    match item.rarity {
        ItemRarity::Magic => {
            // 1. Augment / Greater / Perfect Augment (stays Magic)
            let open_magic = open_magic_slots(item);
            if !open_magic.is_empty() {
                let magic_strata = build_side_strata(
                    &base_ext,
                    None,
                    None,
                    &item_pool_mods,
                    live_div,
                    price_cap,
                );
                for (orb, orb_name, label) in [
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
                    if !validate_action(item, &CraftAction::Augment(orb), *rules_cfg).legal {
                        continue;
                    }
                    if let Some(rec) = evaluate_stratified_single_roll(
                        label,
                        &[(orb_name, 1)],
                        &item_pool_mods,
                        &group_max_lvl,
                        &magic_strata,
                        &open_magic,
                        orb_level_floor(orb),
                        current_price_ex,
                        wallet,
                        economy,
                        live_div,
                        "Safe — adds 1 Magic mod",
                    ) {
                        moves.push(rec);
                    }
                }
            }

            // 2. Regal / Greater / Perfect Regal (upgrades Magic -> Rare)
            let open_rare = open_rare_slots(item);
            if !open_rare.is_empty() {
                let rare_strata = build_side_strata(
                    &base_ext,
                    Some("Rare"),
                    None,
                    &item_pool_mods,
                    live_div,
                    price_cap,
                );
                for (orb, orb_name, label) in [
                    (CurrencyOrb::Regal, "Regal Orb", "Regal Orb"),
                    (CurrencyOrb::GreaterRegal, "Greater Regal Orb", "Greater Regal"),
                    (CurrencyOrb::PerfectRegal, "Perfect Regal Orb", "Perfect Regal"),
                ] {
                    let action = CraftAction::Regal {
                        orb,
                        omens: RegalOmens::default(),
                    };
                    if !validate_action(item, &action, *rules_cfg).legal {
                        continue;
                    }
                    if let Some(rec) = evaluate_stratified_single_roll(
                        label,
                        &[(orb_name, 1)],
                        &item_pool_mods,
                        &group_max_lvl,
                        &rare_strata,
                        &open_rare,
                        orb_level_floor(orb),
                        current_price_ex,
                        wallet,
                        economy,
                        live_div,
                        "Safe — upgrades Magic to Rare (+1 random mod)",
                    ) {
                        moves.push(rec);
                    }
                }
            }

            // 3. Top market-demand Magic Essences (exact v3 evaluation!)
            evaluate_magic_essences_profit(
                &base_ext,
                pool,
                item,
                &existing_groups,
                base_bucket,
                current_price_ex,
                price_cap,
                wallet,
                economy,
                live_div,
                rules_cfg,
                &mut moves,
            );
        }

        ItemRarity::Rare => {
            let open_rare = open_rare_slots(item);
            let strata = if !open_rare.is_empty() {
                Some(build_side_strata(
                    &base_ext,
                    None,
                    None,
                    &item_pool_mods,
                    live_div,
                    price_cap,
                ))
            } else {
                None
            };

            // 1. Exalt / Greater Exalt / Perfect Exalt (plain + Sinistral/Dextral + Greater Exaltation)
            if let Some(ref st) = strata {
                for (orb, orb_name, base_lbl) in [
                    (CurrencyOrb::Exalted, "Exalted Orb", "Exalted Orb"),
                    (
                        CurrencyOrb::GreaterExalted,
                        "Greater Exalted Orb",
                        "Greater Exalt",
                    ),
                    (
                        CurrencyOrb::PerfectExalted,
                        "Perfect Exalted Orb",
                        "Perfect Exalt",
                    ),
                ] {
                    let floor = orb_level_floor(orb);
                    for side in [None, Some(SideOmen::Sinistral), Some(SideOmen::Dextral)] {
                        // Skip redundant side omens when only one side is open anyway.
                        if side.is_some() && open_rare.len() < 2 {
                            continue;
                        }
                        let slots: Vec<AffixSlot> = match side {
                            Some(SideOmen::Sinistral) => vec![AffixSlot::Prefix],
                            Some(SideOmen::Dextral) => vec![AffixSlot::Suffix],
                            None => open_rare.clone(),
                        };
                        let action = CraftAction::Exalt {
                            orb,
                            omens: ExaltOmens {
                                side,
                                greater_exaltation: false,
                                catalysing: false,
                                legacy_homogenising: false,
                            },
                        };
                        if !validate_action(item, &action, *rules_cfg).legal {
                            continue;
                        }
                        let (lbl, mats, risk): (String, Vec<(&str, u32)>, &str) = match side {
                            None => (
                                base_lbl.to_string(),
                                vec![(orb_name, 1)],
                                "Safe — adds 1 mod to an open slot",
                            ),
                            Some(SideOmen::Sinistral) => (
                                format!("{base_lbl} + Sinistral Exalt"),
                                vec![(orb_name, 1), ("Omen of Sinistral Exaltation", 1)],
                                "Safe — locks new mod to Prefix",
                            ),
                            Some(SideOmen::Dextral) => (
                                format!("{base_lbl} + Dextral Exalt"),
                                vec![(orb_name, 1), ("Omen of Dextral Exaltation", 1)],
                                "Safe — locks new mod to Suffix",
                            ),
                        };
                        if let Some(rec) = evaluate_stratified_single_roll(
                            &lbl,
                            &mats,
                            &item_pool_mods,
                            &group_max_lvl,
                            st,
                            &slots,
                            floor,
                            current_price_ex,
                            wallet,
                            economy,
                            live_div,
                            risk,
                        ) {
                            moves.push(rec);
                        }
                    }

                    // Exalt + Omen of Greater Exaltation (adds 2 mods when >=2 open slots)
                    if item.open_prefixes + item.open_suffixes >= 2 {
                        let action = CraftAction::Exalt {
                            orb,
                            omens: ExaltOmens {
                                side: None,
                                greater_exaltation: true,
                                catalysing: false,
                                legacy_homogenising: false,
                            },
                        };
                        if validate_action(item, &action, *rules_cfg).legal
                            && let Some(rec) = evaluate_stratified_double_roll(
                                &format!("{base_lbl} + Greater Exaltation"),
                                &[(orb_name, 1), ("Omen of Greater Exaltation", 1)],
                                &item_pool_mods,
                                &group_max_lvl,
                                st,
                                &open_rare,
                                floor,
                                current_price_ex,
                                price_cap,
                                wallet,
                                economy,
                                live_div,
                            )
                        {
                            moves.push(rec);
                        }
                    }
                }
            }

            // 2. Abyssal Bone (Preserved / Ancient) when item has an open slot and no Desecrated mod yet
            if !open_rare.is_empty()
                && !item.has_desecrated()
                && !item.item_type.eq_ignore_ascii_case("Jewel")
            {
                let bone_pool: Vec<MarketMod<'_>> = precomputed_eligible
                    .iter()
                    .filter(|em| {
                        em.mod_entry.group.is_empty()
                            || !existing_groups.contains(em.mod_entry.group.as_str())
                    })
                    .map(|em| build_market_mod(em, weights, &item.item_type, base_bucket))
                    .collect();
                let bone_max_lvl = compute_group_max_levels(&bone_pool);
                if let Some(ref st) = strata {
                    let (pres_name, anc_name) = abyssal_bone_names_for_category(category);
                    for (tier, bone_name, floor) in [
                        (AbyssalBoneTier::Preserved, pres_name, None),
                        (AbyssalBoneTier::Ancient, anc_name, Some(40u8)),
                    ] {
                        let action = CraftAction::DesecrateApply {
                            bone: tier,
                            omens: DesecrateApplyOmens::default(),
                        };
                        if !validate_action(item, &action, *rules_cfg).legal {
                            continue;
                        }
                        if let Some(rec) = evaluate_unveil_bone_profit(
                            bone_name,
                            &[(bone_name, 1)],
                            &bone_pool,
                            &bone_max_lvl,
                            st,
                            &open_rare,
                            floor,
                            3,
                            current_price_ex,
                            wallet,
                            economy,
                            live_div,
                        ) {
                            moves.push(rec);
                        }
                    }
                }
            }

            // 3. Chaos Orb + Omen of Whittling (only when target is unambiguous & not desynced)
            let whittle = item.whittling_target();
            if !whittle.blocked_by_unrevealed_desecrated
                && !whittle.is_ambiguous
                && whittle.target_indices.len() == 1
            {
                let action = CraftAction::Chaos {
                    orb: CurrencyOrb::Chaos,
                    omens: ChaosOmens {
                        whittling: true,
                        erasure: None,
                    },
                };
                if validate_action(item, &action, *rules_cfg).legal
                    && let Some(rem_mod) = item.explicit_mods.get(whittle.target_indices[0])
                {
                    let post_rem_ext = remove_mod_from_v3_extract(&base_ext, rem_mod);
                    let mut rem_existing = existing_groups.clone();
                    if !rem_mod.group.is_empty() {
                        rem_existing.remove(rem_mod.group.as_str());
                    }
                    let whittle_slots = vec![rem_mod.slot];
                    let whittle_strata = build_side_strata(
                        &post_rem_ext,
                        None,
                        Some(rem_mod.slot),
                        &item_pool_mods,
                        live_div,
                        price_cap,
                    );
                    if let Some(rec) = evaluate_stratified_single_roll(
                        "Chaos + Omen of Whittling",
                        &[("Chaos Orb", 1), ("Omen of Whittling", 1)],
                        &item_pool_mods,
                        &group_max_lvl,
                        &whittle_strata,
                        &whittle_slots,
                        None,
                        current_price_ex,
                        wallet,
                        economy,
                        live_div,
                        &format!(
                            "Removes lowest-iLv mod ({})",
                            short_mod_snippet(&rem_mod.line)
                        ),
                    ) {
                        moves.push(rec);
                    }
                }
            }

            // 4. Top market-demand Perfect Essences (exact v3 evaluation over removable mods)
            evaluate_perfect_essences_profit(
                &base_ext,
                pool,
                item,
                &existing_groups,
                base_bucket,
                current_price_ex,
                price_cap,
                wallet,
                economy,
                live_div,
                rules_cfg,
                &mut moves,
            );
        }

        ItemRarity::Normal => {
            // Normal items: Transmute / Greater / Perfect Transmute (Normal -> Magic)
            // and Orb of Alchemy (Normal -> Rare, modeled via representative 4-mod Rare uplift).
            let magic_slots = vec![AffixSlot::Prefix, AffixSlot::Suffix];
            let magic_strata = build_side_strata(
                &base_ext,
                Some("Magic"),
                None,
                &item_pool_mods,
                live_div,
                price_cap,
            );
            for (orb, orb_name, label) in [
                (
                    CurrencyOrb::Transmutation,
                    "Orb of Transmutation",
                    "Transmute",
                ),
                (
                    CurrencyOrb::GreaterTransmutation,
                    "Greater Orb of Transmutation",
                    "Greater Transmute",
                ),
                (
                    CurrencyOrb::PerfectTransmutation,
                    "Perfect Orb of Transmutation",
                    "Perfect Transmute",
                ),
            ] {
                if !validate_action(item, &CraftAction::Transmute(orb), *rules_cfg).legal {
                    continue;
                }
                if let Some(rec) = evaluate_stratified_single_roll(
                    label,
                    &[(orb_name, 1)],
                    &item_pool_mods,
                    &group_max_lvl,
                    &magic_strata,
                    &magic_slots,
                    orb_level_floor(orb),
                    current_price_ex,
                    wallet,
                    economy,
                    live_div,
                    "Safe — upgrades Normal to Magic (+1 mod)",
                ) {
                    moves.push(rec);
                }
            }

            if validate_action(item, &CraftAction::Alchemy, *rules_cfg).legal {
                let rare_strata = build_side_strata(
                    &base_ext,
                    Some("Rare"),
                    None,
                    &item_pool_mods,
                    live_div,
                    price_cap,
                );
                if let Some(rec) = evaluate_stratified_double_roll(
                    "Orb of Alchemy",
                    &[("Orb of Alchemy", 1)],
                    &item_pool_mods,
                    &group_max_lvl,
                    &rare_strata,
                    &magic_slots,
                    None,
                    current_price_ex,
                    price_cap,
                    wallet,
                    economy,
                    live_div,
                ) {
                    moves.push(rec);
                }
            }
        }

        _ => {}
    }

    // Sort descending by expected net profit in Exalts (tie-break: higher profit prob, lower cost).
    moves.sort_by(|a, b| {
        b.net_profit_ex
            .total_cmp(&a.net_profit_ex)
            .then_with(|| b.profit_prob.total_cmp(&a.profit_prob))
            .then_with(|| a.cost_ex.total_cmp(&b.cost_ex))
            .then_with(|| a.action_label.cmp(&b.action_label))
    });
    moves.truncate(5);

    let (verdict, verdict_summary) = if let Some(best) = moves.first() {
        let now_str = format_ex_compact(current_price_ex, live_div);
        match best.verdict {
            ProfitCraftVerdict::Profitable => (
                ProfitCraftVerdict::Profitable,
                format!(
                    "+EV · Now ~{now_str} → {} ({} avg, {}%)",
                    best.action_label,
                    format_signed_ex(best.net_profit_ex, live_div),
                    (best.profit_prob * 100.0).round() as u32
                ),
            ),
            ProfitCraftVerdict::Marginal => (
                ProfitCraftVerdict::Marginal,
                format!(
                    "Thin margin · Now ~{now_str} → {} ({} — in price noise)",
                    best.action_label,
                    format_signed_ex(best.net_profit_ex, live_div)
                ),
            ),
            ProfitCraftVerdict::NegativeEv => (
                ProfitCraftVerdict::NegativeEv,
                format!(
                    "Don't craft to sell · Now ~{now_str} — all lose Ex (best {})",
                    format_signed_ex(best.net_profit_ex, live_div)
                ),
            ),
            ProfitCraftVerdict::Unavailable => (
                ProfitCraftVerdict::Unavailable,
                "No evaluable market moves for this item.".to_string(),
            ),
        }
    } else {
        (
            ProfitCraftVerdict::Unavailable,
            "No legal affordable crafting moves for this item.".to_string(),
        )
    };

    ProfitCraftReport {
        current_price_ex,
        current_q25_ex,
        current_q75_ex,
        verdict,
        verdict_summary,
        moves,
    }
}

/// Evaluates whether an item is actually worth spending orbs on for the player's own build
/// (combining base iLvl, PoB 2 comparison delta, and existing keeper rolls).
pub fn assess_build_craft_worth(
    item: &CraftItemState,
    base_hint: &crate::types::BaseCraftHint,
    has_moves: bool,
    eval_decision: Option<&str>,
    eval_dps_pct: Option<f64>,
    eval_ehp_pct: Option<f64>,
) -> BuildCraftAssessment {
    if !item.is_craftable() {
        return BuildCraftAssessment {
            worth: BuildCraftWorth::Skip,
            headline: "Not craftable".to_string(),
            detail: item
                .lock_reason()
                .unwrap_or("This item cannot be modified with crafting currency.")
                .to_string(),
        };
    }
    if !has_moves {
        return BuildCraftAssessment {
            worth: BuildCraftWorth::Skip,
            headline: "No beneficial build moves".to_string(),
            detail: "Every legal orb either hurts your existing mods or exceeds your current Crafting Wallet limit."
                .to_string(),
        };
    }

    let ilvl = item.ilvl;
    let is_downgrade = eval_decision.is_some_and(|d| d.eq_ignore_ascii_case("downgrade"));
    let is_upgrade_or_side = eval_decision.is_some_and(|d| {
        d.eq_ignore_ascii_case("upgrade") || d.eq_ignore_ascii_case("sidegrade")
    });
    let big_loss = eval_dps_pct.is_some_and(|d| d <= -8.0)
        || eval_ehp_pct.is_some_and(|e| e <= -8.0);
    let has_high_tier_keeper = item
        .explicit_mods
        .iter()
        .any(|m| m.tier_rank.is_some_and(|t| t <= 2) && m.tier_ilvl.unwrap_or(0) >= 55);

    if base_hint.worth_crafting || ilvl >= 75 || (is_upgrade_or_side && ilvl >= 50) || has_high_tier_keeper
    {
        let headline = if base_hint.worth_crafting {
            format!("Good craft base (iLv {ilvl}) for your build")
        } else if is_upgrade_or_side {
            format!("Already close to equipped — iLv {ilvl} craft candidate")
        } else {
            format!("iLv {ilvl} candidate — ranked by build gain per Exalt")
        };
        let detail = "Ranked by expected PoB 2 DPS/EHP/Max-Hit gain per Exalt spent on this item. Switch to For Profit to check resale EV instead.".to_string();
        return BuildCraftAssessment {
            worth: BuildCraftWorth::WorthCrafting,
            headline,
            detail,
        };
    }

    if ilvl > 0 && ilvl < 60 && (is_downgrade || big_loss || !has_high_tier_keeper) {
        let delta_note = match (eval_dps_pct, eval_ehp_pct) {
            (Some(d), _) if d <= -5.0 => format!(" ({d:+.1}% DPS downgrade)"),
            (_, Some(e)) if e <= -5.0 => format!(" ({e:+.1}% EHP downgrade)"),
            _ if is_downgrade => " (downgrade vs equipped)".to_string(),
            _ => String::new(),
        };
        return BuildCraftAssessment {
            worth: BuildCraftWorth::CautionLowBase,
            headline: format!("Low-iLv base (iLv {ilvl}){delta_note} — skip or spare orbs only"),
            detail: "Low-level bases cannot roll endgame tiers and get replaced quickly. The moves below only show the least wasteful option if you still want to slam spare leveling orbs — buying a cheap Rare or waiting for a higher-iLv base is usually much better."
                .to_string(),
        };
    }

    if is_downgrade && big_loss && !has_high_tier_keeper {
        return BuildCraftAssessment {
            worth: BuildCraftWorth::CautionLowBase,
            headline: format!("Large downgrade (iLv {ilvl}) — check before spending orbs"),
            detail: "This item starts far behind your equipped piece with no standout T1–T2 keepers. Only invest orbs if the base itself is valuable; otherwise save currency for a stronger starting piece."
                .to_string(),
        };
    }

    BuildCraftAssessment {
        worth: BuildCraftWorth::WorthCrafting,
        headline: format!("iLv {ilvl} — best build gain per Exalt"),
        detail: "Ranked by expected PoB 2 stat value per Exalt spent. Switch to For Profit if you want to check market resale value minus orb cost."
            .to_string(),
    }
}

// ---------------------------------------------------------------------------
// Internal Stratified Quadrature & Exact Essence / Whittling Evaluators
// ---------------------------------------------------------------------------

struct MarketMod<'a> {
    em: &'a EligibleMod<'a>,
    slot: AffixSlot,
    mkt_score: f64,
    stratum: usize, // 0 = Jackpot, 1 = Strong, 2 = Mid, 3 = Filler
    w_mid: f64,
    prov: WeightProvenance,
}

#[derive(Clone)]
struct SideStrata {
    /// Post-craft `v3` resale price (Exalts) for each `(side, stratum)` representative.
    /// Index 0..4 = Prefix strata 0..3; Index 4..8 = Suffix strata 0..3.
    prices: [Option<f64>; 8],
    /// Representative mod summary for tooltip context.
    samples: [Option<String>; 8],
}

fn build_market_mod<'a>(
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

fn market_tier_factor(tier_rank: u8, total_tiers: u8) -> f64 {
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

fn compute_group_max_levels<'a>(mods: &[MarketMod<'a>]) -> HashMap<&'a str, u8> {
    let mut map: HashMap<&'a str, u8> = HashMap::with_capacity(48);
    for mm in mods {
        let g = mm.em.mod_entry.group.as_str();
        if g.is_empty() {
            continue;
        }
        let e = map.entry(g).or_insert(0);
        if mm.em.mod_entry.level > *e {
            *e = mm.em.mod_entry.level;
        }
    }
    map
}

/// Evaluates `v3` ONCE per `(side, stratum)` representative mod (<= 8 total calls, ~4 ms).
fn build_side_strata(
    base_ext: &V3RawExtract,
    new_rarity: Option<&str>,
    only_side: Option<AffixSlot>,
    mods: &[MarketMod<'_>],
    live_div: f64,
    price_cap: f64,
) -> SideStrata {
    let mut prices: [Option<f64>; 8] = [None; 8];
    let mut samples: [Option<String>; 8] = std::array::from_fn(|_| None);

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
            let sim_ext = apply_mod_to_v3_extract(base_ext, new_rarity, rep.em.mod_entry);
            if let Some(pred) = evaluate_v3_raw(&sim_ext) {
                let (fair, _, _) = v3_pred_to_ex(pred, live_div);
                if fair.is_finite() && fair > 0.0 {
                    prices[side_off + stratum] = Some(fair.min(price_cap));
                    samples[side_off + stratum] =
                        Some(short_mod_snippet(&rep.em.mod_entry.joined_stats()));
                }
            }
        }
    }

    SideStrata { prices, samples }
}

/// Computes exact probability distribution `[(prob, price_ex)]` over non-empty strata for an orb,
/// honoring PoE 2's 50/50 Prefix/Suffix split and Max-Tier Retention floor.
fn stratum_distribution_for_roll(
    mods: &[MarketMod<'_>],
    group_max_lvl: &HashMap<&str, u8>,
    strata: &SideStrata,
    allowed_slots: &[AffixSlot],
    floor: Option<u8>,
) -> (Vec<(f64, f64)>, WeightProvenance, Option<String>) {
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
                .get(mm.em.mod_entry.group.as_str())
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

    for (s_idx, tot) in side_tot.iter().enumerate() {
        if *tot <= 0.0 {
            continue;
        }
        let side_prob = if both { 0.5 } else { 1.0 };
        for stratum in 0..4usize {
            let w = side_w[s_idx][stratum];
            if w <= 0.0 {
                continue;
            }
            if let Some(px) = strata.prices[s_idx * 4 + stratum] {
                let p = side_prob * (w / *tot);
                dist.push((p, px));
                if let Some(ref samp) = strata.samples[s_idx * 4 + stratum]
                    && best_sample.as_ref().is_none_or(|(bp, _)| px > *bp)
                {
                    best_sample = Some((px, samp.clone()));
                }
            }
        }
    }

    (dist, prov, best_sample.map(|(_, s)| s))
}

#[allow(clippy::too_many_arguments)]
fn evaluate_stratified_single_roll(
    action_label: &str,
    mats: &[(&str, u32)],
    mods: &[MarketMod<'_>],
    group_max_lvl: &HashMap<&str, u8>,
    strata: &SideStrata,
    allowed_slots: &[AffixSlot],
    floor: Option<u8>,
    current_price_ex: f64,
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    live_div: f64,
    risk_note: &str,
) -> Option<ProfitMoveRecommendation> {
    let (dist, prov, top_sample) =
        stratum_distribution_for_roll(mods, group_max_lvl, strata, allowed_slots, floor);
    if dist.is_empty() {
        return None;
    }
    let (cost_ex, cost_label, owned_all, missing_mats) =
        resolve_mats_cost(mats, wallet, economy, live_div)?;

    let exp_post: f64 = dist.iter().map(|(p, px)| p * px).sum();
    let profit_prob: f64 = dist
        .iter()
        .filter(|(_, px)| *px - current_price_ex - cost_ex > 0.0)
        .map(|(p, _)| *p)
        .sum::<f64>()
        .clamp(0.0, 1.0);
    let upside = weighted_quantile_price(&dist, 0.90).max(exp_post);

    let gain = exp_post - current_price_ex;
    let net_profit = gain - cost_ex;
    let verdict = classify_profit_verdict(net_profit, profit_prob, current_price_ex, cost_ex);

    let upside_hint = top_sample
        .map(|s| format!("; top roll e.g. {s} → ~{}", format_ex_compact(upside, live_div)))
        .unwrap_or_default();
    let summary = format!(
        "Est. {} → {} ({} val, -{} cost = {} net, {}% to profit{})",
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
        provenance: prov,
    })
}

/// Evaluates 2-mod rolls (Greater Exaltation / Alchemy) conservatively in log-Exalt space:
/// `post(i, j) = P_now * exp(d_i + 0.85 * d_j)` where `d_k = ln(price_k / P_now)`.
#[allow(clippy::too_many_arguments)]
fn evaluate_stratified_double_roll(
    action_label: &str,
    mats: &[(&str, u32)],
    mods: &[MarketMod<'_>],
    group_max_lvl: &HashMap<&str, u8>,
    strata: &SideStrata,
    allowed_slots: &[AffixSlot],
    floor: Option<u8>,
    current_price_ex: f64,
    price_cap: f64,
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    live_div: f64,
) -> Option<ProfitMoveRecommendation> {
    let (dist1, prov, top_sample) =
        stratum_distribution_for_roll(mods, group_max_lvl, strata, allowed_slots, floor);
    if dist1.is_empty() {
        return None;
    }
    let (cost_ex, cost_label, owned_all, missing_mats) =
        resolve_mats_cost(mats, wallet, economy, live_div)?;

    let mut dist2: Vec<(f64, f64)> = Vec::with_capacity(dist1.len() * dist1.len());
    for &(p1, px1) in &dist1 {
        let d1 = (px1 / current_price_ex).max(0.05).ln();
        for &(p2, px2) in &dist1 {
            let d2 = (px2 / current_price_ex).max(0.05).ln();
            let combined = (current_price_ex * (d1 + 0.85 * d2).clamp(-6.0, 6.0).exp())
                .clamp(0.01, price_cap);
            dist2.push((p1 * p2, combined));
        }
    }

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
        .map(|s| format!("; strong hit e.g. {s} → ~{}", format_ex_compact(upside, live_div)))
        .unwrap_or_default();
    let summary = format!(
        "Est. {} → {} ({} val, -{} cost = {} net, {}% to profit{})",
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
        risk_note: "Safe — adds 2 mods (fills 2 open slots)".to_string(),
        provenance: prov,
    })
}

/// Evaluates Abyssal Bone best-of-`choices` unveil (`choices = 3`) using exact order statistics
/// `P(max_of_k = x_i) = F(i)^k - F(i-1)^k` over the sorted stratum price distribution.
#[allow(clippy::too_many_arguments)]
fn evaluate_unveil_bone_profit(
    action_label: &str,
    mats: &[(&str, u32)],
    mods: &[MarketMod<'_>],
    group_max_lvl: &HashMap<&str, u8>,
    strata: &SideStrata,
    allowed_slots: &[AffixSlot],
    floor: Option<u8>,
    choices: u32,
    current_price_ex: f64,
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    live_div: f64,
) -> Option<ProfitMoveRecommendation> {
    let (mut dist, prov, top_sample) =
        stratum_distribution_for_roll(mods, group_max_lvl, strata, allowed_slots, floor);
    if dist.is_empty() {
        return None;
    }
    let (cost_ex, cost_label, owned_all, missing_mats) =
        resolve_mats_cost(mats, wallet, economy, live_div)?;

    dist.sort_by(|a, b| a.1.total_cmp(&b.1));
    let mut max_dist: Vec<(f64, f64)> = Vec::with_capacity(dist.len());
    let mut cdf = 0.0f64;
    for &(p, px) in &dist {
        let prev_cdf = cdf;
        cdf = (cdf + p).min(1.0);
        let p_max = (cdf.powi(choices as i32) - prev_cdf.powi(choices as i32)).max(0.0);
        if p_max > 0.0 {
            max_dist.push((p_max, px));
        }
    }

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
        .map(|s| format!("; pick best of {choices} (e.g. {s} → ~{})", format_ex_compact(upside, live_div)))
        .unwrap_or_default();
    let summary = format!(
        "Est. {} → {} ({} val, -{} cost = {} net, {}% to profit{})",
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
        risk_note: "Safe — adds 1 Desecrated mod (pick best of 3 at Well of Souls)".to_string(),
        provenance: prov,
    })
}

/// Evaluates top market-demand Magic Essences using 100% exact `v3` post-craft simulation.
#[allow(clippy::too_many_arguments)]
fn evaluate_magic_essences_profit(
    base_ext: &V3RawExtract,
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

    // Rank applicable Magic-only essences by universal market score / cost so top candidates
    // across ALL builds (Life, Res, ES, Spell, Phys, Crit, Speed) are evaluated with exact v3.
    let mut shortlist: Vec<(f64, &crate::craft::data::CraftEssence, &CraftMod, AffixSlot)> =
        Vec::new();
    for ess in &pool.essences {
        let tier = ess.tier_enum();
        if !tier.is_magic_only() {
            continue;
        }
        let Some(outcome) = EssenceResolver::resolve_with_pool(ess, base, pool) else {
            continue;
        };
        let cm = match &outcome {
            ResolvedEssenceOutcome::GuaranteedMod(mid) => match pool.find_mod(mid) {
                Some(m) => m,
                None => continue,
            },
            ResolvedEssenceOutcome::AttributeChoice(mids) => {
                match mids.iter().find_map(|id| pool.find_mod(id)) {
                    Some(m) => m,
                    None => continue,
                }
            }
            ResolvedEssenceOutcome::MarkOfTheAbyssalLord => continue,
        };
        if !cm.group.is_empty() && existing_groups.contains(cm.group.as_str()) {
            continue;
        }
        let slot = cm.slot();
        let action = CraftAction::Essence {
            tier,
            essence_name: ess.name.clone(),
            target_slot: slot,
            omens: EssenceOmens::default(),
        };
        if !validate_action(item, &action, *rules_cfg).legal {
            continue;
        }
        let g_low = cm.group.to_ascii_lowercase();
        let s_low = cm.joined_stats().to_ascii_lowercase();
        let mkt = universal_mod_score(&g_low, &s_low, &item.item_type, base_bucket);
        let (unit_ex, _) =
            price_canon_material_ex(&canonicalize_currency_name(&ess.name), economy);
        let pre_rank = mkt / unit_ex.max(0.25);
        shortlist.push((pre_rank, ess, cm, slot));
    }

    shortlist.sort_by(|a, b| b.0.total_cmp(&a.0));
    shortlist.truncate(8);

    let mut ess_recs: Vec<ProfitMoveRecommendation> = Vec::new();
    for (_, ess, cm, _slot) in shortlist {
        let Some((cost_ex, cost_label, owned_all, missing_mats)) =
            resolve_mats_cost(&[(ess.name.as_str(), 1)], wallet, economy, live_div)
        else {
            continue;
        };
        let sim_ext = apply_mod_to_v3_extract(base_ext, Some("Rare"), cm);
        let Some(pred) = evaluate_v3_raw(&sim_ext) else {
            continue;
        };
        let (fair_post, _, q75_post) = v3_pred_to_ex(pred, live_div);
        let post_ex = fair_post.min(price_cap);
        let upside_ex = q75_post.min(price_cap).max(post_ex);
        let gain = post_ex - current_price_ex;
        let net_profit = gain - cost_ex;
        let profit_prob = if net_profit > 0.0 { 1.0 } else { 0.0 };
        let verdict = classify_profit_verdict(net_profit, profit_prob, current_price_ex, cost_ex);

        let stat_line = short_mod_snippet(&cm.joined_stats());
        let summary = format!(
            "Guarantees {stat_line}: est. {} → {} ({} val, -{} cost = {} net)",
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
            risk_note: "Safe — upgrades Magic to Rare (+1 guaranteed mod)".to_string(),
            provenance: WeightProvenance::Deterministic,
        });
    }

    ess_recs.sort_by(|a, b| b.net_profit_ex.total_cmp(&a.net_profit_ex));
    out.extend(ess_recs.into_iter().take(3));
}

/// Evaluates top market-demand Perfect Essences on Rare items (exact uniform-removal averaging).
#[allow(clippy::too_many_arguments)]
fn evaluate_perfect_essences_profit(
    base_ext: &V3RawExtract,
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

    let mut shortlist: Vec<(f64, &crate::craft::data::CraftEssence, &CraftMod, AffixSlot)> =
        Vec::new();
    for ess in &pool.essences {
        let tier = ess.tier_enum();
        if !tier.is_rare_only() {
            continue;
        }
        let Some(outcome) = EssenceResolver::resolve_with_pool(ess, base, pool) else {
            continue;
        };
        let cm = match &outcome {
            ResolvedEssenceOutcome::GuaranteedMod(mid) => match pool.find_mod(mid) {
                Some(m) => m,
                None => continue,
            },
            _ => continue,
        };
        if !cm.group.is_empty() && existing_groups.contains(cm.group.as_str()) {
            continue;
        }
        let slot = cm.slot();
        let action = CraftAction::Essence {
            tier,
            essence_name: ess.name.clone(),
            target_slot: slot,
            omens: EssenceOmens::default(),
        };
        if !validate_action(item, &action, *rules_cfg).legal {
            continue;
        }
        let g_low = cm.group.to_ascii_lowercase();
        let s_low = cm.joined_stats().to_ascii_lowercase();
        let mkt = universal_mod_score(&g_low, &s_low, &item.item_type, base_bucket);
        let (unit_ex, _) =
            price_canon_material_ex(&canonicalize_currency_name(&ess.name), economy);
        shortlist.push((mkt / unit_ex.max(1.0), ess, cm, slot));
    }

    shortlist.sort_by(|a, b| b.0.total_cmp(&a.0));
    shortlist.truncate(3);

    // Precompute `base_ext` with each removable mod stripped (<= 6 items, very small).
    let stripped_exts: Vec<V3RawExtract> = removable
        .iter()
        .map(|rm| remove_mod_from_v3_extract(base_ext, rm))
        .collect();

    let mut recs: Vec<ProfitMoveRecommendation> = Vec::new();
    for (_, ess, cm, _slot) in shortlist {
        let Some((cost_ex, cost_label, owned_all, missing_mats)) =
            resolve_mats_cost(&[(ess.name.as_str(), 1)], wallet, economy, live_div)
        else {
            continue;
        };

        let mut outcomes: Vec<(f64, f64)> = Vec::with_capacity(stripped_exts.len());
        let p_each = 1.0 / (stripped_exts.len() as f64);
        for s_ext in &stripped_exts {
            let sim = apply_mod_to_v3_extract(s_ext, None, cm);
            if let Some(pred) = evaluate_v3_raw(&sim) {
                let (fair, _, _) = v3_pred_to_ex(pred, live_div);
                if fair.is_finite() && fair > 0.0 {
                    outcomes.push((p_each, fair.min(price_cap)));
                }
            }
        }
        if outcomes.is_empty() {
            continue;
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
        let stat_line = short_mod_snippet(&cm.joined_stats());
        let summary = format!(
            "Guarantees {stat_line} (removes 1 random mod): est. {} → {} ({} val, -{} cost = {} net)",
            format_ex_compact(current_price_ex, live_div),
            format_ex_compact(exp_post, live_div),
            format_signed_ex(gain, live_div),
            format_ex_compact(cost_ex, live_div),
            format_signed_ex(net_profit, live_div),
        );

        recs.push(ProfitMoveRecommendation {
            action_label: ess.name.clone(),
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
            risk_note: format!(
                "Risky — removes 1 random non-fractured mod (1-in-{})",
                removable.len()
            ),
            provenance: WeightProvenance::Deterministic,
        });
    }

    recs.sort_by(|a, b| b.net_profit_ex.total_cmp(&a.net_profit_ex));
    out.extend(recs.into_iter().take(2));
}

// ---------------------------------------------------------------------------
// V3 Extract Mutation, Cost & Formatting Helpers
// ---------------------------------------------------------------------------

fn v3_pred_to_ex(pred: V3Prediction, live_div: f64) -> (f64, f64, f64) {
    let shift = (live_div / pred.ref_divine_ex).ln();
    let q50_ln = (pred.q50_ln + shift).clamp(-10.0, 20.0);
    let q25_ln = (pred.q25_ln + shift).min(q50_ln).clamp(-10.0, 20.0);
    let q75_ln = (pred.q75_ln + shift).max(q50_ln).clamp(-10.0, 20.0);
    (q50_ln.exp(), q25_ln.exp(), q75_ln.exp())
}

fn classify_profit_verdict(
    net_profit_ex: f64,
    profit_prob: f64,
    current_price_ex: f64,
    cost_ex: f64,
) -> ProfitCraftVerdict {
    if !net_profit_ex.is_finite() || net_profit_ex <= 0.0 {
        return ProfitCraftVerdict::NegativeEv;
    }
    let noise_margin = (0.15 * current_price_ex).max(0.40).max(0.25 * cost_ex);
    if net_profit_ex >= noise_margin && profit_prob >= 0.15 {
        ProfitCraftVerdict::Profitable
    } else {
        ProfitCraftVerdict::Marginal
    }
}

fn resolve_mats_cost(
    mats: &[(&str, u32)],
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    live_div: f64,
) -> Option<(f64, String, bool, Vec<String>)> {
    let mut owned_all = true;
    let mut all_live = economy.is_some();
    let mut effective_cost = 0.0f64;
    let mut missing_mats = Vec::new();

    for &(name, qty) in mats {
        if qty == 0 {
            continue;
        }
        let canon = canonicalize_currency_name(name);
        let (unit_ex, is_live) = price_canon_material_ex(&canon, economy);
        let have = wallet.owned.get(&canon).copied().unwrap_or(0);
        all_live &= is_live;
        if have < qty {
            owned_all = false;
            let short = qty - have;
            missing_mats.push(if short > 1 {
                format!("{short}x {name}")
            } else {
                name.to_string()
            });
        }
        if unit_ex.is_finite() && unit_ex > 0.0 {
            let paid_units = match wallet.valuation {
                WalletValuationMode::OpportunityCost => qty,
                WalletValuationMode::OwnedFree => qty.saturating_sub(have.min(qty)),
            };
            effective_cost += (paid_units as f64) * unit_ex;
        }
    }

    if !effective_cost.is_finite() || !wallet.permits_action(owned_all, effective_cost) {
        return None;
    }
    missing_mats.sort();
    let cost_label = format_cost_label(effective_cost, live_div, owned_all, all_live);
    Some((effective_cost, cost_label, owned_all, missing_mats))
}

fn apply_mod_to_v3_extract(
    base_ext: &V3RawExtract,
    new_rarity: Option<&str>,
    cm: &CraftMod,
) -> V3RawExtract {
    let mut ext = base_ext.clone();
    if let Some(r) = new_rarity {
        ext.rarity = r.to_string();
    }
    let is_weapon = ext.category.starts_with("weapon.");
    let is_armour = ext.category.starts_with("armour.");

    // Compute existing local % bonuses before adding so header adjustments never double-count.
    let existing_local_phys_pct = if is_weapon {
        sum_existing_pct(&ext.pure_exp_mods, "increased physical damage")
    } else {
        0.0
    };
    let existing_local_aps_pct = if is_weapon {
        sum_existing_pct(&ext.pure_exp_mods, "increased attack speed")
    } else {
        0.0
    };
    let existing_local_ar_pct = if is_armour {
        sum_existing_pct(&ext.pure_exp_mods, "increased armour")
    } else {
        0.0
    };
    let existing_local_ev_pct = if is_armour {
        sum_existing_pct(&ext.pure_exp_mods, "increased evasion")
    } else {
        0.0
    };
    let existing_local_es_pct = if is_armour {
        sum_existing_pct(&ext.pure_exp_mods, "increased energy shield")
    } else {
        0.0
    };

    for stat in &cm.stats {
        let line = interpolate_stat_line(stat, 0.5);
        let low = line.to_ascii_lowercase();
        if is_armour {
            if let Some(v) = first_signed_num(&line)
                && v > 0.0
            {
                if low.contains("to armour") && !low.contains("increased") {
                    ext.armour += v * (1.0 + existing_local_ar_pct / 100.0);
                } else if low.contains("to evasion") && !low.contains("increased") {
                    ext.evasion += v * (1.0 + existing_local_ev_pct / 100.0);
                } else if low.contains("to maximum energy shield") && !low.contains("increased") {
                    ext.prop_es += v * (1.0 + existing_local_es_pct / 100.0);
                } else if low.contains("increased armour") {
                    let ratio =
                        (1.0 + (existing_local_ar_pct + v) / 100.0) / (1.0 + existing_local_ar_pct / 100.0);
                    ext.armour *= ratio;
                    if low.contains("evasion") {
                        let er = (1.0 + (existing_local_ev_pct + v) / 100.0)
                            / (1.0 + existing_local_ev_pct / 100.0);
                        ext.evasion *= er;
                    }
                    if low.contains("energy shield") {
                        let sr = (1.0 + (existing_local_es_pct + v) / 100.0)
                            / (1.0 + existing_local_es_pct / 100.0);
                        ext.prop_es *= sr;
                    }
                } else if low.contains("increased evasion") {
                    let er = (1.0 + (existing_local_ev_pct + v) / 100.0)
                        / (1.0 + existing_local_ev_pct / 100.0);
                    ext.evasion *= er;
                    if low.contains("energy shield") {
                        let sr = (1.0 + (existing_local_es_pct + v) / 100.0)
                            / (1.0 + existing_local_es_pct / 100.0);
                        ext.prop_es *= sr;
                    }
                } else if low.contains("increased energy shield") {
                    let sr = (1.0 + (existing_local_es_pct + v) / 100.0)
                        / (1.0 + existing_local_es_pct / 100.0);
                    ext.prop_es *= sr;
                }
            }
        } else if is_weapon {
            if low.starts_with("adds ") && low.contains("physical damage") {
                ext.phys_avg += parse_range_avg(&line) * (1.0 + existing_local_phys_pct / 100.0);
            } else if low.starts_with("adds ")
                && (low.contains("fire damage")
                    || low.contains("cold damage")
                    || low.contains("lightning damage"))
            {
                ext.ele_avg += parse_range_avg(&line);
            } else if low.starts_with("adds ") && low.contains("chaos damage") {
                ext.chaos_avg += parse_range_avg(&line);
            } else if low.contains("increased physical damage")
                && let Some(v) = first_signed_num(&line)
                && v > 0.0
            {
                let ratio = (1.0 + (existing_local_phys_pct + v) / 100.0)
                    / (1.0 + existing_local_phys_pct / 100.0);
                ext.phys_avg *= ratio;
            } else if low.contains("increased attack speed")
                && let Some(v) = first_signed_num(&line)
                && v > 0.0
            {
                let ratio = (1.0 + (existing_local_aps_pct + v) / 100.0)
                    / (1.0 + existing_local_aps_pct / 100.0);
                ext.aps *= ratio;
            }
        }
        ext.pure_exp_mods.push(line);
    }

    ext
}

fn sum_existing_pct(mods: &[String], needle: &str) -> f64 {
    let mut sum = 0.0;
    for m in mods {
        let low = m.to_ascii_lowercase();
        if low.contains(needle)
            && let Some(v) = first_signed_num(m)
            && v > 0.0
        {
            sum += v;
        }
    }
    sum
}

fn remove_mod_from_v3_extract(base_ext: &V3RawExtract, rem: &ResolvedCraftMod) -> V3RawExtract {
    let mut ext = base_ext.clone();
    let targets: Vec<String> = rem
        .line
        .split(" / ")
        .map(|part| clean_mod_multiline(part).to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    if targets.is_empty() {
        return ext;
    }
    for t in &targets {
        if let Some(pos) = ext
            .pure_exp_mods
            .iter()
            .position(|m| clean_mod_multiline(m).to_ascii_lowercase() == *t)
        {
            ext.pure_exp_mods.remove(pos);
        }
    }
    ext
}

fn open_magic_slots(item: &CraftItemState) -> Vec<AffixSlot> {
    let mut out = Vec::with_capacity(2);
    if item.open_prefixes > 0 {
        out.push(AffixSlot::Prefix);
    }
    if item.open_suffixes > 0 {
        out.push(AffixSlot::Suffix);
    }
    out
}

fn open_rare_slots(item: &CraftItemState) -> Vec<AffixSlot> {
    if item.rarity == ItemRarity::Magic {
        let cur_p = item
            .explicit_mods
            .iter()
            .filter(|m| m.slot == AffixSlot::Prefix)
            .count() as u8;
        let cur_s = item
            .explicit_mods
            .iter()
            .filter(|m| m.slot == AffixSlot::Suffix)
            .count() as u8;
        let mut out = Vec::with_capacity(2);
        if cur_p < item.rare_max_prefixes {
            out.push(AffixSlot::Prefix);
        }
        if cur_s < item.rare_max_suffixes {
            out.push(AffixSlot::Suffix);
        }
        return out;
    }
    open_magic_slots(item)
}

fn weighted_quantile_price(dist: &[(f64, f64)], q: f64) -> f64 {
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

fn abyssal_bone_names_for_category(category: &str) -> (&'static str, &'static str) {
    if category.starts_with("accessory.") {
        ("Preserved Collarbone", "Ancient Collarbone")
    } else if category.starts_with("armour.") {
        ("Preserved Rib", "Ancient Rib")
    } else {
        ("Preserved Jawbone", "Ancient Jawbone")
    }
}

fn short_mod_snippet(s: &str) -> String {
    let first = s.split(" / ").next().unwrap_or(s).trim();
    if first.chars().count() <= 34 {
        first.to_string()
    } else {
        let mut out: String = first.chars().take(31).collect();
        out.push('…');
        out
    }
}

pub(crate) fn format_ex_compact(ex: f64, div_rate: f64) -> String {
    let abs = ex.abs();
    if div_rate > 1.0 && abs >= div_rate {
        format!("{:.1} Div", ex / div_rate)
    } else if abs >= 100.0 {
        format!("{ex:.0} Ex")
    } else if abs >= 10.0 {
        format!("{ex:.1} Ex")
    } else {
        format!("{ex:.2} Ex")
    }
}

pub(crate) fn format_signed_ex(ex: f64, div_rate: f64) -> String {
    let sign = if ex >= 0.0 { "+" } else { "-" };
    format!("{sign}{}", format_ex_compact(ex.abs(), div_rate))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::craft::solver::tests::{build_m3_test_economy, build_m3_test_pool};

    #[test]
    fn profit_advisor_flags_low_ilvl_magic_chest_honestly() {
        let pool = build_m3_test_pool();
        let eco = build_m3_test_economy();
        let wallet = WalletState::default();
        let weights = WeightTable::builtin_clean_room();
        let raw = "\
Item Class: Body Armours
Rarity: Magic
Bully's Vagabond Armour of the Lizard
--------
Armour: 90 (augmented)
Evasion Rating: 77 (augmented)
--------
Requires: Level 16, 17 Str, 17 Dex
--------
Sockets: S S
--------
Item Level: 28
--------
9% increased Armour and Evasion
+7 to maximum Life
2.9 Life Regeneration per second
";
        let item = CraftItemState::parse(raw, Some(&pool));
        let tag_refs = item.effective_tag_refs();
        let elig = pool.eligible_mods_for_item(&tag_refs, 28, &[ModPoolKind::Item], None, true);
        let rep = recommend_profit_moves(
            raw,
            &pool,
            &item,
            &weights,
            &wallet,
            Some(&eco),
            &RulesConfig::default(),
            &elig,
        );
        assert!(rep.current_price_ex > 0.0 && rep.current_price_ex.is_finite());
        assert_ne!(rep.verdict, ProfitCraftVerdict::Unavailable);
        assert!(
            !rep.moves.is_empty(),
            "Should still show legal moves even when EV is negative so players see why"
        );
        // Sorted strictly descending by net_profit_ex
        for pair in rep.moves.windows(2) {
            assert!(pair[0].net_profit_ex >= pair[1].net_profit_ex);
        }
        // Check build worth assessment flags low-iLv downgrade clearly
        let hint = crate::craft::evaluate_base_craft_hint(&item, Some(&pool));
        let bworth = assess_build_craft_worth(
            &item,
            &hint,
            true,
            Some("downgrade"),
            Some(0.0),
            Some(-18.6),
        );
        assert_eq!(bworth.worth, BuildCraftWorth::CautionLowBase);
        assert!(bworth.headline.contains("iLv 28"));
    }

    #[test]
    fn profit_advisor_evaluates_rare_ring_and_respects_unpriced_uniques() {
        let pool = build_m3_test_pool();
        let eco = build_m3_test_economy();
        let wallet = WalletState::default();
        let weights = WeightTable::builtin_clean_room();
        let rare_ring = "\
Item Class: Rings
Rarity: Rare
Storm Coil
Ruby Ring
--------
Item Level: 82
--------
+28% to Fire Resistance (implicit)
--------
+95 to maximum Life
+42% to Cold Resistance
+38% to Lightning Resistance
";
        let item = CraftItemState::parse(rare_ring, Some(&pool));
        let tag_refs = item.effective_tag_refs();
        let elig = pool.eligible_mods_for_item(
            &tag_refs,
            82,
            &[ModPoolKind::Item, ModPoolKind::Veiled],
            None,
            true,
        );
        let rep = recommend_profit_moves(
            rare_ring,
            &pool,
            &item,
            &weights,
            &wallet,
            Some(&eco),
            &RulesConfig::default(),
            &elig,
        );
        assert!(rep.current_price_ex > 0.0);
        assert!(!rep.moves.is_empty());
        for mv in &rep.moves {
            assert!(mv.expected_post_price_ex.is_finite());
            assert!(mv.net_profit_ex.is_finite());
            assert!((0.0..=1.0).contains(&mv.profit_prob));
            assert!(
                (mv.net_profit_ex - (mv.expected_value_gain_ex - mv.cost_ex)).abs() < 1e-6
            );
        }

        // Unique items must cleanly return Unavailable
        let uniq = "\
Item Class: Rings
Rarity: Unique
Dream Fragments
Sapphire Ring
--------
Item Level: 82
--------
20% increased maximum Mana
";
        let u_item = CraftItemState::parse(uniq, Some(&pool));
        let u_rep = recommend_profit_moves(
            uniq,
            &pool,
            &u_item,
            &weights,
            &wallet,
            Some(&eco),
            &RulesConfig::default(),
            &[],
        );
        assert_eq!(u_rep.verdict, ProfitCraftVerdict::Unavailable);
    }

    #[test]
    fn classify_profit_verdict_enforces_noise_margin() {
        // +0.10 Ex on a 2.0 Ex item is inside the noise margin (max(0.30, 0.40, 0.10) = 0.40 Ex)
        assert_eq!(
            classify_profit_verdict(0.10, 0.80, 2.0, 0.40),
            ProfitCraftVerdict::Marginal
        );
        // -0.05 Ex is always NegativeEv
        assert_eq!(
            classify_profit_verdict(-0.05, 0.25, 2.0, 0.40),
            ProfitCraftVerdict::NegativeEv
        );
        // +5.0 Ex on a 10.0 Ex item with 40% win prob is genuinely Profitable
        assert_eq!(
            classify_profit_verdict(5.0, 0.40, 10.0, 2.0),
            ProfitCraftVerdict::Profitable
        );
    }
}
