//! Main market-profit orchestrator (`recommend_profit_moves_with_live_price`),
//! rarity-specific evaluation helpers, material cost resolution, and slot/display helpers.

use super::moves_bones::{
    evaluate_full_rare_bones_profit, evaluate_unveil_bone_profit, evaluate_unveil_echoes_profit,
};
use super::moves_chaos_ops::{
    evaluate_annul_profit, evaluate_fracturing_orb_profit,
    evaluate_quality_and_socket_value_add_profit, evaluate_whittling_and_erasure_profit,
};
use super::moves_essence::{evaluate_magic_essences_profit, evaluate_perfect_essences_profit};
use super::strata::{
    GroupMaxLevels, MarketMod, build_market_mods, build_side_strata, compute_group_max_levels,
    evaluate_alchemy_profit, evaluate_stratified_double_roll, evaluate_stratified_single_roll,
};
use super::v3_mutate::{BaseMutateContext, StrippedExtsCache};
use super::verify::{
    apply_ood_and_no_arbitrage_gate, sort_and_summarize_profit_report, v3_pred_to_ex,
};
use super::{ProfitCraftReport, ProfitCraftVerdict, ProfitMoveRecommendation};
use crate::advisor::{catalyst_matching_tags, format_cost_label, price_canon_material_ex};
use crate::data::{AffixSlot, CraftMod, CraftPool, EligibleMod, ModPoolKind};
use crate::item_state::{CraftItemState, ItemRarity};
use crate::rules::{
    AbyssalBoneTier, AbyssalLordOmen, CraftAction, CurrencyOrb, DesecrateApplyOmens,
    DesecrateUnveilOmens, ExaltOmens, RegalOmens, RulesConfig, SideOmen,
    collect_item_homogenising_tags, filter_homogenising_pool_with_pool,
    mod_matches_abyssal_lord_with_pool, orb_level_floor, validate_action,
};
use crate::wallet::{WalletState, WalletValuationMode, canonicalize_currency_name};
use crate::weights::{WeightTable, normalize_base_bucket};
use poe2_core::item_text::map_item_class_to_category;
use poe2_price::economy::EconomySnapshot;
use poe2_price::model_v3::{
    V3Prediction, V3RawExtract, evaluate_v3_raw, extract_v3_from_clipboard,
};
use std::collections::{HashMap, HashSet};

/// Shared read-only context passed into rarity-specific profit evaluators.
struct RarityEvalCtx<'a> {
    pool: &'a CraftPool,
    item: &'a CraftItemState,
    weights: &'a WeightTable,
    wallet: &'a WalletState,
    economy: Option<&'a EconomySnapshot>,
    rules_cfg: &'a RulesConfig,
    precomputed_eligible: &'a [EligibleMod<'a>],
    category: &'a str,
    base_ext: &'a V3RawExtract,
    base_ctx: &'a BaseMutateContext,
    base_pred: V3Prediction,
    base_cal_ln: f64,
    current_price_ex: f64,
    price_cap: f64,
    live_div: f64,
    base_bucket: &'a str,
    existing_groups: &'a HashSet<&'a str>,
    tier_ranks: &'a HashMap<&'a str, (u8, u8)>,
    item_pool_mods: &'a [MarketMod<'a>],
    group_max_lvl: &'a GroupMaxLevels<'a>,
}

