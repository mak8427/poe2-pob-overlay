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
    GroupMaxLevels, MarketMod, SideStrata, build_market_mods, build_side_strata,
    compute_group_max_levels, evaluate_alchemy_profit, evaluate_stratified_double_roll,
    evaluate_stratified_single_roll,
};
use super::v3_mutate::{BaseMutateContext, StrippedExtsCache};
use super::verify::{
    apply_ood_and_no_arbitrage_gate, reanchor_profit_report_to_live_price,
    sort_and_summarize_profit_report, v3_pred_to_ex,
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
    current_price_ex: f64,
    price_cap: f64,
    live_div: f64,
    base_bucket: &'a str,
    existing_groups: &'a HashSet<&'a str>,
    tier_ranks: &'a HashMap<&'a str, (u8, u8)>,
    item_pool_mods: &'a [MarketMod<'a>],
    group_max_lvl: &'a GroupMaxLevels<'a>,
}

struct PreparedProfitBaseline {
    category: &'static str,
    base_ext: V3RawExtract,
    base_pred: V3Prediction,
    live_div: f64,
    ml_current_price_ex: f64,
    ml_q25_ex: f64,
    ml_q75_ex: f64,
}

fn prepare_profit_baseline(
    raw_text: &str,
    item: &CraftItemState,
    economy: Option<&EconomySnapshot>,
) -> Result<PreparedProfitBaseline, ProfitCraftReport> {
    if !item.is_craftable() {
        return Err(ProfitCraftReport {
            verdict: ProfitCraftVerdict::Unavailable,
            verdict_summary: item
                .lock_reason()
                .unwrap_or("Item cannot be crafted.")
                .to_string(),
            ..Default::default()
        });
    }

    let rarity_str = match item.rarity {
        ItemRarity::Normal => "Normal",
        ItemRarity::Magic => "Magic",
        ItemRarity::Rare => "Rare",
        _ => {
            return Err(ProfitCraftReport {
                verdict: ProfitCraftVerdict::Unavailable,
                verdict_summary: "Market-profit crafting applies to Normal, Magic, and Rare gear."
                    .to_string(),
                ..Default::default()
            });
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
        return Err(ProfitCraftReport {
            verdict: ProfitCraftVerdict::Unavailable,
            verdict_summary: "Offline market pricing is not available for this item class."
                .to_string(),
            ..Default::default()
        });
    }

    let Some(base_ext) = extract_v3_from_clipboard(
        raw_text,
        category,
        rarity_str,
        &item.item_name,
        &item.base_name,
    ) else {
        return Err(ProfitCraftReport {
            verdict: ProfitCraftVerdict::Unavailable,
            verdict_summary:
                "Offline market pricing is only available for non-Unique equipment & jewels."
                    .to_string(),
            ..Default::default()
        });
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
        return Err(ProfitCraftReport {
            verdict: ProfitCraftVerdict::Unavailable,
            verdict_summary: "Offline market pricing could not price this base.".to_string(),
            ..Default::default()
        });
    };
    let (ml_current_price_ex, ml_q25_ex, ml_q75_ex) = v3_pred_to_ex(base_pred, live_div);
    if !ml_current_price_ex.is_finite() || ml_current_price_ex <= 0.0 {
        return Err(ProfitCraftReport {
            verdict: ProfitCraftVerdict::Unavailable,
            verdict_summary: "Baseline market price unavailable.".to_string(),
            ..Default::default()
        });
    }

    Ok(PreparedProfitBaseline {
        category,
        base_ext,
        base_pred,
        live_div,
        ml_current_price_ex,
        ml_q25_ex,
        ml_q75_ex,
    })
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
    let baseline = match prepare_profit_baseline(raw_text, item, economy) {
        Ok(b) => b,
        Err(report) => return report,
    };

    let item_ilvl = if item.ilvl > 0 { item.ilvl } else { 82 };

    // Always evaluate raw unanchored ML moves against `ml_current_price_ex` so every move's
    // `ml_post_price_ex` stays strictly unanchored; when `live_current_price` is supplied,
    // delegate live anchoring exclusively to `reanchor_profit_report_to_live_price`.
    let price_cap = (baseline.live_div * 1500.0).max(baseline.ml_current_price_ex * 25.0 + 500.0);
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

    let group_max_lvl = compute_group_max_levels(&item_pool_mods);
    let base_ctx = BaseMutateContext::from_extract(&baseline.base_ext);
    let mut moves: Vec<ProfitMoveRecommendation> = Vec::with_capacity(20);

    let ctx = RarityEvalCtx {
        pool,
        item,
        weights,
        wallet,
        economy,
        rules_cfg,
        precomputed_eligible,
        category: baseline.category,
        base_ext: &baseline.base_ext,
        base_ctx: &base_ctx,
        base_pred: baseline.base_pred,
        current_price_ex: baseline.ml_current_price_ex,
        price_cap,
        live_div: baseline.live_div,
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
            &baseline.base_ext,
            baseline.base_pred,
            item,
            baseline.ml_current_price_ex,
            price_cap,
            wallet,
            economy,
            baseline.live_div,
            &mut moves,
        );
    }

    // Apply Layer 2 Economic No-Arbitrage & OOD Sanity Gate, sort/summarize, and reanchor if live.
    finalize_profit_report(moves, &baseline, item_ilvl, live_current_price)
}

