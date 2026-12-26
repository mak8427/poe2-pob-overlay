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
    AffixSlot, CraftMod, CraftPool, EligibleMod, EssenceResolver, EssenceTier, ModPoolKind,
    ResolvedEssenceOutcome,
};
use crate::craft::item_state::{CraftItemState, ItemRarity, ResolvedCraftMod};
use crate::craft::rules::{
    AbyssalBoneTier, ChaosOmens, CraftAction, CurrencyOrb, DesecrateApplyOmens, EssenceOmens,
    ExaltOmens, RegalOmens, RulesConfig, SideOmen, alchemy_affix_splits, chaos_add_possible_slots,
    orb_level_floor, validate_action,
};
use crate::craft::sim::interpolate_stat_line;
use crate::craft::wallet::{WalletState, WalletValuationMode, canonicalize_currency_name};
use crate::craft::weights::{ALPHA_MID, WeightProvenance, WeightTable, normalize_base_bucket};
use crate::item_text::{clean_mod_line, clean_mod_multiline, first_signed_num, parse_range_avg};
use crate::price::economy::EconomySnapshot;
use crate::price::estimator::map_item_class_to_category;
use crate::price::model_v3::{
    V3EvalMode, V3Prediction, V3RawExtract, evaluate_v3_raw, evaluate_v3_raw_mode,
    extract_v3_from_clipboard,
};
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

    let mut category = if item.item_type.eq_ignore_ascii_case("Quarterstaff")
        || item.effective_tags.contains("warstaff")
    {
        "weapon.warstaff"
    } else {
        map_item_class_to_category(&item.item_class)
    };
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
    let tier_ranks: HashMap<&str, (u8, u8)> = precomputed_eligible
        .iter()
        .filter(|em| em.mod_entry.pool != ModPoolKind::Veiled)
        .map(|em| {
            (
                em.mod_entry.id.as_str(),
                (em.tier_rank, em.total_tiers_for_base),
            )
        })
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
                    (open_magic.len() == 1).then_some(open_magic[0]),
                    &item_pool_mods,
                    false,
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
                    (open_rare.len() == 1).then_some(open_rare[0]),
                    &item_pool_mods,
                    false,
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
                &tier_ranks,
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
                    (open_rare.len() == 1).then_some(open_rare[0]),
                    &item_pool_mods,
                    false,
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
                                item.open_prefixes,
                                item.open_suffixes,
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
                // Reuse already-built `item_pool_mods` and only score `ModPoolKind::Veiled` mods!
                let mut bone_pool: Vec<MarketMod<'_>> =
                    Vec::with_capacity(item_pool_mods.len() + 32);
                bone_pool.extend_from_slice(&item_pool_mods);
                for em in precomputed_eligible {
                    if em.mod_entry.pool == ModPoolKind::Veiled
                        && (em.mod_entry.group.is_empty()
                            || !existing_groups.contains(em.mod_entry.group.as_str()))
                    {
                        bone_pool.push(build_market_mod(em, weights, &item.item_type, base_bucket));
                    }
                }
                let bone_max_lvl = compute_group_max_levels(&bone_pool);
                let bone_only_side = if open_rare.len() == 1 {
                    Some(open_rare[0])
                } else {
                    None
                };
                let bone_strata = build_side_strata(
                    &base_ext,
                    None,
                    bone_only_side,
                    &bone_pool,
                    true,
                    live_div,
                    price_cap,
                );
                let (pres_name, anc_name) =
                    abyssal_bone_names_for_category(category, &item.item_type);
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
                        &bone_strata,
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
                    let rem_idx = whittle.target_indices[0];
                    let post_rem_ext = remove_mod_from_v3_extract(&base_ext, rem_mod);
                    let mut rem_existing = existing_groups.clone();
                    if !rem_mod.group.is_empty() {
                        rem_existing.remove(rem_mod.group.as_str());
                    }
                    let whittle_slots = chaos_add_possible_slots(item, rem_mod.slot);
                    if !whittle_slots.is_empty() {
                        let whittle_owned_elig;
                        let whittle_pool_mods: Vec<MarketMod<'_>> = if rem_mod.added_tags.is_empty()
                        {
                            let mut mods = item_pool_mods.clone();
                            if !rem_mod.group.is_empty()
                                && !rem_existing.contains(rem_mod.group.as_str())
                            {
                                for em in precomputed_eligible {
                                    if em.mod_entry.pool != ModPoolKind::Veiled
                                        && em.mod_entry.group == rem_mod.group
                                    {
                                        mods.push(build_market_mod(
                                            em,
                                            weights,
                                            &item.item_type,
                                            base_bucket,
                                        ));
                                    }
                                }
                            }
                            mods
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
                            let post_tag_refs: HashSet<&str> =
                                post_tags.iter().map(String::as_str).collect();
                            whittle_owned_elig = pool.eligible_mods_for_item(
                                &post_tag_refs,
                                ilvl,
                                pools,
                                None,
                                !is_jewel,
                            );
                            whittle_owned_elig
                                .iter()
                                .filter(|em| {
                                    em.mod_entry.group.is_empty()
                                        || !rem_existing.contains(em.mod_entry.group.as_str())
                                })
                                .map(|em| {
                                    build_market_mod(em, weights, &item.item_type, base_bucket)
                                })
                                .collect()
                        };
                        let whittle_max_lvl = compute_group_max_levels(&whittle_pool_mods);
                        let whittle_only_side = if whittle_slots.len() == 1 {
                            Some(whittle_slots[0])
                        } else {
                            None
                        };
                        let whittle_strata = build_side_strata(
                            &post_rem_ext,
                            None,
                            whittle_only_side,
                            &whittle_pool_mods,
                            false,
                            live_div,
                            price_cap,
                        );
                        if let Some(rec) = evaluate_stratified_single_roll(
                            "Chaos + Omen of Whittling",
                            &[("Chaos Orb", 1), ("Omen of Whittling", 1)],
                            &whittle_pool_mods,
                            &whittle_max_lvl,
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
            // Normal items: Transmute / Greater / Perfect Transmute (Normal -> Magic) using true
            // Magic affix caps (skipping `(0, 0)` Absent Amulets & respecting asymmetric bases)
            // and Orb of Alchemy (Normal -> Rare across `alchemy_affix_splits`).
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
                let magic_only_side = if magic_slots.len() == 1 {
                    Some(magic_slots[0])
                } else {
                    None
                };
                let magic_strata = build_side_strata(
                    &base_ext,
                    Some("Magic"),
                    magic_only_side,
                    &item_pool_mods,
                    false,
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
            }

            if validate_action(item, &CraftAction::Alchemy, *rules_cfg).legal {
                let rare_strata = build_side_strata(
                    &base_ext,
                    Some("Rare"),
                    None,
                    &item_pool_mods,
                    false,
                    live_div,
                    price_cap,
                );
                if let Some(rec) = evaluate_alchemy_profit(
                    &base_ext,
                    item,
                    &item_pool_mods,
                    &group_max_lvl,
                    &rare_strata,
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

    if ilvl > 0
        && ilvl < 60
        && !base_hint.worth_crafting
        && !has_high_tier_keeper
        && !(is_upgrade_or_side && ilvl >= 50)
        && (is_downgrade || big_loss || !has_high_tier_keeper)
    {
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

    if is_downgrade && big_loss && !has_high_tier_keeper && !base_hint.worth_crafting {
        return BuildCraftAssessment {
            worth: BuildCraftWorth::CautionLowBase,
            headline: format!("Large downgrade (iLv {ilvl}) — check before spending orbs"),
            detail: "This item starts far behind your equipped piece with no standout T1–T2 keepers. Only invest orbs if the base itself is valuable; otherwise save currency for a stronger starting piece."
                .to_string(),
        };
    }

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

#[derive(Clone, Copy)]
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

type GroupMaxLevels<'a> = HashMap<(ModPoolKind, &'a str, AffixSlot), u8>;

fn compute_group_max_levels<'a>(mods: &[MarketMod<'a>]) -> GroupMaxLevels<'a> {
    let mut map: GroupMaxLevels<'a> = HashMap::with_capacity(48);
    for mm in mods {
        let g = mm.em.mod_entry.group.as_str();
        if g.is_empty() {
            continue;
        }
        let e = map.entry((mm.em.mod_entry.pool, g, mm.slot)).or_insert(0);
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
    as_desecrated: bool,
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
            let sim_ext =
                apply_mod_to_v3_extract(base_ext, new_rarity, rep.em.mod_entry, as_desecrated);
            if let Some(pred) = evaluate_v3_raw_mode(&sim_ext, V3EvalMode::RawPointOnly) {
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
    group_max_lvl: &GroupMaxLevels<'_>,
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
                .get(&(mm.em.mod_entry.pool, mm.em.mod_entry.group.as_str(), mm.slot))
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
    group_max_lvl: &GroupMaxLevels<'_>,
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

/// Evaluates 2-mod Greater Exaltation rolls conservatively in log-Exalt space, honoring exact
/// remaining `(open_prefixes, open_suffixes)` side combinations (`1P+1S` -> `dist_p × dist_s`,
/// `2+P/1S` -> `0.25 PP + 0.75 PS`, `1P/2+S` -> `0.25 SS + 0.75 PS`, `2+P/2+S` -> `0.25/0.50/0.25`).
#[allow(clippy::too_many_arguments)]
fn evaluate_stratified_double_roll(
    action_label: &str,
    mats: &[(&str, u32)],
    mods: &[MarketMod<'_>],
    group_max_lvl: &GroupMaxLevels<'_>,
    strata: &SideStrata,
    open_prefixes: u8,
    open_suffixes: u8,
    floor: Option<u8>,
    current_price_ex: f64,
    price_cap: f64,
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    live_div: f64,
) -> Option<ProfitMoveRecommendation> {
    if open_prefixes.saturating_add(open_suffixes) < 2 {
        return None;
    }
    let (dist_p, prov_p, samp_p) = if open_prefixes > 0 {
        stratum_distribution_for_roll(mods, group_max_lvl, strata, &[AffixSlot::Prefix], floor)
    } else {
        (Vec::new(), WeightProvenance::Deterministic, None)
    };
    let (dist_s, prov_s, samp_s) = if open_suffixes > 0 {
        stratum_distribution_for_roll(mods, group_max_lvl, strata, &[AffixSlot::Suffix], floor)
    } else {
        (Vec::new(), WeightProvenance::Deterministic, None)
    };
    let has_p = !dist_p.is_empty();
    let has_s = !dist_s.is_empty();
    if !has_p && !has_s {
        return None;
    }

    let (cost_ex, cost_label, owned_all, missing_mats) =
        resolve_mats_cost(mats, wallet, economy, live_div)?;

    // Exact PoE 2 side-pair weights `(w_pp, w_ps, w_ss)` after Roll 1 + Roll 2!
    let (mut w_pp, mut w_ps, mut w_ss) = match (open_prefixes, open_suffixes) {
        (p, s) if p >= 2 && s >= 2 => (0.25, 0.50, 0.25),
        (1, 1) => (0.0, 1.0, 0.0),
        (p, 1) if p >= 2 => (0.25, 0.75, 0.0),
        (1, s) if s >= 2 => (0.0, 0.75, 0.25),
        (p, 0) if p >= 2 => (1.0, 0.0, 0.0),
        (0, s) if s >= 2 => (0.0, 0.0, 1.0),
        _ => return None,
    };
    if !has_p {
        w_pp = 0.0;
        w_ps = 0.0;
    }
    if !has_s {
        w_ss = 0.0;
        w_ps = 0.0;
    }
    let w_tot = w_pp + w_ps + w_ss;
    if w_tot <= 0.0 {
        return None;
    }
    w_pp /= w_tot;
    w_ps /= w_tot;
    w_ss /= w_tot;

    let mut dist2: Vec<(f64, f64)> = Vec::with_capacity(48);
    let mut push_pair_dist = |pair_w: f64, d_a: &[(f64, f64)], d_b: &[(f64, f64)]| {
        if pair_w <= 0.0 {
            return;
        }
        for &(p1, px1) in d_a {
            let d1 = (px1 / current_price_ex).max(0.05).ln();
            for &(p2, px2) in d_b {
                let d2 = (px2 / current_price_ex).max(0.05).ln();
                let d_hi = d1.max(d2);
                let d_lo = d1.min(d2);
                let combined = (current_price_ex * (d_hi + 0.85 * d_lo).clamp(-6.0, 6.0).exp())
                    .clamp(0.01, price_cap);
                dist2.push((pair_w * p1 * p2, combined));
            }
        }
    };
    push_pair_dist(w_pp, &dist_p, &dist_p);
    push_pair_dist(w_ps, &dist_p, &dist_s);
    push_pair_dist(w_ss, &dist_s, &dist_s);

    let prov = match (w_pp + w_ps > 0.0, w_ss + w_ps > 0.0) {
        (true, true) => prov_p.combine(prov_s),
        (true, false) => prov_p,
        (false, true) => prov_s,
        (false, false) => WeightProvenance::Deterministic,
    };
    let top_sample = match (
        (w_pp + w_ps > 0.0).then_some(samp_p).flatten(),
        (w_ss + w_ps > 0.0).then_some(samp_s).flatten(),
    ) {
        (Some(sp), Some(ss)) => {
            let max_p = dist_p.iter().map(|(_, x)| *x).fold(0.0, f64::max);
            let max_s = dist_s.iter().map(|(_, x)| *x).fold(0.0, f64::max);
            if max_p >= max_s { Some(sp) } else { Some(ss) }
        }
        (a, b) => a.or(b),
    };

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

/// Evaluates `Orb of Alchemy` across all legal `alchemy_affix_splits(rare_p, rare_s)` using
/// marginal log-deltas anchored to the blank Rare baseline (so Normal -> Rare rarity uplift
/// is counted exactly once, never multiplied across every mod!).
#[allow(clippy::too_many_arguments)]
fn evaluate_alchemy_profit(
    base_ext: &V3RawExtract,
    item: &CraftItemState,
    mods: &[MarketMod<'_>],
    group_max_lvl: &GroupMaxLevels<'_>,
    rare_strata: &SideStrata,
    current_price_ex: f64,
    price_cap: f64,
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    live_div: f64,
) -> Option<ProfitMoveRecommendation> {
    let rare_p = if item.rare_max_prefixes > 0 || item.rare_max_suffixes > 0 {
        item.rare_max_prefixes
    } else {
        item.max_prefixes
    };
    let rare_s = if item.rare_max_prefixes > 0 || item.rare_max_suffixes > 0 {
        item.rare_max_suffixes
    } else {
        item.max_suffixes
    };
    let splits = alchemy_affix_splits(rare_p, rare_s);
    if splits.is_empty() {
        return None;
    }

    let (dist_p, prov_p, samp_p) =
        stratum_distribution_for_roll(mods, group_max_lvl, rare_strata, &[AffixSlot::Prefix], None);
    let (dist_s, prov_s, samp_s) =
        stratum_distribution_for_roll(mods, group_max_lvl, rare_strata, &[AffixSlot::Suffix], None);
    if dist_p.is_empty() && dist_s.is_empty() {
        return None;
    }
    let (cost_ex, cost_label, owned_all, missing_mats) =
        resolve_mats_cost(&[("Orb of Alchemy", 1)], wallet, economy, live_div)?;

    // Measure each mod's marginal log-uplift against the blank Rare baseline so the
    // Normal -> Rare rarity transition is applied ONCE instead of once per mod!
    let mut rare_base_ext = base_ext.clone();
    rare_base_ext.rarity = "Rare".to_string();
    let rare_base_price = evaluate_v3_raw_mode(&rare_base_ext, V3EvalMode::RawPointOnly)
        .map(|p| v3_pred_to_ex(p, live_div).0)
        .filter(|&x| x.is_finite() && x > 0.0)
        .unwrap_or(current_price_ex)
        .min(price_cap);

    let p_deltas: Vec<(f64, f64)> = dist_p
        .iter()
        .map(|&(p, px)| (p, (px / rare_base_price).max(0.05).ln()))
        .collect();
    let s_deltas: Vec<(f64, f64)> = dist_s
        .iter()
        .map(|&(p, px)| (p, (px / rare_base_price).max(0.05).ln()))
        .collect();

    const DAMP: [f64; 4] = [1.0, 0.85, 0.72, 0.60];
    let mut dist_all: Vec<(f64, f64)> = Vec::with_capacity(256);
    let mut active_splits = 0usize;
    for &(np, ns) in &splits {
        if (np > 0 && p_deltas.is_empty()) || (ns > 0 && s_deltas.is_empty()) {
            continue;
        }
        active_splits += 1;
    }
    if active_splits == 0 {
        return None;
    }
    let split_w = 1.0 / (active_splits as f64);

    for &(np, ns) in &splits {
        if (np > 0 && p_deltas.is_empty()) || (ns > 0 && s_deltas.is_empty()) {
            continue;
        }
        let m_tot = ((np + ns) as usize).min(4);
        if m_tot == 0 {
            continue;
        }
        // Enumerate up to 4^4 = 256 stratum tuples for this `(np, ns)` split.
        let mut states: Vec<(f64, [f64; 4], usize)> = vec![(split_w, [0.0; 4], 0)];
        for _ in 0..np.min(4) {
            let mut next = Vec::with_capacity(states.len() * p_deltas.len());
            for &(prob, ds, len) in &states {
                for &(dp, dl) in &p_deltas {
                    let mut nds = ds;
                    nds[len] = dl;
                    next.push((prob * dp, nds, len + 1));
                }
            }
            states = next;
        }
        for _ in 0..ns.min(4) {
            let mut next = Vec::with_capacity(states.len() * s_deltas.len());
            for &(prob, ds, len) in &states {
                if len >= 4 {
                    continue;
                }
                for &(dp, dl) in &s_deltas {
                    let mut nds = ds;
                    nds[len] = dl;
                    next.push((prob * dp, nds, len + 1));
                }
            }
            states = next;
        }
        for (prob, mut ds, len) in states {
            let slice = &mut ds[..len];
            slice.sort_by(|a, b| b.total_cmp(a));
            let sum_d: f64 = slice
                .iter()
                .enumerate()
                .map(|(i, &d)| DAMP[i] * d)
                .sum();
            let px = (rare_base_price * sum_d.clamp(-6.0, 6.0).exp()).clamp(0.01, price_cap);
            dist_all.push((prob, px));
        }
    }
    if dist_all.is_empty() {
        return None;
    }

    let prov = match (!dist_p.is_empty(), !dist_s.is_empty()) {
        (true, true) => prov_p.combine(prov_s),
        (true, false) => prov_p,
        (false, true) => prov_s,
        (false, false) => WeightProvenance::Deterministic,
    };
    let top_sample = match (samp_p, samp_s) {
        (Some(sp), Some(ss)) => {
            let max_p = dist_p.iter().map(|(_, x)| *x).fold(0.0, f64::max);
            let max_s = dist_s.iter().map(|(_, x)| *x).fold(0.0, f64::max);
            if max_p >= max_s { Some(sp) } else { Some(ss) }
        }
        (a, b) => a.or(b),
    };

    let exp_post: f64 = dist_all.iter().map(|(p, px)| p * px).sum();
    let profit_prob: f64 = dist_all
        .iter()
        .filter(|(_, px)| *px - current_price_ex - cost_ex > 0.0)
        .map(|(p, _)| *p)
        .sum::<f64>()
        .clamp(0.0, 1.0);
    let upside = weighted_quantile_price(&dist_all, 0.90).max(exp_post);
    let gain = exp_post - current_price_ex;
    let net_profit = gain - cost_ex;
    let verdict = classify_profit_verdict(net_profit, profit_prob, current_price_ex, cost_ex);
    let total_mods = 4u8.min(rare_p.saturating_add(rare_s));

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
        action_label: "Orb of Alchemy".to_string(),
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
        risk_note: format!("Upgrades Normal base to {total_mods}-mod Rare"),
        provenance: prov,
    })
}

/// Evaluates Abyssal Bone best-of-`choices` unveil (`choices = 3`) using exact per-side order
/// statistics `P(max_of_k = x_i) = F(i)^k - F(i-1)^k` (computed separately on Prefix and Suffix
/// and blended 50/50 when both sides are open!).
#[allow(clippy::too_many_arguments)]
fn evaluate_unveil_bone_profit(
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

    let (dist_p, prov_p, samp_p) = if allowed_slots.contains(&AffixSlot::Prefix) {
        stratum_distribution_for_roll(mods, group_max_lvl, strata, &[AffixSlot::Prefix], floor)
    } else {
        (Vec::new(), WeightProvenance::Deterministic, None)
    };
    let (dist_s, prov_s, samp_s) = if allowed_slots.contains(&AffixSlot::Suffix) {
        stratum_distribution_for_roll(mods, group_max_lvl, strata, &[AffixSlot::Suffix], floor)
    } else {
        (Vec::new(), WeightProvenance::Deterministic, None)
    };
    let has_p = !dist_p.is_empty();
    let has_s = !dist_s.is_empty();
    if !has_p && !has_s {
        return None;
    }

    let (cost_ex, cost_label, owned_all, missing_mats) =
        resolve_mats_cost(mats, wallet, economy, live_div)?;

    let (max_dist, prov, top_sample) = match (has_p, has_s) {
        (true, true) => {
            let max_p_px = dist_p.iter().map(|(_, x)| *x).fold(0.0, f64::max);
            let max_s_px = dist_s.iter().map(|(_, x)| *x).fold(0.0, f64::max);
            let mp = max_of_k(dist_p);
            let ms = max_of_k(dist_s);
            let mut blended = Vec::with_capacity(mp.len() + ms.len());
            for (p, px) in mp {
                blended.push((0.5 * p, px));
            }
            for (p, px) in ms {
                blended.push((0.5 * p, px));
            }
            let best_samp = if max_p_px >= max_s_px {
                samp_p.or(samp_s)
            } else {
                samp_s.or(samp_p)
            };
            (blended, prov_p.combine(prov_s), best_samp)
        }
        (true, false) => (max_of_k(dist_p), prov_p, samp_p),
        (false, true) => (max_of_k(dist_s), prov_s, samp_s),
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

/// Evaluates top market-demand Magic Essences using 100% exact `v3` post-craft simulation.
#[allow(clippy::too_many_arguments)]
fn evaluate_magic_essences_profit(
    base_ext: &V3RawExtract,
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
    let mut greater_cands: Vec<(f64, &crate::craft::data::CraftEssence, Vec<&CraftMod>, AffixSlot)> =
        Vec::new();
    #[allow(clippy::type_complexity)]
    let mut normal_cands: Vec<(f64, &crate::craft::data::CraftEssence, Vec<&CraftMod>, AffixSlot)> =
        Vec::new();
    #[allow(clippy::type_complexity)]
    let mut lesser_cands: Vec<(f64, &crate::craft::data::CraftEssence, Vec<&CraftMod>, AffixSlot)> =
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
        for cm in &cand_mods {
            let sim_ext = apply_mod_to_v3_extract(base_ext, Some("Rare"), cm, false);
            if let Some(pred) = evaluate_v3_raw(&sim_ext) {
                let (fair_post, _, q75_post) = v3_pred_to_ex(pred, live_div);
                if fair_post.is_finite() && fair_post > 0.0 {
                    let px = fair_post.min(price_cap);
                    let up = q75_post.min(price_cap).max(px);
                    if up > max_upside {
                        max_upside = up;
                    }
                    post_prices.push((1.0, px));
                }
            }
        }
        if post_prices.is_empty() {
            continue;
        }
        let n_out = post_prices.len() as f64;
        let post_ex: f64 = post_prices.iter().map(|(_, px)| *px).sum::<f64>() / n_out;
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

    #[allow(clippy::type_complexity)]
    let mut shortlist: Vec<(f64, &crate::craft::data::CraftEssence, Vec<&CraftMod>, AffixSlot)> =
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
                universal_mod_score(&g_low, &s_low, &item.item_type, base_bucket)
            })
            .sum::<f64>()
            / (cand_mods.len() as f64);
        let (unit_ex, _) =
            price_canon_material_ex(&canonicalize_currency_name(&ess.name), economy);
        shortlist.push((avg_mkt / unit_ex.max(1.0), ess, cand_mods, slot));
    }

    shortlist.sort_by(|a, b| b.0.total_cmp(&a.0));
    shortlist.truncate(3);

    // Precompute `base_ext` with each removable mod stripped (<= 6 items), preserving slot for
    // exact full-side removal filtering!
    let stripped_exts: Vec<(AffixSlot, V3RawExtract)> = removable
        .iter()
        .map(|rm| (rm.slot, remove_mod_from_v3_extract(base_ext, rm)))
        .collect();

    let mut recs: Vec<ProfitMoveRecommendation> = Vec::new();
    for (_, ess, cand_mods, target_slot) in shortlist {
        let target_full = match target_slot {
            AffixSlot::Prefix => item.open_prefixes == 0,
            AffixSlot::Suffix => item.open_suffixes == 0,
            _ => false,
        };
        let applicable_exts: Vec<&V3RawExtract> = stripped_exts
            .iter()
            .filter(|(rm_slot, _)| !target_full || *rm_slot == target_slot)
            .map(|(_, ext)| ext)
            .collect();
        if applicable_exts.is_empty() {
            continue;
        }

        let Some((cost_ex, cost_label, owned_all, missing_mats)) =
            resolve_mats_cost(&[(ess.name.as_str(), 1)], wallet, economy, live_div)
        else {
            continue;
        };

        let n_total = applicable_exts.len() * cand_mods.len();
        let mut outcomes: Vec<(f64, f64)> = Vec::with_capacity(n_total);
        let p_each = 1.0 / (n_total as f64);
        for s_ext in &applicable_exts {
            for cm in &cand_mods {
                let sim = apply_mod_to_v3_extract(s_ext, None, cm, false);
                if let Some(pred) = evaluate_v3_raw_mode(&sim, V3EvalMode::RawPointOnly) {
                    let (fair, _, _) = v3_pred_to_ex(pred, live_div);
                    if fair.is_finite() && fair > 0.0 {
                        outcomes.push((p_each, fair.min(price_cap)));
                    }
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
        let rem_desc = if target_full {
            format!("removes 1 random {}", target_slot.short_label())
        } else {
            "removes 1 random mod".to_string()
        };
        let summary = format!(
            "Guarantees {stat_line} ({rem_desc}): est. {} → {} ({} val, -{} cost = {} net)",
            format_ex_compact(current_price_ex, live_div),
            format_ex_compact(exp_post, live_div),
            format_signed_ex(gain, live_div),
            format_ex_compact(cost_ex, live_div),
            format_signed_ex(net_profit, live_div),
        );
        let risk_note = if target_full {
            format!(
                "Risky — removes 1 random non-fractured {} (1-in-{})",
                target_slot.short_label(),
                applicable_exts.len()
            )
        } else {
            format!(
                "Risky — removes 1 random non-fractured mod (1-in-{})",
                applicable_exts.len()
            )
        };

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
            risk_note,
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
    let mut wallet_gate_cost = 0.0f64;
    let mut market_cost_ex = 0.0f64;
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
            // Market-profit EV ALWAYS uses opportunity cost (`qty * unit_ex`) even under `OwnedFree`!
            market_cost_ex += (qty as f64) * unit_ex;
            let paid_units = match wallet.valuation {
                WalletValuationMode::OpportunityCost => qty,
                WalletValuationMode::OwnedFree => qty.saturating_sub(have.min(qty)),
            };
            wallet_gate_cost += (paid_units as f64) * unit_ex;
        }
    }

    if !market_cost_ex.is_finite()
        || !wallet_gate_cost.is_finite()
        || !wallet.permits_action(owned_all, wallet_gate_cost)
    {
        return None;
    }
    missing_mats.sort();
    let cost_label = format_cost_label(market_cost_ex, live_div, owned_all, all_live);
    Some((market_cost_ex, cost_label, owned_all, missing_mats))
}

#[derive(Clone, Copy)]
enum LocalPctKind {
    Armour,
    Evasion,
    EnergyShield,
    Block,
    PhysDmg,
    AttackSpeed,
    CritChance,
    Spirit,
}

#[inline]
fn is_non_local_mod_line(low: &str) -> bool {
    low.contains("minion")
        || low.contains("allies")
        || low.contains("ally")
        || low.contains("presence")
        || low.contains("companion")
        || low.contains("totem")
}

fn line_matches_local_pct(low: &str, kind: LocalPctKind) -> bool {
    if is_non_local_mod_line(low) {
        return false;
    }
    match kind {
        LocalPctKind::Armour => low.contains("increased armour"),
        LocalPctKind::Evasion => {
            low.contains("increased evasion")
                || (low.contains("increased armour") && low.contains("evasion"))
        }
        LocalPctKind::EnergyShield => {
            !low.contains("maximum energy shield")
                && !low.contains("recharge")
                && (low.contains("increased energy shield")
                    || (low.contains("increased armour") && low.contains("energy shield"))
                    || (low.contains("increased evasion") && low.contains("energy shield")))
        }
        LocalPctKind::Block => {
            low.contains("increased block chance") || low.contains("increased chance to block")
        }
        LocalPctKind::PhysDmg => low.contains("increased physical damage"),
        LocalPctKind::AttackSpeed => low.contains("increased attack speed"),
        LocalPctKind::CritChance => {
            low.contains("increased critical hit chance")
                && !low.contains("for spells")
                && !low.contains("for attacks")
                && !low.contains("against ")
                && !low.contains("with ")
        }
        LocalPctKind::Spirit => low.contains("increased spirit") && !low.contains("reservation"),
    }
}

fn sum_existing_pct(ext: &V3RawExtract, kind: LocalPctKind) -> f64 {
    let mut sum = 0.0;
    for list in [
        &ext.pure_exp_mods,
        &ext.frac_mods,
        &ext.desec_mods,
        &ext.rune_mods,
    ] {
        for m in list {
            let cleaned = clean_mod_line(m);
            let low = cleaned.to_ascii_lowercase();
            if line_matches_local_pct(&low, kind)
                && let Some(v) = first_signed_num(&cleaned)
                && v > 0.0
            {
                sum += v;
            }
        }
    }
    sum
}

fn apply_mod_to_v3_extract(
    base_ext: &V3RawExtract,
    new_rarity: Option<&str>,
    cm: &CraftMod,
    as_desecrated: bool,
) -> V3RawExtract {
    let mut ext = base_ext.clone();
    if let Some(r) = new_rarity {
        ext.rarity = r.to_string();
    }
    if as_desecrated {
        ext.desecrated = true;
    }
    let is_weapon = ext.category.starts_with("weapon.");
    let is_sceptre = ext.category == "weapon.sceptre";
    let is_armour = ext.category.starts_with("armour.");
    let is_shield = ext.category == "armour.shield" || ext.category == "armour.buckler";

    // Compute existing local % bonuses across ALL local mod pools (explicit, fractured,
    // desecrated, runes) before adding so header adjustments never double-count.
    let mut existing_local_phys_pct = if is_weapon {
        sum_existing_pct(&ext, LocalPctKind::PhysDmg)
    } else {
        0.0
    };
    let mut existing_local_aps_pct = if is_weapon {
        sum_existing_pct(&ext, LocalPctKind::AttackSpeed)
    } else {
        0.0
    };
    let mut existing_local_crit_pct = if is_weapon {
        sum_existing_pct(&ext, LocalPctKind::CritChance)
    } else {
        0.0
    };
    let mut existing_local_spirit_pct = if is_sceptre {
        sum_existing_pct(&ext, LocalPctKind::Spirit)
    } else {
        0.0
    };
    let mut existing_local_ar_pct = if is_armour {
        sum_existing_pct(&ext, LocalPctKind::Armour)
    } else {
        0.0
    };
    let mut existing_local_ev_pct = if is_armour {
        sum_existing_pct(&ext, LocalPctKind::Evasion)
    } else {
        0.0
    };
    let mut existing_local_es_pct = if is_armour {
        sum_existing_pct(&ext, LocalPctKind::EnergyShield)
    } else {
        0.0
    };
    let mut existing_local_block_pct = if is_shield {
        sum_existing_pct(&ext, LocalPctKind::Block)
    } else {
        0.0
    };

    for stat in &cm.stats {
        let line = interpolate_stat_line(stat, 0.5);
        let low = line.to_ascii_lowercase();
        if !is_non_local_mod_line(&low) {
            if is_armour {
                if let Some(v) = first_signed_num(&line)
                    && v > 0.0
                {
                    if low.contains("to armour") && !low.contains("increased") {
                        ext.armour += v * (1.0 + existing_local_ar_pct / 100.0);
                    } else if low.contains("to evasion") && !low.contains("increased") {
                        ext.evasion += v * (1.0 + existing_local_ev_pct / 100.0);
                    } else if low.contains("to maximum energy shield") && !low.contains("increased")
                    {
                        ext.prop_es += v * (1.0 + existing_local_es_pct / 100.0);
                    } else if is_shield
                        && (low.contains("to block chance") || low.contains("to chance to block"))
                        && !low.contains("increased")
                    {
                        ext.block += v * (1.0 + existing_local_block_pct / 100.0);
                    } else if is_shield && line_matches_local_pct(&low, LocalPctKind::Block) {
                        let br = (1.0 + (existing_local_block_pct + v) / 100.0)
                            / (1.0 + existing_local_block_pct / 100.0);
                        ext.block *= br;
                        existing_local_block_pct += v;
                    } else if line_matches_local_pct(&low, LocalPctKind::Armour)
                        || line_matches_local_pct(&low, LocalPctKind::Evasion)
                        || line_matches_local_pct(&low, LocalPctKind::EnergyShield)
                    {
                        if line_matches_local_pct(&low, LocalPctKind::Armour) {
                            let ratio = (1.0 + (existing_local_ar_pct + v) / 100.0)
                                / (1.0 + existing_local_ar_pct / 100.0);
                            ext.armour *= ratio;
                            existing_local_ar_pct += v;
                        }
                        if line_matches_local_pct(&low, LocalPctKind::Evasion) {
                            let er = (1.0 + (existing_local_ev_pct + v) / 100.0)
                                / (1.0 + existing_local_ev_pct / 100.0);
                            ext.evasion *= er;
                            existing_local_ev_pct += v;
                        }
                        if line_matches_local_pct(&low, LocalPctKind::EnergyShield) {
                            let sr = (1.0 + (existing_local_es_pct + v) / 100.0)
                                / (1.0 + existing_local_es_pct / 100.0);
                            ext.prop_es *= sr;
                            existing_local_es_pct += v;
                        }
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
                } else if let Some(v) = first_signed_num(&line)
                    && v > 0.0
                {
                    if line_matches_local_pct(&low, LocalPctKind::PhysDmg) {
                        let ratio = (1.0 + (existing_local_phys_pct + v) / 100.0)
                            / (1.0 + existing_local_phys_pct / 100.0);
                        ext.phys_avg *= ratio;
                        existing_local_phys_pct += v;
                    } else if line_matches_local_pct(&low, LocalPctKind::AttackSpeed) {
                        let ratio = (1.0 + (existing_local_aps_pct + v) / 100.0)
                            / (1.0 + existing_local_aps_pct / 100.0);
                        ext.aps *= ratio;
                        existing_local_aps_pct += v;
                    } else if low.contains("to critical hit chance")
                        && !low.contains("increased")
                        && !low.contains("for spells")
                    {
                        ext.crit_base += v * (1.0 + existing_local_crit_pct / 100.0);
                    } else if line_matches_local_pct(&low, LocalPctKind::CritChance) {
                        let ratio = (1.0 + (existing_local_crit_pct + v) / 100.0)
                            / (1.0 + existing_local_crit_pct / 100.0);
                        ext.crit_base *= ratio;
                        existing_local_crit_pct += v;
                    } else if is_sceptre
                        && low.contains("to spirit")
                        && !low.contains("increased")
                    {
                        ext.prop_spirit += v * (1.0 + existing_local_spirit_pct / 100.0);
                    } else if is_sceptre && line_matches_local_pct(&low, LocalPctKind::Spirit) {
                        let ratio = (1.0 + (existing_local_spirit_pct + v) / 100.0)
                            / (1.0 + existing_local_spirit_pct / 100.0);
                        ext.prop_spirit *= ratio;
                        existing_local_spirit_pct += v;
                    }
                }
            }
        }
        if as_desecrated {
            ext.desec_mods.push(line);
        } else {
            ext.pure_exp_mods.push(line);
        }
    }

    ext
}

fn normalize_mod_for_match(raw: &str) -> String {
    clean_mod_multiline(&clean_mod_line(raw)).to_ascii_lowercase()
}

fn remove_mod_from_v3_extract(base_ext: &V3RawExtract, rem: &ResolvedCraftMod) -> V3RawExtract {
    let mut ext = base_ext.clone();
    let targets: Vec<String> = rem
        .line
        .split(" / ")
        .flat_map(str::lines)
        .map(normalize_mod_for_match)
        .filter(|s| !s.is_empty())
        .collect();
    if targets.is_empty() {
        return ext;
    }

    let is_weapon = ext.category.starts_with("weapon.");
    let is_sceptre = ext.category == "weapon.sceptre";
    let is_armour = ext.category.starts_with("armour.");
    let is_shield = ext.category == "armour.shield" || ext.category == "armour.buckler";

    // Snapshot pre-removal local % totals so header inversion uses exact pre-removal denominators.
    let mut cur_phys_pct = if is_weapon {
        sum_existing_pct(&ext, LocalPctKind::PhysDmg)
    } else {
        0.0
    };
    let mut cur_aps_pct = if is_weapon {
        sum_existing_pct(&ext, LocalPctKind::AttackSpeed)
    } else {
        0.0
    };
    let mut cur_crit_pct = if is_weapon {
        sum_existing_pct(&ext, LocalPctKind::CritChance)
    } else {
        0.0
    };
    let mut cur_spirit_pct = if is_sceptre {
        sum_existing_pct(&ext, LocalPctKind::Spirit)
    } else {
        0.0
    };
    let mut cur_ar_pct = if is_armour {
        sum_existing_pct(&ext, LocalPctKind::Armour)
    } else {
        0.0
    };
    let mut cur_ev_pct = if is_armour {
        sum_existing_pct(&ext, LocalPctKind::Evasion)
    } else {
        0.0
    };
    let mut cur_es_pct = if is_armour {
        sum_existing_pct(&ext, LocalPctKind::EnergyShield)
    } else {
        0.0
    };
    let mut cur_block_pct = if is_shield {
        sum_existing_pct(&ext, LocalPctKind::Block)
    } else {
        0.0
    };

    let mut removed_cleaned: Vec<String> = Vec::with_capacity(targets.len());
    for t in &targets {
        let mut found_line: Option<String> = None;
        if rem.is_desecrated {
            if let Some(pos) = ext
                .desec_mods
                .iter()
                .position(|m| normalize_mod_for_match(m) == *t)
            {
                found_line = Some(ext.desec_mods.remove(pos));
            } else if let Some(pos) = ext
                .pure_exp_mods
                .iter()
                .position(|m| normalize_mod_for_match(m) == *t)
            {
                found_line = Some(ext.pure_exp_mods.remove(pos));
            }
        } else if let Some(pos) = ext
            .pure_exp_mods
            .iter()
            .position(|m| normalize_mod_for_match(m) == *t)
        {
            found_line = Some(ext.pure_exp_mods.remove(pos));
        } else if let Some(pos) = ext
            .desec_mods
            .iter()
            .position(|m| normalize_mod_for_match(m) == *t)
        {
            found_line = Some(ext.desec_mods.remove(pos));
        }
        if let Some(raw_line) = found_line {
            removed_cleaned.push(clean_mod_line(&raw_line));
        }
    }

    if ext.desec_mods.is_empty() {
        ext.desecrated = false;
    }

    // Invert local % modifiers FIRST, then flat additions, so hybrid `(base + flat) * (1 + pct)`
    // headers invert algebraically cleanly!
    for line in &removed_cleaned {
        let low = line.to_ascii_lowercase();
        if is_non_local_mod_line(&low) {
            continue;
        }
        let Some(v) = first_signed_num(line).filter(|&x| x > 0.0) else {
            continue;
        };
        if is_armour {
            if is_shield && line_matches_local_pct(&low, LocalPctKind::Block) {
                let next_pct = (cur_block_pct - v).max(0.0);
                ext.block *= (1.0 + next_pct / 100.0) / (1.0 + cur_block_pct / 100.0);
                cur_block_pct = next_pct;
            }
            if line_matches_local_pct(&low, LocalPctKind::Armour) {
                let next_pct = (cur_ar_pct - v).max(0.0);
                ext.armour *= (1.0 + next_pct / 100.0) / (1.0 + cur_ar_pct / 100.0);
                cur_ar_pct = next_pct;
            }
            if line_matches_local_pct(&low, LocalPctKind::Evasion) {
                let next_pct = (cur_ev_pct - v).max(0.0);
                ext.evasion *= (1.0 + next_pct / 100.0) / (1.0 + cur_ev_pct / 100.0);
                cur_ev_pct = next_pct;
            }
            if line_matches_local_pct(&low, LocalPctKind::EnergyShield) {
                let next_pct = (cur_es_pct - v).max(0.0);
                ext.prop_es *= (1.0 + next_pct / 100.0) / (1.0 + cur_es_pct / 100.0);
                cur_es_pct = next_pct;
            }
        } else if is_weapon {
            if line_matches_local_pct(&low, LocalPctKind::PhysDmg) {
                let next_pct = (cur_phys_pct - v).max(0.0);
                ext.phys_avg *= (1.0 + next_pct / 100.0) / (1.0 + cur_phys_pct / 100.0);
                cur_phys_pct = next_pct;
            } else if line_matches_local_pct(&low, LocalPctKind::AttackSpeed) {
                let next_pct = (cur_aps_pct - v).max(0.0);
                ext.aps *= (1.0 + next_pct / 100.0) / (1.0 + cur_aps_pct / 100.0);
                cur_aps_pct = next_pct;
            } else if line_matches_local_pct(&low, LocalPctKind::CritChance) {
                let next_pct = (cur_crit_pct - v).max(0.0);
                ext.crit_base *= (1.0 + next_pct / 100.0) / (1.0 + cur_crit_pct / 100.0);
                cur_crit_pct = next_pct;
            } else if is_sceptre && line_matches_local_pct(&low, LocalPctKind::Spirit) {
                let next_pct = (cur_spirit_pct - v).max(0.0);
                ext.prop_spirit *= (1.0 + next_pct / 100.0) / (1.0 + cur_spirit_pct / 100.0);
                cur_spirit_pct = next_pct;
            }
        }
    }

    for line in &removed_cleaned {
        let low = line.to_ascii_lowercase();
        if is_non_local_mod_line(&low) {
            continue;
        }
        if is_armour {
            if let Some(v) = first_signed_num(line)
                && v > 0.0
            {
                if low.contains("to armour") && !low.contains("increased") {
                    ext.armour = (ext.armour - v * (1.0 + cur_ar_pct / 100.0)).max(0.0);
                } else if low.contains("to evasion") && !low.contains("increased") {
                    ext.evasion = (ext.evasion - v * (1.0 + cur_ev_pct / 100.0)).max(0.0);
                } else if low.contains("to maximum energy shield") && !low.contains("increased") {
                    ext.prop_es = (ext.prop_es - v * (1.0 + cur_es_pct / 100.0)).max(0.0);
                } else if is_shield
                    && (low.contains("to block chance") || low.contains("to chance to block"))
                    && !low.contains("increased")
                {
                    ext.block = (ext.block - v * (1.0 + cur_block_pct / 100.0)).max(0.0);
                }
            }
        } else if is_weapon {
            if low.starts_with("adds ") && low.contains("physical damage") {
                ext.phys_avg = (ext.phys_avg
                    - parse_range_avg(line) * (1.0 + cur_phys_pct / 100.0))
                .max(0.0);
            } else if low.starts_with("adds ")
                && (low.contains("fire damage")
                    || low.contains("cold damage")
                    || low.contains("lightning damage"))
            {
                ext.ele_avg = (ext.ele_avg - parse_range_avg(line)).max(0.0);
            } else if low.starts_with("adds ") && low.contains("chaos damage") {
                ext.chaos_avg = (ext.chaos_avg - parse_range_avg(line)).max(0.0);
            } else if let Some(v) = first_signed_num(line)
                && v > 0.0
            {
                if low.contains("to critical hit chance")
                    && !low.contains("increased")
                    && !low.contains("for spells")
                {
                    ext.crit_base =
                        (ext.crit_base - v * (1.0 + cur_crit_pct / 100.0)).max(0.0);
                } else if is_sceptre
                    && low.contains("to spirit")
                    && !low.contains("increased")
                {
                    ext.prop_spirit =
                        (ext.prop_spirit - v * (1.0 + cur_spirit_pct / 100.0)).max(0.0);
                }
            }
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

fn abyssal_bone_names_for_category(category: &str, item_type: &str) -> (&'static str, &'static str) {
    if category.starts_with("accessory.") {
        ("Preserved Collarbone", "Ancient Collarbone")
    } else if category == "armour.quiver" || item_type.eq_ignore_ascii_case("Quiver") {
        ("Preserved Jawbone", "Ancient Jawbone")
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

    #[test]
    fn r03_02_r03_04_r03_14_r03_15_r03_24_profit_p1_regressions() {
        // 1. R03-02: Quiver maps to Jawbone (NOT Rib!)
        assert_eq!(
            abyssal_bone_names_for_category("armour.quiver", "Quiver"),
            ("Preserved Jawbone", "Ancient Jawbone")
        );
        assert_eq!(
            abyssal_bone_names_for_category("armour.chest", "Body Armour"),
            ("Preserved Rib", "Ancient Rib")
        );

        // 2. R03-14 + R03-04: Hybrid armour defence, Sceptre Spirit, Shield Block,
        //    non-local weapon exclusion, Desecrated removal, and Alt+Ctrl+C range-stripped inversion!
        let mut ar_ext = V3RawExtract {
            category: "armour.chest".into(),
            armour: 200.0, // base 100 * (1 + 100%)
            evasion: 200.0, // base 100 * (1 + 100%)
            frac_mods: vec!["100% increased Armour and Evasion".into()],
            ..Default::default()
        };
        assert!((sum_existing_pct(&ar_ext, LocalPctKind::Armour) - 100.0).abs() < 1e-6);
        assert!((sum_existing_pct(&ar_ext, LocalPctKind::Evasion) - 100.0).abs() < 1e-6);
        let hybrid_cm = CraftMod {
            id: "Hyb50".into(),
            pool: ModPoolKind::Item,
            affix: "Prefix".into(),
            name: "Hyb".into(),
            group: "LocalArmourAndEvasion".into(),
            level: 50,
            stats: vec!["50% increased Armour and Evasion".into()],
            weight_keys: vec![],
            weight_vals: vec![],
            mod_tags: vec![],
            added_tags: vec![],
            trade_hashes: vec![],
        };
        let after_add = apply_mod_to_v3_extract(&ar_ext, None, &hybrid_cm, true);
        assert!(after_add.desecrated);
        assert_eq!(after_add.desec_mods.len(), 1);
        assert!((after_add.armour - 250.0).abs() < 1e-6);
        assert!((after_add.evasion - 250.0).abs() < 1e-6);
        // Simulate Alt+Ctrl+C range-annotated removal of the Desecrated mod!
        let rem_rcm = ResolvedCraftMod {
            index: 0,
            mod_id: Some("Hyb50".into()),
            group: "LocalArmourAndEvasion".into(),
            slot: AffixSlot::Prefix,
            affix_name: None,
            tier_rank: Some(1),
            tier_ilvl: Some(50),
            is_fractured: false,
            is_desecrated: true,
            is_unrevealed_desecrated: false,
            is_bloodmarked: false,
            grants_skill: false,
            mod_tags: vec![],
            added_tags: vec![],
            line: "50(45-55)% increased Armour and Evasion (desecrated)".into(),
        };
        let after_rem = remove_mod_from_v3_extract(&after_add, &rem_rcm);
        assert!(!after_rem.desecrated, "desecrated flag must clear when desec_mods empties");
        assert!(after_rem.desec_mods.is_empty());
        assert!((after_rem.armour - 200.0).abs() < 1e-6);
        assert!((after_rem.evasion - 200.0).abs() < 1e-6);

        // Sceptre Spirit & non-local Allies/Minion guard + Shield Block + Weapon Crit
        let scep_ext = V3RawExtract {
            category: "weapon.sceptre".into(),
            prop_spirit: 100.0,
            aps: 1.2,
            ..Default::default()
        };
        let scep_cm = CraftMod {
            id: "ScepMod".into(),
            pool: ModPoolKind::Item,
            affix: "Prefix".into(),
            name: "Spirit".into(),
            group: "LocalIncreasedSpiritPercent".into(),
            level: 60,
            stats: vec![
                "50% increased Spirit".into(),
                "Allies in your Presence have 20% increased Attack Speed".into(),
            ],
            weight_keys: vec![],
            weight_vals: vec![],
            mod_tags: vec![],
            added_tags: vec![],
            trade_hashes: vec![],
        };
        let scep_after = apply_mod_to_v3_extract(&scep_ext, None, &scep_cm, false);
        assert!((scep_after.prop_spirit - 150.0).abs() < 1e-6);
        assert!(
            (scep_after.aps - 1.2).abs() < 1e-6,
            "Allies in your Presence attack speed must NOT scale local weapon APS"
        );

        let sh_ext = V3RawExtract {
            category: "armour.shield".into(),
            block: 25.0,
            ..Default::default()
        };
        let blk_cm = CraftMod {
            id: "Blk".into(),
            pool: ModPoolKind::Item,
            affix: "Prefix".into(),
            name: "Blk".into(),
            group: "LocalIncreasedBlockPercentage".into(),
            level: 60,
            stats: vec!["40% increased Block chance".into()],
            weight_keys: vec![],
            weight_vals: vec![],
            mod_tags: vec![],
            added_tags: vec![],
            trade_hashes: vec![],
        };
        let sh_after = apply_mod_to_v3_extract(&sh_ext, None, &blk_cm, false);
        assert!((sh_after.block - 35.0).abs() < 1e-6);

        // Suppress unused warning on ar_ext
        let _ = &mut ar_ext;

        // 3. R03-15: resolve_mats_cost under OwnedFree STILL charges market opportunity cost!
        let eco = build_m3_test_economy();
        let mut owned_free = WalletState::new("Conquerors of Wraeclast");
        owned_free.valuation = WalletValuationMode::OwnedFree;
        owned_free.add_to_stack("Chaos Orb", 10);
        let (cost_ex, _, owned_all, _) =
            resolve_mats_cost(&[("Chaos Orb", 1)], &owned_free, Some(&eco), 100.0)
                .expect("owned Chaos Orb permitted");
        assert!(owned_all);
        assert!(
            cost_ex > 1.0,
            "For Profit mode MUST price owned currency at full market opportunity cost, got {cost_ex}"
        );

        // 4. R03-24: iLv 77 large downgrade without keepers & !worth_crafting -> CautionLowBase!
        let item77 = CraftItemState::parse(
            "Item Class: Rings\nRarity: Rare\nBad Ring\nRuby Ring\n--------\nItem Level: 77\n--------\n+10 to maximum Life\n",
            None,
        );
        let hint77 = crate::types::BaseCraftHint {
            worth_crafting: false,
            ..Default::default()
        };
        let bw = assess_build_craft_worth(
            &item77,
            &hint77,
            true,
            Some("downgrade"),
            Some(-15.0),
            Some(-10.0),
        );
        assert_eq!(bw.worth, BuildCraftWorth::CautionLowBase);
    }

    #[test]
    fn re_eval_03_local_pct_guards_pool_keyed_group_max_and_point_only_v3() {
        // 1. Defect 2: line_matches_local_pct rejects ES recharge, Spirit reservation, and
        //    conditional Crit Chance (`against ` / `with `) while keeping genuine local % lines.
        assert!(!line_matches_local_pct(
            "45% increased energy shield recharge rate",
            LocalPctKind::EnergyShield
        ));
        assert!(line_matches_local_pct(
            "80% increased energy shield",
            LocalPctKind::EnergyShield
        ));
        assert!(line_matches_local_pct(
            "60% increased evasion and energy shield",
            LocalPctKind::EnergyShield
        ));

        assert!(!line_matches_local_pct(
            "15% increased spirit reservation efficiency",
            LocalPctKind::Spirit
        ));
        assert!(line_matches_local_pct(
            "40% increased spirit",
            LocalPctKind::Spirit
        ));

        assert!(!line_matches_local_pct(
            "30% increased critical hit chance against blinded enemies",
            LocalPctKind::CritChance
        ));
        assert!(!line_matches_local_pct(
            "25% increased critical hit chance with attacks",
            LocalPctKind::CritChance
        ));
        assert!(line_matches_local_pct(
            "25% increased critical hit chance",
            LocalPctKind::CritChance
        ));

        // Verify apply_mod_to_v3_extract does not inflate local headers for guarded lines.
        let es_ext = V3RawExtract {
            category: "armour.chest".into(),
            prop_es: 200.0,
            ..Default::default()
        };
        let recharge_cm = CraftMod {
            id: "ESRecharge".into(),
            pool: ModPoolKind::Item,
            affix: "Suffix".into(),
            name: "of Recharging".into(),
            group: "EnergyShieldRecharge".into(),
            level: 60,
            stats: vec!["50% increased Energy Shield Recharge Rate".into()],
            weight_keys: vec![],
            weight_vals: vec![],
            mod_tags: vec![],
            added_tags: vec![],
            trade_hashes: vec![],
        };
        let es_after = apply_mod_to_v3_extract(&es_ext, None, &recharge_cm, false);
        assert!((es_after.prop_es - 200.0).abs() < 1e-6);

        let scep_ext = V3RawExtract {
            category: "weapon.sceptre".into(),
            prop_spirit: 100.0,
            crit_base: 5.0,
            ..Default::default()
        };
        let non_local_cm = CraftMod {
            id: "SpiritResvCrit".into(),
            pool: ModPoolKind::Item,
            affix: "Suffix".into(),
            name: "of Efficiency".into(),
            group: "SpiritReservation".into(),
            level: 60,
            stats: vec![
                "20% increased Spirit Reservation Efficiency".into(),
                "30% increased Critical Hit Chance against Chilled Enemies".into(),
                "25% increased Critical Hit Chance with Attacks".into(),
            ],
            weight_keys: vec![],
            weight_vals: vec![],
            mod_tags: vec![],
            added_tags: vec![],
            trade_hashes: vec![],
        };
        let scep_after = apply_mod_to_v3_extract(&scep_ext, None, &non_local_cm, false);
        assert!((scep_after.prop_spirit - 100.0).abs() < 1e-6);
        assert!((scep_after.crit_base - 5.0).abs() < 1e-6);

        // 2. Defect 6: compute_group_max_levels keys by (pool, group, slot) so a high-level Item
        //    mod does NOT shadow a lower-level Veiled mod's max tier under Ancient Bone floor 40.
        let item_mod = CraftMod {
            id: "ItemLife80".into(),
            pool: ModPoolKind::Item,
            affix: "Prefix".into(),
            name: "Prime".into(),
            group: "SharedLifeGroup".into(),
            level: 80,
            stats: vec!["+(200-220) to maximum Life".into()],
            weight_keys: vec![],
            weight_vals: vec![],
            mod_tags: vec![],
            added_tags: vec![],
            trade_hashes: vec![],
        };
        let veiled_mod = CraftMod {
            id: "VeiledLife35".into(),
            pool: ModPoolKind::Veiled,
            affix: "Prefix".into(),
            name: "Kurgal's".into(),
            group: "SharedLifeGroup".into(),
            level: 35,
            stats: vec!["+(80-100) to maximum Life".into()],
            weight_keys: vec![],
            weight_vals: vec![],
            mod_tags: vec![],
            added_tags: vec![],
            trade_hashes: vec![],
        };
        let item_em = EligibleMod {
            mod_entry: &item_mod,
            tier_rank: 1,
            total_tiers_for_base: 1,
        };
        let veiled_em = EligibleMod {
            mod_entry: &veiled_mod,
            tier_rank: 1,
            total_tiers_for_base: 1,
        };
        let market_mods = vec![
            MarketMod {
                em: &item_em,
                slot: AffixSlot::Prefix,
                mkt_score: 0.9,
                stratum: 3,
                w_mid: 100.0,
                prov: WeightProvenance::CalibratedEst,
            },
            MarketMod {
                em: &veiled_em,
                slot: AffixSlot::Prefix,
                mkt_score: 0.5,
                stratum: 1,
                w_mid: 100.0,
                prov: WeightProvenance::CalibratedEst,
            },
        ];
        let gmax = compute_group_max_levels(&market_mods);
        assert_eq!(
            gmax.get(&(ModPoolKind::Item, "SharedLifeGroup", AffixSlot::Prefix)),
            Some(&80)
        );
        assert_eq!(
            gmax.get(&(ModPoolKind::Veiled, "SharedLifeGroup", AffixSlot::Prefix)),
            Some(&35)
        );
        let strata = SideStrata {
            prices: [None, Some(50.0), None, Some(200.0), None, None, None, None],
            samples: std::array::from_fn(|_| None),
        };
        let (dist, _, _) = stratum_distribution_for_roll(
            &market_mods,
            &gmax,
            &strata,
            &[AffixSlot::Prefix],
            Some(40),
        );
        assert_eq!(
            dist.len(),
            2,
            "Veiled level-35 max-tier mod must survive Ancient Bone floor=40 despite Item level-80 mod in same group: {dist:?}"
        );
        assert!((dist[0].0 - 0.5).abs() < 1e-9 && (dist[1].0 - 0.5).abs() < 1e-9);
    }
}