/// Computes `v4`-backed market-profit crafting recommendations optionally anchored to an already
/// fetched live Trade2 `(fair_ex, q25_ex, q75_ex)` baseline for the current item, applying
/// Layer 1 epistemic LCB damping + Layer 2 no-arbitrage OOD gating + Layer 3 Trade2 probe synthesis.
#[allow(clippy::too_many_arguments)]
pub fn recommend_profit_moves_with_live_price(
    raw_text: &str,
    pool: &CraftPool,
    item: &CraftItemState,
    weights: &WeightTable,
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    rules_cfg: &RulesConfig,
    precomputed_eligible: &[EligibleMod<'_>],
    live_current_price: Option<(f64, f64, f64)>,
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
            verdict_summary: "Offline market pricing is not available for this item class."
                .to_string(),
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
                "Offline market pricing is only available for non-Unique equipment & jewels."
                    .to_string(),
            ..Default::default()
        };
    };

    let default_ref_div = poe2_price::model_v3::model_ref_divine_ex()
        .map(f64::from)
        .filter(|&r| r.is_finite() && r > 1.0)
        .unwrap_or(352.4);
    let live_div = economy
        .map(|e| e.divine_ex_rate)
        .filter(|&r| r.is_finite() && r > 1.0)
        .unwrap_or(default_ref_div);

    let Some(base_pred) = evaluate_v3_raw(&base_ext) else {
        return ProfitCraftReport {
            verdict: ProfitCraftVerdict::Unavailable,
            verdict_summary: "Offline market pricing could not price this base.".to_string(),
            ..Default::default()
        };
    };
    let (ml_current_price_ex, ml_q25_ex, ml_q75_ex) = v3_pred_to_ex(base_pred, live_div);
    if !ml_current_price_ex.is_finite() || ml_current_price_ex <= 0.0 {
        return ProfitCraftReport {
            verdict: ProfitCraftVerdict::Unavailable,
            verdict_summary: "Baseline market price unavailable.".to_string(),
            ..Default::default()
        };
    }

    let (current_price_ex, current_q25_ex, current_q75_ex, current_price_live, base_cal_ln) =
        if let Some((lf, lq25, lq75)) = live_current_price
            && lf.is_finite()
            && lf > 0.0
        {
            let q25 = if lq25.is_finite() && lq25 > 0.0 {
                lq25.min(lf)
            } else {
                lf * 0.75
            };
            let q75 = if lq75.is_finite() && lq75 >= lf {
                lq75
            } else {
                lf * 1.35
            };
            let cal_ln = (lf / ml_current_price_ex).ln();
            (lf, q25, q75, true, cal_ln)
        } else {
            (ml_current_price_ex, ml_q25_ex, ml_q75_ex, false, 0.0)
        };
    let item_ilvl = if item.ilvl > 0 { item.ilvl } else { 82 };

    let price_cap = (live_div * 1500.0).max(current_price_ex * 25.0 + 500.0);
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

    let item_pool_mods: Vec<MarketMod<'_>> = build_market_mods(
        precomputed_eligible.iter().filter(|em| {
            em.mod_entry.pool != ModPoolKind::Veiled
                && (em.mod_entry.group.is_empty()
                    || !existing_groups.contains(em.mod_entry.group.as_str()))
        }),
        weights,
        &item.item_type,
        base_bucket,
    );

    // Group-max level lookup for PoE 2's Max-Tier Retention rule.
    let group_max_lvl = compute_group_max_levels(&item_pool_mods);
    let base_ctx = BaseMutateContext::from_extract(&base_ext);

    let mut moves: Vec<ProfitMoveRecommendation> = Vec::with_capacity(20);

    let ctx = RarityEvalCtx {
        pool,
        item,
        weights,
        wallet,
        economy,
        rules_cfg,
        precomputed_eligible,
        category,
        base_ext: &base_ext,
        base_ctx: &base_ctx,
        base_pred,
        base_cal_ln,
        current_price_ex,
        price_cap,
        live_div,
        base_bucket,
        existing_groups: &existing_groups,
        tier_ranks: &tier_ranks,
        item_pool_mods: &item_pool_mods,
        group_max_lvl: &group_max_lvl,
    };

    match item.rarity {
        ItemRarity::Magic => eval_magic_rarity_moves(&ctx, &mut moves),
        ItemRarity::Rare => eval_rare_rarity_moves(&ctx, &mut moves),
        ItemRarity::Normal => eval_normal_rarity_moves(&ctx, &mut moves),
        _ => {}
    }

    // Quality 20% + Artificer Socket value-add EV checks on craftable Weapons & Armour
    if matches!(item.rarity, ItemRarity::Magic | ItemRarity::Rare) {
        evaluate_quality_and_socket_value_add_profit(
            &base_ext,
            base_pred,
            base_cal_ln,
            item,
            current_price_ex,
            price_cap,
            wallet,
            economy,
            live_div,
            &mut moves,
        );
    }

    // Apply Layer 2 Economic No-Arbitrage & OOD Sanity Gate to every candidate move.
    for mv in &mut moves {
        apply_ood_and_no_arbitrage_gate(mv, current_price_ex, item_ilvl);
    }

    let mut report = ProfitCraftReport {
        current_price_ex,
        current_q25_ex,
        current_q75_ex,
        verdict: ProfitCraftVerdict::Unavailable,
        verdict_summary: String::new(),
        moves,
        current_price_live,
        ml_current_price_ex,
        live_divine_ex: live_div,
        item_ilvl,
        verification_in_progress: false,
        probes_completed: 0,
        probes_disproved: 0,
        verification_note: None,
    };
    sort_and_summarize_profit_report(&mut report, true);
    report
}