fn finalize_profit_report(
    mut moves: Vec<ProfitMoveRecommendation>,
    baseline: &PreparedProfitBaseline,
    item_ilvl: u8,
    live_current_price: Option<(f64, f64, f64)>,
) -> ProfitCraftReport {
    for mv in &mut moves {
        apply_ood_and_no_arbitrage_gate(mv, baseline.ml_current_price_ex, item_ilvl);
    }

    let mut report = ProfitCraftReport {
        current_price_ex: baseline.ml_current_price_ex,
        current_q25_ex: baseline.ml_q25_ex,
        current_q75_ex: baseline.ml_q75_ex,
        verdict: ProfitCraftVerdict::Unavailable,
        verdict_summary: String::new(),
        moves,
        current_price_live: false,
        ml_current_price_ex: baseline.ml_current_price_ex,
        live_divine_ex: baseline.live_div,
        item_ilvl,
        verification_in_progress: false,
        probes_completed: 0,
        probes_disproved: 0,
        verification_note: None,
    };
    sort_and_summarize_profit_report(&mut report, true);
    if let Some((lf, lq25, lq75)) = live_current_price
        && lf.is_finite()
        && lf > 0.0
    {
        reanchor_profit_report_to_live_price(&mut report, lf, lq25, lq75, baseline.live_div);
    }
    report
}

fn eval_magic_rarity_moves(ctx: &RarityEvalCtx<'_>, moves: &mut Vec<ProfitMoveRecommendation>) {
    eval_magic_augment_profit(ctx, moves);
    eval_magic_regal_profit(ctx, moves);
    evaluate_magic_essences_profit(
        ctx.base_ext,
        ctx.base_ctx,
        ctx.base_pred,
        ctx.pool,
        ctx.item,
        ctx.existing_groups,
        ctx.tier_ranks,
        ctx.base_bucket,
        ctx.current_price_ex,
        ctx.price_cap,
        ctx.wallet,
        ctx.economy,
        ctx.live_div,
        ctx.rules_cfg,
        moves,
    );
}

fn eval_magic_augment_profit(ctx: &RarityEvalCtx<'_>, moves: &mut Vec<ProfitMoveRecommendation>) {
    let open_magic = ctx.item.open_affix_slots();
    if open_magic.is_empty() {
        return;
    }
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
        validate_action(ctx.item, &CraftAction::Augment(orb), *ctx.rules_cfg).legal
            && resolve_mats_cost(&[(orb_name, 1)], ctx.wallet, ctx.economy, ctx.live_div).is_some()
    })
    .collect();
    if aug_specs.is_empty() {
        return;
    }

    let magic_strata = build_side_strata(
        ctx.item,
        ctx.base_ext,
        ctx.base_ctx,
        ctx.base_pred,
        None,
        (open_magic.len() == 1).then_some(open_magic[0]),
        ctx.item_pool_mods,
        false,
        ctx.live_div,
        ctx.price_cap,
    );
    for (orb, orb_name, label) in aug_specs {
        if let Some(rec) = evaluate_stratified_single_roll(
            ctx.item,
            label,
            &[(orb_name, 1)],
            ctx.item_pool_mods,
            ctx.group_max_lvl,
            &magic_strata,
            &open_magic,
            orb_level_floor(orb),
            ctx.current_price_ex,
            ctx.wallet,
            ctx.economy,
            ctx.live_div,
            "✓ Safe: adds 1 Magic mod",
        ) {
            moves.push(rec);
        }
    }
}