fn eval_magic_rarity_moves(ctx: &RarityEvalCtx<'_>, moves: &mut Vec<ProfitMoveRecommendation>) {
    let RarityEvalCtx {
        pool,
        item,
        wallet,
        economy,
        rules_cfg,
        base_ext,
        base_ctx,
        base_pred,
        base_cal_ln,
        current_price_ex,
        price_cap,
        live_div,
        base_bucket,
        existing_groups,
        tier_ranks,
        item_pool_mods,
        group_max_lvl,
        ..
    } = *ctx;
    // 1. Augment / Greater / Perfect Augment (stays Magic) — pre-gate before running ML calls!
    let open_magic = item.open_affix_slots();
    if !open_magic.is_empty() {
        let aug_specs: Vec<(CurrencyOrb, &str, &str)> = [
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
        ]
        .into_iter()
        .filter(|&(orb, orb_name, _)| {
            validate_action(item, &CraftAction::Augment(orb), *rules_cfg).legal
                && resolve_mats_cost(&[(orb_name, 1)], wallet, economy, live_div).is_some()
        })
        .collect();
        if !aug_specs.is_empty() {
            let magic_strata = build_side_strata(
                item,
                base_ext,
                base_ctx,
                base_pred,
                base_cal_ln,
                None,
                (open_magic.len() == 1).then_some(open_magic[0]),
                item_pool_mods,
                false,
                live_div,
                price_cap,
            );
            for (orb, orb_name, label) in aug_specs {
                if let Some(rec) = evaluate_stratified_single_roll(
                    item,
                    label,
                    &[(orb_name, 1)],
                    item_pool_mods,
                    group_max_lvl,
                    &magic_strata,
                    &open_magic,
                    orb_level_floor(orb),
                    current_price_ex,
                    wallet,
                    economy,
                    live_div,
                    "✓ Safe: adds 1 Magic mod",
                ) {
                    moves.push(rec);
                }
            }
        }
    }

    // 2. Regal / Greater / Perfect Regal (upgrades Magic -> Rare) — pre-gate before ML calls!
    let open_rare = item.open_rare_affix_slots();
    if !open_rare.is_empty() {
        let regal_specs: Vec<(CurrencyOrb, &str, &str)> = [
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
        ]
        .into_iter()
        .filter(|&(orb, orb_name, _)| {
            let action = CraftAction::Regal {
                orb,
                omens: RegalOmens::default(),
            };
            validate_action(item, &action, *rules_cfg).legal
                && resolve_mats_cost(&[(orb_name, 1)], wallet, economy, live_div).is_some()
        })
        .collect();
        if !regal_specs.is_empty() {
            let rare_strata = build_side_strata(
                item,
                base_ext,
                base_ctx,
                base_pred,
                base_cal_ln,
                Some("Rare"),
                (open_rare.len() == 1).then_some(open_rare[0]),
                item_pool_mods,
                false,
                live_div,
                price_cap,
            );
            for (orb, orb_name, label) in regal_specs {
                if let Some(rec) = evaluate_stratified_single_roll(
                    item,
                    label,
                    &[(orb_name, 1)],
                    item_pool_mods,
                    group_max_lvl,
                    &rare_strata,
                    &open_rare,
                    orb_level_floor(orb),
                    current_price_ex,
                    wallet,
                    economy,
                    live_div,
                    "✓ Safe: upgrades Magic to Rare (+1 random mod)",
                ) {
                    moves.push(rec);
                }
            }
        }
    }

    // 3. Top market-demand Magic Essences (exact v4 evaluation + Trade2 probe!)
    evaluate_magic_essences_profit(
        base_ext,
        base_ctx,
        base_pred,
        base_cal_ln,
        pool,
        item,
        existing_groups,
        tier_ranks,
        base_bucket,
        current_price_ex,
        price_cap,
        wallet,
        economy,
        live_div,
        rules_cfg,
        moves,
    );
}

fn eval_rare_rarity_moves(ctx: &RarityEvalCtx<'_>, moves: &mut Vec<ProfitMoveRecommendation>) {
    let RarityEvalCtx {
        pool,
        item,
        weights,
        wallet,
        economy,
        rules_cfg,
        precomputed_eligible,
        category,
        base_ext,
        base_ctx,
        base_pred,
        base_cal_ln,
        current_price_ex,
        price_cap,
        live_div,
        base_bucket,
        existing_groups,
        item_pool_mods,
        group_max_lvl,
        ..
    } = *ctx;
    let open_rare = item.open_rare_affix_slots();

    // 1. Exalt / Greater Exalt / Perfect Exalt (plain + Sinistral/Dextral + Greater Exaltation
    //    + Catalysing + Legacy Homogenising): pre-gate legality + wallet BEFORE building strata!
    if !open_rare.is_empty() {
        let mut need_exalt_p = false;
        let mut need_exalt_s = false;
        let mut any_exalt_legal_and_affordable = false;
        let mark_slots = |slots: &[AffixSlot], np: &mut bool, ns: &mut bool| {
            if slots.contains(&AffixSlot::Prefix) {
                *np = true;
            }
            if slots.contains(&AffixSlot::Suffix) {
                *ns = true;
            }
        };

        let exalt_tiers = [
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
        ];

        for (orb, orb_name, _) in exalt_tiers {
            for side in [None, Some(SideOmen::Sinistral), Some(SideOmen::Dextral)] {
                if side.is_some() && open_rare.len() < 2 {
                    continue;
                }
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
                let mats: Vec<(&str, u32)> = match side {
                    None => vec![(orb_name, 1)],
                    Some(SideOmen::Sinistral) => {
                        vec![(orb_name, 1), ("Omen of Sinistral Exaltation", 1)]
                    }
                    Some(SideOmen::Dextral) => {
                        vec![(orb_name, 1), ("Omen of Dextral Exaltation", 1)]
                    }
                };
                if resolve_mats_cost(&mats, wallet, economy, live_div).is_some() {
                    any_exalt_legal_and_affordable = true;
                    match side {
                        Some(SideOmen::Sinistral) => need_exalt_p = true,
                        Some(SideOmen::Dextral) => need_exalt_s = true,
                        None => mark_slots(&open_rare, &mut need_exalt_p, &mut need_exalt_s),
                    }
                }
            }
            for ge_side in [None, Some(SideOmen::Sinistral), Some(SideOmen::Dextral)] {
                let (ge_p, ge_s) = match ge_side {
                    None => (item.open_prefixes, item.open_suffixes),
                    Some(SideOmen::Sinistral) => {
                        if open_rare.len() < 2 {
                            continue;
                        }
                        (item.open_prefixes, 0)
                    }
                    Some(SideOmen::Dextral) => {
                        if open_rare.len() < 2 {
                            continue;
                        }
                        (0, item.open_suffixes)
                    }
                };
                if ge_p.saturating_add(ge_s) < 2 {
                    continue;
                }
                let action = CraftAction::Exalt {
                    orb,
                    omens: ExaltOmens {
                        side: ge_side,
                        greater_exaltation: true,
                        catalysing: false,
                        legacy_homogenising: false,
                    },
                };
                if !validate_action(item, &action, *rules_cfg).legal {
                    continue;
                }
                let mats: Vec<(&str, u32)> = match ge_side {
                    None => vec![(orb_name, 1), ("Omen of Greater Exaltation", 1)],
                    Some(SideOmen::Sinistral) => vec![
                        (orb_name, 1),
                        ("Omen of Sinistral Exaltation", 1),
                        ("Omen of Greater Exaltation", 1),
                    ],
                    Some(SideOmen::Dextral) => vec![
                        (orb_name, 1),
                        ("Omen of Dextral Exaltation", 1),
                        ("Omen of Greater Exaltation", 1),
                    ],
                };
                if resolve_mats_cost(&mats, wallet, economy, live_div).is_some() {
                    any_exalt_legal_and_affordable = true;
                    if ge_p > 0 {
                        need_exalt_p = true;
                    }
                    if ge_s > 0 {
                        need_exalt_s = true;
                    }
                }
            }
            if item.quality > 0
                && item
                    .catalyst_kind
                    .as_deref()
                    .is_some_and(|k| !catalyst_matching_tags(k).is_empty())
            {
                let cat_action = CraftAction::Exalt {
                    orb,
                    omens: ExaltOmens {
                        side: None,
                        greater_exaltation: false,
                        catalysing: true,
                        legacy_homogenising: false,
                    },
                };
                if validate_action(item, &cat_action, *rules_cfg).legal
                    && resolve_mats_cost(
                        &[(orb_name, 1), ("Omen of Catalysing Exaltation", 1)],
                        wallet,
                        economy,
                        live_div,
                    )
                    .is_some()
                {
                    any_exalt_legal_and_affordable = true;
                    mark_slots(&open_rare, &mut need_exalt_p, &mut need_exalt_s);
                }
            }
            if rules_cfg.allow_legacy_standard_omens {
                let homog_action = CraftAction::Exalt {
                    orb,
                    omens: ExaltOmens {
                        side: None,
                        greater_exaltation: false,
                        catalysing: false,
                        legacy_homogenising: true,
                    },
                };
                if validate_action(item, &homog_action, *rules_cfg).legal
                    && resolve_mats_cost(
                        &[(orb_name, 1), ("Omen of Homogenising Exaltation", 1)],
                        wallet,
                        economy,
                        live_div,
                    )
                    .is_some()
                {
                    any_exalt_legal_and_affordable = true;
                    mark_slots(&open_rare, &mut need_exalt_p, &mut need_exalt_s);
                }
            }
        }

        if any_exalt_legal_and_affordable {
            let only_side = match (need_exalt_p, need_exalt_s) {
                (true, false) => Some(AffixSlot::Prefix),
                (false, true) => Some(AffixSlot::Suffix),
                _ => (open_rare.len() == 1).then_some(open_rare[0]),
            };
            let st = build_side_strata(
                item,
                base_ext,
                base_ctx,
                base_pred,
                base_cal_ln,
                None,
                only_side,
                item_pool_mods,
                false,
                live_div,
                price_cap,
            );

            for (orb, orb_name, base_lbl) in exalt_tiers {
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
                            "✓ Safe: adds 1 mod to an open slot",
                        ),
                        Some(SideOmen::Sinistral) => (
                            format!("{base_lbl} + Sinistral Exalt"),
                            vec![(orb_name, 1), ("Omen of Sinistral Exaltation", 1)],
                            "✓ Safe: locks new mod to Prefix",
                        ),
                        Some(SideOmen::Dextral) => (
                            format!("{base_lbl} + Dextral Exalt"),
                            vec![(orb_name, 1), ("Omen of Dextral Exaltation", 1)],
                            "✓ Safe: locks new mod to Suffix",
                        ),
                    };
                    if let Some(rec) = evaluate_stratified_single_roll(
                        item,
                        &lbl,
                        &mats,
                        item_pool_mods,
                        group_max_lvl,
                        &st,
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

                // Exalt + Omen of Greater Exaltation (plain + Sinistral/Dextral when >=2 open slots on side!)
                for ge_side in [None, Some(SideOmen::Sinistral), Some(SideOmen::Dextral)] {
                    let (ge_p, ge_s) = match ge_side {
                        None => (item.open_prefixes, item.open_suffixes),
                        Some(SideOmen::Sinistral) => {
                            if open_rare.len() < 2 {
                                continue;
                            }
                            (item.open_prefixes, 0)
                        }
                        Some(SideOmen::Dextral) => {
                            if open_rare.len() < 2 {
                                continue;
                            }
                            (0, item.open_suffixes)
                        }
                    };
                    if ge_p.saturating_add(ge_s) < 2 {
                        continue;
                    }
                    let action = CraftAction::Exalt {
                        orb,
                        omens: ExaltOmens {
                            side: ge_side,
                            greater_exaltation: true,
                            catalysing: false,
                            legacy_homogenising: false,
                        },
                    };
                    if !validate_action(item, &action, *rules_cfg).legal {
                        continue;
                    }
                    let (lbl, mats): (String, Vec<(&str, u32)>) = match ge_side {
                        None => (
                            format!("{base_lbl} + Greater Exaltation"),
                            vec![(orb_name, 1), ("Omen of Greater Exaltation", 1)],
                        ),
                        Some(SideOmen::Sinistral) => (
                            format!("{base_lbl} + Sinistral + Greater Exaltation"),
                            vec![
                                (orb_name, 1),
                                ("Omen of Sinistral Exaltation", 1),
                                ("Omen of Greater Exaltation", 1),
                            ],
                        ),
                        Some(SideOmen::Dextral) => (
                            format!("{base_lbl} + Dextral + Greater Exaltation"),
                            vec![
                                (orb_name, 1),
                                ("Omen of Dextral Exaltation", 1),
                                ("Omen of Greater Exaltation", 1),
                            ],
                        ),
                    };
                    if let Some(rec) = evaluate_stratified_double_roll(
                        item,
                        &lbl,
                        &mats,
                        item_pool_mods,
                        group_max_lvl,
                        &st,
                        ge_p,
                        ge_s,
                        floor,
                        current_price_ex,
                        price_cap,
                        wallet,
                        economy,
                        live_div,
                    ) {
                        moves.push(rec);
                    }
                }

                // Exalt + Omen of Catalysing Exaltation (when Catalysts are applied)
                if item.quality > 0
                    && let Some(cat_kind) = item.catalyst_kind.as_deref()
                {
                    let cat_action = CraftAction::Exalt {
                        orb,
                        omens: ExaltOmens {
                            side: None,
                            greater_exaltation: false,
                            catalysing: true,
                            legacy_homogenising: false,
                        },
                    };
                    let want_tags = catalyst_matching_tags(cat_kind);
                    if !want_tags.is_empty() && validate_action(item, &cat_action, *rules_cfg).legal
                    {
                        let cat_mods: Vec<MarketMod<'_>> = item_pool_mods
                            .iter()
                            .filter(|mm| {
                                pool.mod_tags_iter(mm.em.mod_entry)
                                    .any(|mt| want_tags.iter().any(|w| mt.eq_ignore_ascii_case(w)))
                            })
                            .cloned()
                            .collect();
                        if !cat_mods.is_empty() && cat_mods.len() < item_pool_mods.len() {
                            let cat_max_lvl = compute_group_max_levels(&cat_mods);
                            if let Some(rec) = evaluate_stratified_single_roll(
                                item,
                                &format!("{base_lbl} + Catalysing Exaltation"),
                                &[(orb_name, 1), ("Omen of Catalysing Exaltation", 1)],
                                &cat_mods,
                                &cat_max_lvl,
                                &st,
                                &open_rare,
                                floor,
                                current_price_ex,
                                wallet,
                                economy,
                                live_div,
                                &format!(
                                    "Consumes {}% {cat_kind} Catalyst quality to target matching mods",
                                    item.quality
                                ),
                            ) {
                                moves.push(rec);
                            }
                        }
                    }
                }

                // Legacy Standard Homogenising Exaltation (when explicitly enabled in RulesConfig)
                if rules_cfg.allow_legacy_standard_omens {
                    let homog_tags = collect_item_homogenising_tags(item);
                    let homog_action = CraftAction::Exalt {
                        orb,
                        omens: ExaltOmens {
                            side: None,
                            greater_exaltation: false,
                            catalysing: false,
                            legacy_homogenising: true,
                        },
                    };
                    if !homog_tags.is_empty()
                        && validate_action(item, &homog_action, *rules_cfg).legal
                    {
                        let raw_cands: Vec<&CraftMod> =
                            item_pool_mods.iter().map(|m| m.em.mod_entry).collect();
                        let kept =
                            filter_homogenising_pool_with_pool(&raw_cands, &homog_tags, Some(pool));
                        if !kept.is_empty() && kept.len() < raw_cands.len() {
                            let kept_ids: HashSet<&str> =
                                kept.into_iter().map(|m| m.id.as_str()).collect();
                            let homog_mods: Vec<MarketMod<'_>> = item_pool_mods
                                .iter()
                                .filter(|m| kept_ids.contains(m.em.mod_entry.id.as_str()))
                                .cloned()
                                .collect();
                            let homog_max = compute_group_max_levels(&homog_mods);
                            if let Some(rec) = evaluate_stratified_single_roll(
                                item,
                                &format!("{base_lbl} + Homogenising Exaltation"),
                                &[(orb_name, 1), ("Omen of Homogenising Exaltation", 1)],
                                &homog_mods,
                                &homog_max,
                                &st,
                                &open_rare,
                                floor,
                                current_price_ex,
                                wallet,
                                economy,
                                live_div,
                                "Legacy Standard: restricts Exalt to matching mod tags",
                            ) {
                                moves.push(rec);
                            }
                        }
                    }
                }
            }
        }
    }

    // Shared lazy stripped-mod `(V3RawExtract, BaseMutateContext)` cache across all Rare evaluators!
    let mut stripped_cache = StrippedExtsCache::new(base_ext, base_ctx);

    // 2. Abyssal Bones (Preserved / Ancient × Necromancy × Abyssal Lord Omens on open OR full 6-mod Rares)
    //    OR Well of Souls Unveil (+ Omen of Abyssal Echoes optimal stopping!) when unrevealed Desecrated exists.
    if !item.item_type.eq_ignore_ascii_case("Jewel") {
        let mut bone_pool: Vec<MarketMod<'_>> = Vec::with_capacity(item_pool_mods.len() + 32);
        bone_pool.extend_from_slice(item_pool_mods);
        let veiled_mods = build_market_mods(
            precomputed_eligible.iter().filter(|em| {
                em.mod_entry.pool == ModPoolKind::Veiled
                    && (em.mod_entry.group.is_empty()
                        || !existing_groups.contains(em.mod_entry.group.as_str()))
            }),
            weights,
            &item.item_type,
            base_bucket,
        );
        bone_pool.extend(veiled_mods);
        let bone_max_lvl = compute_group_max_levels(&bone_pool);

        if item.has_unrevealed_desecrated() {
            let plain_unveil_ok = validate_action(
                item,
                &CraftAction::DesecrateUnveil {
                    omens: DesecrateUnveilOmens {
                        abyssal_echoes: false,
                    },
                },
                *rules_cfg,
            )
            .legal
                && resolve_mats_cost(&[], wallet, economy, live_div).is_some();
            let echoes_unveil_ok = validate_action(
                item,
                &CraftAction::DesecrateUnveil {
                    omens: DesecrateUnveilOmens {
                        abyssal_echoes: true,
                    },
                },
                *rules_cfg,
            )
            .legal
                && resolve_mats_cost(&[("Omen of Abyssal Echoes", 1)], wallet, economy, live_div)
                    .is_some();

            if plain_unveil_ok || echoes_unveil_ok {
                let unrev_slot = item
                    .explicit_mods
                    .iter()
                    .find(|m| m.is_unrevealed_desecrated)
                    .map(|m| m.slot)
                    .unwrap_or(AffixSlot::Unknown);
                let unveil_slots = match unrev_slot {
                    AffixSlot::Prefix => vec![AffixSlot::Prefix],
                    AffixSlot::Suffix => vec![AffixSlot::Suffix],
                    _ => vec![AffixSlot::Prefix, AffixSlot::Suffix],
                };
                let unveil_only_side = (unveil_slots.len() == 1).then_some(unveil_slots[0]);
                let unveil_strata = build_side_strata(
                    item,
                    base_ext,
                    base_ctx,
                    base_pred,
                    base_cal_ln,
                    None,
                    unveil_only_side,
                    &bone_pool,
                    true,
                    live_div,
                    price_cap,
                );
                if plain_unveil_ok
                    && let Some(rec) = evaluate_unveil_bone_profit(
                        item,
                        "Well of Souls Unveil",
                        &[],
                        &bone_pool,
                        &bone_max_lvl,
                        &unveil_strata,
                        &unveil_slots,
                        None,
                        3,
                        current_price_ex,
                        wallet,
                        economy,
                        live_div,
                        "✓ Safe: unveils 3 Desecrated choices at Well of Souls",
                    )
                {
                    moves.push(rec);
                }
                if echoes_unveil_ok
                    && let Some(rec) = evaluate_unveil_echoes_profit(
                        item,
                        "Well of Souls Unveil + Omen of Abyssal Echoes",
                        &[("Omen of Abyssal Echoes", 1)],
                        &bone_pool,
                        &bone_max_lvl,
                        &unveil_strata,
                        &unveil_slots,
                        None,
                        current_price_ex,
                        wallet,
                        economy,
                        live_div,
                    )
                {
                    moves.push(rec);
                }
            }
        } else if !item.has_desecrated() {
            let (pres_name, anc_name) = abyssal_bone_names_for_category(category, &item.item_type);
            let is_full = open_rare.is_empty();
            if !is_full {
                let necro_opts: &[Option<SideOmen>] = if open_rare.len() == 2 {
                    &[None, Some(SideOmen::Sinistral), Some(SideOmen::Dextral)]
                } else {
                    &[None]
                };
                let mut lord_opts: Vec<Option<AbyssalLordOmen>> = vec![None];
                for l in [
                    AbyssalLordOmen::Liege,
                    AbyssalLordOmen::Sovereign,
                    AbyssalLordOmen::Blackblooded,
                ] {
                    if bone_pool.iter().any(|m| {
                        m.em.mod_entry.pool == ModPoolKind::Veiled
                            && mod_matches_abyssal_lord_with_pool(m.em.mod_entry, l, Some(pool))
                    }) {
                        lord_opts.push(Some(l));
                    }
                }

                // Pre-gate open-slot Bones on legality + wallet BEFORE building `bone_strata`!
                struct OpenBonePlan<'a> {
                    floor: Option<u8>,
                    slots: Vec<AffixSlot>,
                    lord: Option<AbyssalLordOmen>,
                    lbl: String,
                    mats: Vec<(&'a str, u32)>,
                }
                let mut open_plans: Vec<OpenBonePlan<'_>> = Vec::new();
                let mut need_bone_p = false;
                let mut need_bone_s = false;

                for (tier, bone_name, floor) in [
                    (AbyssalBoneTier::Preserved, pres_name, None),
                    (AbyssalBoneTier::Ancient, anc_name, Some(40u8)),
                ] {
                    for &necro in necro_opts {
                        let slots = match necro {
                            Some(SideOmen::Sinistral) => vec![AffixSlot::Prefix],
                            Some(SideOmen::Dextral) => vec![AffixSlot::Suffix],
                            None => open_rare.clone(),
                        };
                        for &lord in &lord_opts {
                            let action = CraftAction::DesecrateApply {
                                bone: tier,
                                omens: DesecrateApplyOmens {
                                    necromancy: necro,
                                    lord,
                                },
                            };
                            if !validate_action(item, &action, *rules_cfg).legal {
                                continue;
                            }
                            let mut mats: Vec<(&str, u32)> = vec![(bone_name, 1)];
                            let mut lbl = bone_name.to_string();
                            if let Some(s) = necro {
                                let (m_name, s_lbl) = match s {
                                    SideOmen::Sinistral => {
                                        ("Omen of Sinistral Necromancy", "Sinistral Necromancy")
                                    }
                                    SideOmen::Dextral => {
                                        ("Omen of Dextral Necromancy", "Dextral Necromancy")
                                    }
                                };
                                mats.push((m_name, 1));
                                lbl.push_str(" + ");
                                lbl.push_str(s_lbl);
                            }
                            if let Some(l) = lord {
                                let l_name = match l {
                                    AbyssalLordOmen::Liege => "Omen of the Liege",
                                    AbyssalLordOmen::Sovereign => "Omen of the Sovereign",
                                    AbyssalLordOmen::Blackblooded => "Omen of the Blackblooded",
                                };
                                mats.push((l_name, 1));
                                lbl.push_str(" + ");
                                lbl.push_str(l_name);
                            }
                            if resolve_mats_cost(&mats, wallet, economy, live_div).is_none() {
                                continue;
                            }
                            if slots.contains(&AffixSlot::Prefix) {
                                need_bone_p = true;
                            }
                            if slots.contains(&AffixSlot::Suffix) {
                                need_bone_s = true;
                            }
                            open_plans.push(OpenBonePlan {
                                floor,
                                slots: slots.clone(),
                                lord,
                                lbl,
                                mats,
                            });
                        }
                    }
                }

                if !open_plans.is_empty() {
                    let bone_only_side = match (need_bone_p, need_bone_s) {
                        (true, false) => Some(AffixSlot::Prefix),
                        (false, true) => Some(AffixSlot::Suffix),
                        _ => (open_rare.len() == 1).then_some(open_rare[0]),
                    };
                    let bone_strata = build_side_strata(
                        item,
                        base_ext,
                        base_ctx,
                        base_pred,
                        base_cal_ln,
                        None,
                        bone_only_side,
                        &bone_pool,
                        true,
                        live_div,
                        price_cap,
                    );
                    for plan in open_plans {
                        let lord_pool_owned: Vec<MarketMod<'_>>;
                        let lord_max_owned: GroupMaxLevels<'_>;
                        let (use_pool, use_max) = if let Some(l) = plan.lord {
                            lord_pool_owned = bone_pool
                                .iter()
                                .filter(|m| {
                                    mod_matches_abyssal_lord_with_pool(
                                        m.em.mod_entry,
                                        l,
                                        Some(pool),
                                    )
                                })
                                .cloned()
                                .collect();
                            if lord_pool_owned.is_empty() {
                                continue;
                            }
                            lord_max_owned = compute_group_max_levels(&lord_pool_owned);
                            (lord_pool_owned.as_slice(), &lord_max_owned)
                        } else {
                            (bone_pool.as_slice(), &bone_max_lvl)
                        };
                        if let Some(rec) = evaluate_unveil_bone_profit(
                            item,
                            &plan.lbl,
                            &plan.mats,
                            use_pool,
                            use_max,
                            &bone_strata,
                            &plan.slots,
                            plan.floor,
                            3,
                            current_price_ex,
                            wallet,
                            economy,
                            live_div,
                            "✓ Safe: adds 1 Desecrated mod (pick best of 3 at Well of Souls)",
                        ) {
                            moves.push(rec);
                        }
                    }
                }
            } else {
                // Full 6-mod Rare Abyssal Bone (replaces 1 random non-fractured mod on target side)
                evaluate_full_rare_bones_profit(
                    &mut stripped_cache,
                    base_pred,
                    base_cal_ln,
                    item,
                    &bone_pool,
                    &bone_max_lvl,
                    pres_name,
                    anc_name,
                    current_price_ex,
                    price_cap,
                    wallet,
                    economy,
                    live_div,
                    rules_cfg,
                    moves,
                );
            }
        }
    }

    // 3. Chaos / Greater Chaos / Perfect Chaos + Omen of Whittling (× {None, Sinistral/Dextral Erasure},
    //    including tied Whittling targets!) + standalone Sinistral/Dextral Erasure.
    evaluate_whittling_and_erasure_profit(
        &mut stripped_cache,
        base_pred,
        base_cal_ln,
        pool,
        item,
        precomputed_eligible,
        item_pool_mods,
        existing_groups,
        weights,
        base_bucket,
        current_price_ex,
        price_cap,
        wallet,
        economy,
        live_div,
        rules_cfg,
        moves,
    );

    // 4. Top market-demand Perfect & Corrupted Essences (× {None, Sinistral/Dextral Crystallisation})
    evaluate_perfect_essences_profit(
        &mut stripped_cache,
        base_pred,
        base_cal_ln,
        pool,
        item,
        existing_groups,
        base_bucket,
        current_price_ex,
        price_cap,
        wallet,
        economy,
        live_div,
        rules_cfg,
        moves,
    );

    // 5. Fracturing Orb EV (exact uniform averaging across fracturable mods)
    evaluate_fracturing_orb_profit(
        base_ext,
        base_pred,
        base_cal_ln,
        item,
        current_price_ex,
        price_cap,
        wallet,
        economy,
        live_div,
        rules_cfg,
        moves,
    );

    // 6. Annulment (Omen of Light to clear weak Desecrated mod + Sinistral/Dextral Annul)
    evaluate_annul_profit(
        &mut stripped_cache,
        base_pred,
        base_cal_ln,
        item,
        current_price_ex,
        price_cap,
        wallet,
        economy,
        live_div,
        rules_cfg,
        moves,
    );
}