fn eval_magic_regal_profit(ctx: &RarityEvalCtx<'_>, moves: &mut Vec<ProfitMoveRecommendation>) {
    let open_rare = ctx.item.open_rare_affix_slots();
    if open_rare.is_empty() {
        return;
    }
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
        validate_action(ctx.item, &action, *ctx.rules_cfg).legal
            && resolve_mats_cost(&[(orb_name, 1)], ctx.wallet, ctx.economy, ctx.live_div).is_some()
    })
    .collect();
    if regal_specs.is_empty() {
        return;
    }

    let rare_strata = build_side_strata(
        ctx.item,
        ctx.base_ext,
        ctx.base_ctx,
        ctx.base_pred,
        Some("Rare"),
        (open_rare.len() == 1).then_some(open_rare[0]),
        ctx.item_pool_mods,
        false,
        ctx.live_div,
        ctx.price_cap,
    );
    for (orb, orb_name, label) in regal_specs {
        if let Some(rec) = evaluate_stratified_single_roll(
            ctx.item,
            label,
            &[(orb_name, 1)],
            ctx.item_pool_mods,
            ctx.group_max_lvl,
            &rare_strata,
            &open_rare,
            orb_level_floor(orb),
            ctx.current_price_ex,
            ctx.wallet,
            ctx.economy,
            ctx.live_div,
            "✓ Safe: upgrades Magic to Rare (+1 random mod)",
        ) {
            moves.push(rec);
        }
    }
}