fn eval_normal_rarity_moves(ctx: &RarityEvalCtx<'_>, moves: &mut Vec<ProfitMoveRecommendation>) {
    let RarityEvalCtx {
        pool,
        item,
        wallet,
        economy,
        rules_cfg,
        base_ext,
        base_ctx,
        base_pred,
        base_cal_ln,
        current_price_ex,
        price_cap,
        live_div,
        item_pool_mods,
        group_max_lvl,
        ..
    } = *ctx;
    // Normal items: Transmute / Greater / Perfect Transmute (Normal -> Magic) using true
    // Magic affix caps (skipping `(0, 0)` Absent Amulets & respecting asymmetric bases)
    // and Orb of Alchemy (Normal -> Rare across `alchemy_affix_splits`).
    let mut extra_cap_lines: Vec<String> =
        Vec::with_capacity(item.runes.len() + item.enchant_lines.len() + item.explicit_mods.len());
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
        let transmute_specs: Vec<(CurrencyOrb, &str, &str)> = [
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
        ]
        .into_iter()
        .filter(|&(orb, orb_name, _)| {
            validate_action(item, &CraftAction::Transmute(orb), *rules_cfg).legal
                && resolve_mats_cost(&[(orb_name, 1)], wallet, economy, live_div).is_some()
        })
        .collect();
        if !transmute_specs.is_empty() {
            let magic_only_side = if magic_slots.len() == 1 {
                Some(magic_slots[0])
            } else {
                None
            };
            let magic_strata = build_side_strata(
                item,
                base_ext,
                base_ctx,
                base_pred,
                base_cal_ln,
                Some("Magic"),
                magic_only_side,
                item_pool_mods,
                false,
                live_div,
                price_cap,
            );
            for (orb, orb_name, label) in transmute_specs {
                if let Some(rec) = evaluate_stratified_single_roll(
                    item,
                    label,
                    &[(orb_name, 1)],
                    item_pool_mods,
                    group_max_lvl,
                    &magic_strata,
                    &magic_slots,
                    orb_level_floor(orb),
                    current_price_ex,
                    wallet,
                    economy,
                    live_div,
                    "✓ Safe: upgrades Normal to Magic (+1 mod)",
                ) {
                    moves.push(rec);
                }
            }
        }
    }

    if validate_action(item, &CraftAction::Alchemy, *rules_cfg).legal
        && resolve_mats_cost(&[("Orb of Alchemy", 1)], wallet, economy, live_div).is_some()
    {
        let rare_strata = build_side_strata(
            item,
            base_ext,
            base_ctx,
            base_pred,
            base_cal_ln,
            Some("Rare"),
            None,
            item_pool_mods,
            false,
            live_div,
            price_cap,
        );
        if let Some(rec) = evaluate_alchemy_profit(
            base_ext,
            base_pred,
            base_cal_ln,
            item,
            item_pool_mods,
            group_max_lvl,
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

/// Stack-buffered currency canonicalization (zero heap allocation for ASCII names <= 128 bytes).
pub(super) fn with_canon_currency_name<R>(name: &str, f: impl FnOnce(&str) -> R) -> R {
    let trimmed = name.trim();
    if trimmed.is_ascii() && trimmed.len() <= 128 {
        let mut buf = [0u8; 128];
        let mut len = 0usize;
        let mut prev_space = false;
        for &b in trimmed.as_bytes() {
            if b.is_ascii_whitespace() {
                if !prev_space && len > 0 {
                    buf[len] = b' ';
                    len += 1;
                    prev_space = true;
                }
            } else {
                prev_space = false;
                buf[len] = b.to_ascii_lowercase();
                len += 1;
            }
        }
        if len > 0 && buf[len - 1] == b' ' {
            len -= 1;
        }
        let s = std::str::from_utf8(&buf[..len]).unwrap_or(trimmed);
        return f(s);
    }
    let owned = canonicalize_currency_name(name);
    f(&owned)
}

pub(super) fn resolve_mats_cost(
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
        let ((unit_ex, is_live), have) = with_canon_currency_name(name, |canon| {
            (
                price_canon_material_ex(canon, economy),
                wallet.owned.get(canon).copied().unwrap_or(0),
            )
        });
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

pub(super) fn abyssal_bone_names_for_category(
    category: &str,
    item_type: &str,
) -> (&'static str, &'static str) {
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

pub(super) fn short_mod_snippet(s: &str) -> String {
    let first = s.split(" / ").next().unwrap_or(s).trim();
    if first.chars().count() <= 34 {
        first.to_string()
    } else {
        let mut out: String = first.chars().take(31).collect();
        out.push('…');
        out
    }
}