const RARE_EXALT_TIERS: [(CurrencyOrb, &str, &str); 3] = [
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

struct OpenBonePlan<'a> {
    floor: Option<u8>,
    slots: Vec<AffixSlot>,
    lord: Option<AbyssalLordOmen>,
    lbl: String,
    mats: Vec<(&'a str, u32)>,
}

fn eval_rare_rarity_moves(ctx: &RarityEvalCtx<'_>, moves: &mut Vec<ProfitMoveRecommendation>) {
    let open_rare = ctx.item.open_rare_affix_slots();

    // 1. Exalt / Greater Exalt / Perfect Exalt × {None, Sinistral, Dextral, GE, Catalysing, Legacy Homogenising}
    if !open_rare.is_empty() {
        eval_rare_exalt_moves(ctx, &open_rare, moves);
    }

    // Shared lazy stripped-mod `(V3RawExtract, BaseMutateContext)` cache across all Rare evaluators!
    let mut stripped_cache = StrippedExtsCache::new(ctx.base_ext, ctx.base_ctx);

    // 2. Abyssal Bones (open or full 6-mod Rare) OR Well of Souls Unveil (+ Abyssal Echoes)
    if !ctx.item.item_type.eq_ignore_ascii_case("Jewel") {
        eval_rare_bone_and_unveil_moves(ctx, &open_rare, &mut stripped_cache, moves);
    }

    // 3. Chaos / Greater Chaos / Perfect Chaos + Omen of Whittling + Erasure
    evaluate_whittling_and_erasure_profit(
        &mut stripped_cache,
        ctx.base_pred,
        ctx.pool,
        ctx.item,
        ctx.precomputed_eligible,
        ctx.item_pool_mods,
        ctx.existing_groups,
        ctx.weights,
        ctx.base_bucket,
        ctx.current_price_ex,
        ctx.price_cap,
        ctx.wallet,
        ctx.economy,
        ctx.live_div,
        ctx.rules_cfg,
        moves,
    );

    // 4. Top market-demand Perfect & Corrupted Essences (× {None, Sinistral/Dextral Crystallisation})
    evaluate_perfect_essences_profit(
        &mut stripped_cache,
        ctx.base_pred,
        ctx.pool,
        ctx.item,
        ctx.existing_groups,
        ctx.base_bucket,
        ctx.current_price_ex,
        ctx.price_cap,
        ctx.wallet,
        ctx.economy,
        ctx.live_div,
        ctx.rules_cfg,
        moves,
    );

    // 5. Fracturing Orb EV (exact uniform averaging across fracturable mods)
    evaluate_fracturing_orb_profit(
        ctx.base_ext,
        ctx.base_pred,
        ctx.item,
        ctx.current_price_ex,
        ctx.price_cap,
        ctx.wallet,
        ctx.economy,
        ctx.live_div,
        ctx.rules_cfg,
        moves,
    );

    // 6. Annulment (Omen of Light to clear weak Desecrated mod + Sinistral/Dextral Annul)
    evaluate_annul_profit(
        &mut stripped_cache,
        ctx.base_pred,
        ctx.item,
        ctx.current_price_ex,
        ctx.price_cap,
        ctx.wallet,
        ctx.economy,
        ctx.live_div,
        ctx.rules_cfg,
        moves,
    );
}

fn eval_rare_exalt_moves(
    ctx: &RarityEvalCtx<'_>,
    open_rare: &[AffixSlot],
    moves: &mut Vec<ProfitMoveRecommendation>,
) {
    let Some(only_side) = pregate_rare_exalt_sides(ctx, open_rare) else {
        return;
    };
    let st = build_side_strata(
        ctx.item,
        ctx.base_ext,
        ctx.base_ctx,
        ctx.base_pred,
        None,
        only_side,
        ctx.item_pool_mods,
        false,
        ctx.live_div,
        ctx.price_cap,
    );

    for (orb, orb_name, base_lbl) in RARE_EXALT_TIERS {
        eval_rare_single_exalts(ctx, &st, open_rare, orb, orb_name, base_lbl, moves);
        eval_rare_greater_exaltation(ctx, &st, open_rare, orb, orb_name, base_lbl, moves);
        eval_rare_catalysing_and_homog_exalts(ctx, &st, open_rare, orb, orb_name, base_lbl, moves);
    }
}

fn pregate_rare_exalt_sides(
    ctx: &RarityEvalCtx<'_>,
    open_rare: &[AffixSlot],
) -> Option<Option<AffixSlot>> {
    let mut need_p = false;
    let mut need_s = false;
    let mut any_legal = false;
    let mark_slots = |slots: &[AffixSlot], np: &mut bool, ns: &mut bool| {
        if slots.contains(&AffixSlot::Prefix) {
            *np = true;
        }
        if slots.contains(&AffixSlot::Suffix) {
            *ns = true;
        }
    };

    for (orb, orb_name, _) in RARE_EXALT_TIERS {
        pregate_exalt_tier_sides(
            ctx,
            open_rare,
            orb,
            orb_name,
            &mut any_legal,
            &mut need_p,
            &mut need_s,
        );
        if ctx.item.quality > 0
            && ctx
                .item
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
            if validate_action(ctx.item, &cat_action, *ctx.rules_cfg).legal
                && resolve_mats_cost(
                    &[(orb_name, 1), ("Omen of Catalysing Exaltation", 1)],
                    ctx.wallet,
                    ctx.economy,
                    ctx.live_div,
                )
                .is_some()
            {
                any_legal = true;
                mark_slots(open_rare, &mut need_p, &mut need_s);
            }
        }
        if ctx.rules_cfg.allow_legacy_standard_omens {
            let homog_action = CraftAction::Exalt {
                orb,
                omens: ExaltOmens {
                    side: None,
                    greater_exaltation: false,
                    catalysing: false,
                    legacy_homogenising: true,
                },
            };
            if validate_action(ctx.item, &homog_action, *ctx.rules_cfg).legal
                && resolve_mats_cost(
                    &[(orb_name, 1), ("Omen of Homogenising Exaltation", 1)],
                    ctx.wallet,
                    ctx.economy,
                    ctx.live_div,
                )
                .is_some()
            {
                any_legal = true;
                mark_slots(open_rare, &mut need_p, &mut need_s);
            }
        }
    }

    if !any_legal {
        return None;
    }
    Some(match (need_p, need_s) {
        (true, false) => Some(AffixSlot::Prefix),
        (false, true) => Some(AffixSlot::Suffix),
        _ => (open_rare.len() == 1).then_some(open_rare[0]),
    })
}

fn pregate_exalt_tier_sides(
    ctx: &RarityEvalCtx<'_>,
    open_rare: &[AffixSlot],
    orb: CurrencyOrb,
    orb_name: &str,
    any_legal: &mut bool,
    need_p: &mut bool,
    need_s: &mut bool,
) {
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
        if !validate_action(ctx.item, &action, *ctx.rules_cfg).legal {
            continue;
        }
        let mats: Vec<(&str, u32)> = match side {
            None => vec![(orb_name, 1)],
            Some(SideOmen::Sinistral) => vec![(orb_name, 1), ("Omen of Sinistral Exaltation", 1)],
            Some(SideOmen::Dextral) => vec![(orb_name, 1), ("Omen of Dextral Exaltation", 1)],
        };
        if resolve_mats_cost(&mats, ctx.wallet, ctx.economy, ctx.live_div).is_some() {
            *any_legal = true;
            match side {
                Some(SideOmen::Sinistral) => *need_p = true,
                Some(SideOmen::Dextral) => *need_s = true,
                None => {
                    if open_rare.contains(&AffixSlot::Prefix) {
                        *need_p = true;
                    }
                    if open_rare.contains(&AffixSlot::Suffix) {
                        *need_s = true;
                    }
                }
            }
        }
    }

    for ge_side in [None, Some(SideOmen::Sinistral), Some(SideOmen::Dextral)] {
        let (ge_p, ge_s) = match ge_side {
            None => (ctx.item.open_prefixes, ctx.item.open_suffixes),
            Some(SideOmen::Sinistral) => {
                if open_rare.len() < 2 {
                    continue;
                }
                (ctx.item.open_prefixes, 0)
            }
            Some(SideOmen::Dextral) => {
                if open_rare.len() < 2 {
                    continue;
                }
                (0, ctx.item.open_suffixes)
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
        if !validate_action(ctx.item, &action, *ctx.rules_cfg).legal {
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
        if resolve_mats_cost(&mats, ctx.wallet, ctx.economy, ctx.live_div).is_some() {
            *any_legal = true;
            if ge_p > 0 {
                *need_p = true;
            }
            if ge_s > 0 {
                *need_s = true;
            }
        }
    }
}

fn eval_rare_single_exalts(
    ctx: &RarityEvalCtx<'_>,
    st: &SideStrata,
    open_rare: &[AffixSlot],
    orb: CurrencyOrb,
    orb_name: &str,
    base_lbl: &str,
    moves: &mut Vec<ProfitMoveRecommendation>,
) {
    let floor = orb_level_floor(orb);
    for side in [None, Some(SideOmen::Sinistral), Some(SideOmen::Dextral)] {
        if side.is_some() && open_rare.len() < 2 {
            continue;
        }
        let slots: Vec<AffixSlot> = match side {
            Some(SideOmen::Sinistral) => vec![AffixSlot::Prefix],
            Some(SideOmen::Dextral) => vec![AffixSlot::Suffix],
            None => open_rare.to_vec(),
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
        if !validate_action(ctx.item, &action, *ctx.rules_cfg).legal {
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
            ctx.item,
            &lbl,
            &mats,
            ctx.item_pool_mods,
            ctx.group_max_lvl,
            st,
            &slots,
            floor,
            ctx.current_price_ex,
            ctx.wallet,
            ctx.economy,
            ctx.live_div,
            risk,
        ) {
            moves.push(rec);
        }
    }
}

fn eval_rare_greater_exaltation(
    ctx: &RarityEvalCtx<'_>,
    st: &SideStrata,
    open_rare: &[AffixSlot],
    orb: CurrencyOrb,
    orb_name: &str,
    base_lbl: &str,
    moves: &mut Vec<ProfitMoveRecommendation>,
) {
    let floor = orb_level_floor(orb);
    for ge_side in [None, Some(SideOmen::Sinistral), Some(SideOmen::Dextral)] {
        let (ge_p, ge_s) = match ge_side {
            None => (ctx.item.open_prefixes, ctx.item.open_suffixes),
            Some(SideOmen::Sinistral) => {
                if open_rare.len() < 2 {
                    continue;
                }
                (ctx.item.open_prefixes, 0)
            }
            Some(SideOmen::Dextral) => {
                if open_rare.len() < 2 {
                    continue;
                }
                (0, ctx.item.open_suffixes)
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
        if !validate_action(ctx.item, &action, *ctx.rules_cfg).legal {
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
            ctx.item,
            &lbl,
            &mats,
            ctx.item_pool_mods,
            ctx.group_max_lvl,
            st,
            ge_p,
            ge_s,
            floor,
            ctx.current_price_ex,
            ctx.price_cap,
            ctx.wallet,
            ctx.economy,
            ctx.live_div,
        ) {
            moves.push(rec);
        }
    }
}

fn eval_rare_catalysing_and_homog_exalts(
    ctx: &RarityEvalCtx<'_>,
    st: &SideStrata,
    open_rare: &[AffixSlot],
    orb: CurrencyOrb,
    orb_name: &str,
    base_lbl: &str,
    moves: &mut Vec<ProfitMoveRecommendation>,
) {
    let floor = orb_level_floor(orb);
    if ctx.item.quality > 0
        && let Some(cat_kind) = ctx.item.catalyst_kind.as_deref()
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
        if !want_tags.is_empty() && validate_action(ctx.item, &cat_action, *ctx.rules_cfg).legal {
            let cat_mods: Vec<MarketMod<'_>> = ctx
                .item_pool_mods
                .iter()
                .filter(|mm| {
                    ctx.pool
                        .mod_tags_iter(mm.em.mod_entry)
                        .any(|mt| want_tags.iter().any(|w| mt.eq_ignore_ascii_case(w)))
                })
                .cloned()
                .collect();
            if !cat_mods.is_empty() && cat_mods.len() < ctx.item_pool_mods.len() {
                let cat_max_lvl = compute_group_max_levels(&cat_mods);
                if let Some(rec) = evaluate_stratified_single_roll(
                    ctx.item,
                    &format!("{base_lbl} + Catalysing Exaltation"),
                    &[(orb_name, 1), ("Omen of Catalysing Exaltation", 1)],
                    &cat_mods,
                    &cat_max_lvl,
                    st,
                    open_rare,
                    floor,
                    ctx.current_price_ex,
                    ctx.wallet,
                    ctx.economy,
                    ctx.live_div,
                    &format!(
                        "Consumes {}% {cat_kind} Catalyst quality to target matching mods",
                        ctx.item.quality
                    ),
                ) {
                    moves.push(rec);
                }
            }
        }
    }

    if ctx.rules_cfg.allow_legacy_standard_omens {
        let homog_tags = collect_item_homogenising_tags(ctx.item);
        let homog_action = CraftAction::Exalt {
            orb,
            omens: ExaltOmens {
                side: None,
                greater_exaltation: false,
                catalysing: false,
                legacy_homogenising: true,
            },
        };
        if !homog_tags.is_empty() && validate_action(ctx.item, &homog_action, *ctx.rules_cfg).legal
        {
            let raw_cands: Vec<&CraftMod> =
                ctx.item_pool_mods.iter().map(|m| m.em.mod_entry).collect();
            let kept = filter_homogenising_pool_with_pool(&raw_cands, &homog_tags, Some(ctx.pool));
            if !kept.is_empty() && kept.len() < raw_cands.len() {
                let kept_ids: HashSet<&str> = kept.into_iter().map(|m| m.id.as_str()).collect();
                let homog_mods: Vec<MarketMod<'_>> = ctx
                    .item_pool_mods
                    .iter()
                    .filter(|m| kept_ids.contains(m.em.mod_entry.id.as_str()))
                    .cloned()
                    .collect();
                let homog_max = compute_group_max_levels(&homog_mods);
                if let Some(rec) = evaluate_stratified_single_roll(
                    ctx.item,
                    &format!("{base_lbl} + Homogenising Exaltation"),
                    &[(orb_name, 1), ("Omen of Homogenising Exaltation", 1)],
                    &homog_mods,
                    &homog_max,
                    st,
                    open_rare,
                    floor,
                    ctx.current_price_ex,
                    ctx.wallet,
                    ctx.economy,
                    ctx.live_div,
                    "Legacy Standard: restricts Exalt to matching mod tags",
                ) {
                    moves.push(rec);
                }
            }
        }
    }
}

fn eval_rare_bone_and_unveil_moves(
    ctx: &RarityEvalCtx<'_>,
    open_rare: &[AffixSlot],
    stripped_cache: &mut StrippedExtsCache<'_>,
    moves: &mut Vec<ProfitMoveRecommendation>,
) {
    let mut bone_pool: Vec<MarketMod<'_>> = Vec::with_capacity(ctx.item_pool_mods.len() + 32);
    bone_pool.extend_from_slice(ctx.item_pool_mods);
    let veiled_mods = build_market_mods(
        ctx.precomputed_eligible.iter().filter(|em| {
            em.mod_entry.pool == ModPoolKind::Veiled
                && (em.mod_entry.group.is_empty()
                    || !ctx.existing_groups.contains(em.mod_entry.group.as_str()))
        }),
        ctx.weights,
        &ctx.item.item_type,
        ctx.base_bucket,
    );
    bone_pool.extend(veiled_mods);
    let bone_max_lvl = compute_group_max_levels(&bone_pool);

    if ctx.item.has_unrevealed_desecrated() {
        eval_rare_unveil_moves(ctx, &bone_pool, &bone_max_lvl, moves);
    } else if !ctx.item.has_desecrated() {
        let (pres_name, anc_name) =
            abyssal_bone_names_for_category(ctx.category, &ctx.item.item_type);
        if !open_rare.is_empty() {
            eval_rare_open_bone_moves(
                ctx,
                open_rare,
                &bone_pool,
                &bone_max_lvl,
                pres_name,
                anc_name,
                moves,
            );
        } else {
            evaluate_full_rare_bones_profit(
                stripped_cache,
                ctx.base_pred,
                ctx.item,
                &bone_pool,
                &bone_max_lvl,
                pres_name,
                anc_name,
                ctx.current_price_ex,
                ctx.price_cap,
                ctx.wallet,
                ctx.economy,
                ctx.live_div,
                ctx.rules_cfg,
                moves,
            );
        }
    }
}

fn eval_rare_unveil_moves(
    ctx: &RarityEvalCtx<'_>,
    bone_pool: &[MarketMod<'_>],
    bone_max_lvl: &GroupMaxLevels<'_>,
    moves: &mut Vec<ProfitMoveRecommendation>,
) {
    let plain_unveil_ok = validate_action(
        ctx.item,
        &CraftAction::DesecrateUnveil {
            omens: DesecrateUnveilOmens {
                abyssal_echoes: false,
            },
        },
        *ctx.rules_cfg,
    )
    .legal
        && resolve_mats_cost(&[], ctx.wallet, ctx.economy, ctx.live_div).is_some();
    let echoes_unveil_ok = validate_action(
        ctx.item,
        &CraftAction::DesecrateUnveil {
            omens: DesecrateUnveilOmens {
                abyssal_echoes: true,
            },
        },
        *ctx.rules_cfg,
    )
    .legal
        && resolve_mats_cost(
            &[("Omen of Abyssal Echoes", 1)],
            ctx.wallet,
            ctx.economy,
            ctx.live_div,
        )
        .is_some();

    if !plain_unveil_ok && !echoes_unveil_ok {
        return;
    }
    let unrev_slot = ctx
        .item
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
        ctx.item,
        ctx.base_ext,
        ctx.base_ctx,
        ctx.base_pred,
        None,
        unveil_only_side,
        bone_pool,
        true,
        ctx.live_div,
        ctx.price_cap,
    );
    if plain_unveil_ok
        && let Some(rec) = evaluate_unveil_bone_profit(
            ctx.item,
            "Well of Souls Unveil",
            &[],
            bone_pool,
            bone_max_lvl,
            &unveil_strata,
            &unveil_slots,
            None,
            3,
            ctx.current_price_ex,
            ctx.wallet,
            ctx.economy,
            ctx.live_div,
            "✓ Safe: unveils 3 Desecrated choices at Well of Souls",
        )
    {
        moves.push(rec);
    }
    if echoes_unveil_ok
        && let Some(rec) = evaluate_unveil_echoes_profit(
            ctx.item,
            "Well of Souls Unveil + Omen of Abyssal Echoes",
            &[("Omen of Abyssal Echoes", 1)],
            bone_pool,
            bone_max_lvl,
            &unveil_strata,
            &unveil_slots,
            None,
            ctx.current_price_ex,
            ctx.wallet,
            ctx.economy,
            ctx.live_div,
        )
    {
        moves.push(rec);
    }
}

fn collect_open_bone_plans<'a>(
    ctx: &RarityEvalCtx<'_>,
    open_rare: &[AffixSlot],
    bone_pool: &[MarketMod<'_>],
    pres_name: &'a str,
    anc_name: &'a str,
) -> (Vec<OpenBonePlan<'a>>, bool, bool) {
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
                && mod_matches_abyssal_lord_with_pool(m.em.mod_entry, l, Some(ctx.pool))
        }) {
            lord_opts.push(Some(l));
        }
    }

    let mut open_plans: Vec<OpenBonePlan<'a>> = Vec::new();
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
                None => open_rare.to_vec(),
            };
            for &lord in &lord_opts {
                let action = CraftAction::DesecrateApply {
                    bone: tier,
                    omens: DesecrateApplyOmens {
                        necromancy: necro,
                        lord,
                    },
                };
                if !validate_action(ctx.item, &action, *ctx.rules_cfg).legal {
                    continue;
                }
                let mut mats: Vec<(&'a str, u32)> = vec![(bone_name, 1)];
                let mut lbl = bone_name.to_string();
                if let Some(s) = necro {
                    let (m_name, s_lbl) = match s {
                        SideOmen::Sinistral => {
                            ("Omen of Sinistral Necromancy", "Sinistral Necromancy")
                        }
                        SideOmen::Dextral => ("Omen of Dextral Necromancy", "Dextral Necromancy"),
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
                if resolve_mats_cost(&mats, ctx.wallet, ctx.economy, ctx.live_div).is_none() {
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
    (open_plans, need_bone_p, need_bone_s)
}

fn eval_rare_open_bone_moves(
    ctx: &RarityEvalCtx<'_>,
    open_rare: &[AffixSlot],
    bone_pool: &[MarketMod<'_>],
    bone_max_lvl: &GroupMaxLevels<'_>,
    pres_name: &str,
    anc_name: &str,
    moves: &mut Vec<ProfitMoveRecommendation>,
) {
    let (open_plans, need_bone_p, need_bone_s) =
        collect_open_bone_plans(ctx, open_rare, bone_pool, pres_name, anc_name);
    if open_plans.is_empty() {
        return;
    }

    let bone_only_side = match (need_bone_p, need_bone_s) {
        (true, false) => Some(AffixSlot::Prefix),
        (false, true) => Some(AffixSlot::Suffix),
        _ => (open_rare.len() == 1).then_some(open_rare[0]),
    };
    let bone_strata = build_side_strata(
        ctx.item,
        ctx.base_ext,
        ctx.base_ctx,
        ctx.base_pred,
        None,
        bone_only_side,
        bone_pool,
        true,
        ctx.live_div,
        ctx.price_cap,
    );
    for plan in open_plans {
        let lord_pool_owned: Vec<MarketMod<'_>>;
        let lord_max_owned: GroupMaxLevels<'_>;
        let (use_pool, use_max) = if let Some(l) = plan.lord {
            lord_pool_owned = bone_pool
                .iter()
                .filter(|m| mod_matches_abyssal_lord_with_pool(m.em.mod_entry, l, Some(ctx.pool)))
                .cloned()
                .collect();
            if lord_pool_owned.is_empty() {
                continue;
            }
            lord_max_owned = compute_group_max_levels(&lord_pool_owned);
            (lord_pool_owned.as_slice(), &lord_max_owned)
        } else {
            (bone_pool, bone_max_lvl)
        };
        if let Some(rec) = evaluate_unveil_bone_profit(
            ctx.item,
            &plan.lbl,
            &plan.mats,
            use_pool,
            use_max,
            &bone_strata,
            &plan.slots,
            plan.floor,
            3,
            ctx.current_price_ex,
            ctx.wallet,
            ctx.economy,
            ctx.live_div,
            "✓ Safe: adds 1 Desecrated mod (pick best of 3 at Well of Souls)",
        ) {
            moves.push(rec);
        }
    }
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
