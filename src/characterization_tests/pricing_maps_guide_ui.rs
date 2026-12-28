//! Phase 1 Characterization Tests — Pricing, Maps, Guide, Affix & Pure UI Contracts.
//!
//! Locks down deterministic, offline, GTK-free domain contracts across:
//! 1. `src/price/` (`estimator`, `model_v3`, `trade_api`, `economy`, `wealth`)
//! 2. `src/maps/` (`regex`, `session`, `tablet`)
//! 3. `src/guide.rs` & `src/affix.rs`
//! 4. `src/ui/` (`theme`, `scaling`, `tooltip_style`, `tooltip_content`, pure `format`)

use crate::affix::{
    base_affix_caps, classify_affix_type, classify_affix_type_for_class, count_open_affixes,
    max_affix_caps_from_raw, rank_item_affixes,
};
use crate::config::{PriceConfig, UiConfig};
use crate::guide::{
    BuildSnapshotLite, ParsedGuide, ParsedGuideSkillGroup, ParsedGuideStage, ResolvedGemMeta,
    ResolvedNodeMeta, compute_guide_progress, evaluate_item_against_guide, humanize_gem_id,
    normalize_pob_slot, parse_pob_xml_guide, pick_stage_index,
};
use crate::maps::regex::{
    BuildRegexContext, DefenseProfile, MAX_POE2_REGEX_LEN, RegexCompileRequest, RegexMode,
    compile_regex, default_selection_for_build, matches_poe2_search_query, rules_for_mode,
};
use crate::maps::session::{
    ClientLogEvent, DROP_DEDUP_WINDOW_SECS, MIN_COMPLETED_MAP_SECS, PORTAL_RESUME_WINDOW_SECS,
    STALE_LIVE_TIMER_SECS, SessionTracker, ZoneKind, classify_zone, local_civil_to_utc_epoch,
    parse_client_log_line, parse_poe_log_timestamp, parse_poe_log_timestamp_local,
};
use crate::maps::tablet::{
    RelicShape, TabletMechanic, TabletRelicKind, TabletTier, TabletVerdict,
    evaluate_tablet_or_relic, is_tablet_or_relic,
};
use crate::pob::parse_item_header;
use crate::price::economy::{
    EconomySnapshot, ExchangeItemEntry, UniqueBucket, parse_poe_ninja_overview,
    parse_poe2scout_uniques,
};
use crate::price::estimator::{
    CurrencyRates, EstimatorParams, ItemFeatures, MarketListing, estimate_market_price,
    estimate_offline_price, map_item_class_to_category,
};
use crate::price::model_v3::evaluate_v3_from_clipboard;
use crate::price::trade_api::{
    TradeRateLimiter, TradeStatsIndex, build_default_filters, build_trade_listing_web_url,
    build_trade_query, build_trade_query_web_url,
};
use crate::price::wealth::{
    CharacterWealth, SellStrictness, compute_sell_threshold_ex, evaluate_sell_decision,
};
use crate::types::{
    AffixTier, AffixType, ComparisonResult, ItemMeta, ItemProps, ItemRarity, ModKind,
    PriceConfidence, PriceEstimate, PriceQueryOptions, PriceSource, RankedAffix, RawMod,
    ReforgeEvInfo, SellabilityInfo, SlotDecision, SlotEvaluation, SlotVerdict, StatDeltas,
    WaystoneModRisk, WaystoneReport, WaystoneSeverity, WaystoneVerdict,
};
use crate::ui::format::{
    MarketLiquidity, PriceCertainty, classify_price_certainty, format_price_alt, format_price_ex,
    format_price_pill_text, format_price_range, format_sell_threshold_hint, has_price_spread,
    key_changes,
};
use crate::ui::theme::{build_css, build_css_scaled, scale_cached_base_css};
use crate::ui::tooltip_content::{
    RichTooltip, canonical_glossary_key, explain_affix, explain_control, explain_craft_tab_button,
    explain_hero_kpi, explain_modifier_line, explain_price_kpi, explain_price_pill,
    explain_prop_chip, explain_reforge_ev, explain_section_header, explain_table_column,
    explain_tablet_relic_report, explain_waystone_kpi, glossary_short_label, glossary_tooltip,
    parse_rich_text, parse_rich_text_filtered,
};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

// =============================================================================
// Shared Test Helpers
// =============================================================================

fn build_offline_trade_stats_index() -> TradeStatsIndex {
    let payload = json!({
        "result": [
            {
                "id": "pseudo",
                "entries": [
                    { "id": "pseudo.pseudo_total_life", "text": "+# total maximum Life" },
                    { "id": "pseudo.pseudo_total_elemental_resistance", "text": "+#% total Elemental Resistance" },
                    { "id": "pseudo.pseudo_total_chaos_resistance", "text": "+#% total Chaos Resistance" },
                    { "id": "pseudo.pseudo_total_attributes", "text": "+# total Attributes" }
                ]
            },
            {
                "id": "implicit",
                "entries": [
                    { "id": "implicit.stat_2582079000", "text": "Has # Charm Slot" },
                    { "id": "implicit.stat_2901986750", "text": "+#% to all Elemental Resistances" }
                ]
            },
            {
                "id": "explicit",
                "entries": [
                    { "id": "explicit.stat_jewel_max_es", "text": "#% increased maximum Energy Shield" },
                    { "id": "explicit.stat_jewel_max_life", "text": "#% increased maximum Life" },
                    { "id": "explicit.stat_bow_dmg", "text": "#% increased Damage with Bow Skills" },
                    { "id": "explicit.stat_cannot_freeze", "text": "Cannot be Frozen" },
                    { "id": "explicit.stat_upgrades_radius_large", "text": "Upgrades Radius to Large" },
                    { "id": "explicit.stat_extra_bolt", "text": "Loads an additional bolt" },
                    { "id": "explicit.stat_gain_extra_cold", "text": "Gain #% of Damage as Extra Cold Damage" }
                ]
            }
        ]
    });
    TradeStatsIndex::from_stats_json(&payload).expect("offline stats index must parse")
}

fn make_listing(
    seller: &str,
    price_ex: f64,
    is_instant: bool,
    age_hours: f64,
    features: ItemFeatures,
) -> MarketListing {
    MarketListing {
        price_ex,
        price_display: format!("{price_ex:.0} Ex"),
        seller_hash: seller.to_string(),
        is_instant,
        is_online: true,
        is_afk: false,
        age_hours,
        age_label: format!("{age_hours:.0}h"),
        features,
        summary: "comp".to_string(),
        listing_url: None,
    }
}

fn strip_css_comments(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        if let Some(end) = rest[start + 2..].find("*/") {
            rest = &rest[start + 2 + end + 2..];
        } else {
            return out;
        }
    }
    out.push_str(rest);
    out
}

fn assert_tooltip_no_em_dash(label: &str, tip: &RichTooltip) {
    assert!(!tip.title.trim().is_empty(), "{label}: empty title");
    assert!(!tip.summary.trim().is_empty(), "{label}: empty summary");
    assert!(
        !tip.title.contains('—'),
        "{label}: em-dash in title {:?}",
        tip.title
    );
    if let Some(ref badge) = tip.badge {
        assert!(
            !badge.contains('—'),
            "{label}: em-dash in badge {:?}",
            badge
        );
    }
    assert!(
        !tip.summary.contains('—'),
        "{label}: em-dash in summary {:?}",
        tip.summary
    );
    for sec in &tip.sections {
        assert!(
            !sec.heading.contains('—'),
            "{label}: em-dash in section heading {:?}",
            sec.heading
        );
        assert!(
            !sec.body.contains('—'),
            "{label}: em-dash in section body {:?}",
            sec.body
        );
    }
    if let Some(ref note) = tip.note {
        assert!(!note.contains('—'), "{label}: em-dash in note {:?}", note);
    }
}

// =============================================================================
// 1. PRICING ENGINE: ItemFeatures::from_clipboard & map_item_class_to_category
// =============================================================================

#[test]
fn pricing_item_features_excludes_runes_and_bonded_mods_from_native_stats() {
    let native_chest = "\
Item Class: Body Armours
Rarity: Rare
Storm Carapace
Expert Waxed Jacket
--------
Armour: 420
Evasion Rating: 410
--------
Requirements:
Level: 42
--------
Sockets: S S J
--------
Item Level: 45
--------
+62 to maximum Life
+28% to Fire Resistance
+24% to Cold Resistance
";

    let socketed_chest = "\
Item Class: Body Armours
Rarity: Rare
Storm Carapace
Expert Waxed Jacket
--------
Armour: 420
Evasion Rating: 410
--------
Requirements:
Level: 42
--------
Sockets: S S J
--------
Item Level: 45
--------
+12% to Lightning Resistance (rune)
+40 to maximum Life (rune)
Bonded: +25% to Fire Resistance
{ Rune Modifier \"Iron Rune\" }
+15% to Cold Resistance
--------
+62 to maximum Life
+28% to Fire Resistance
+24% to Cold Resistance
";

    let clean = ItemFeatures::from_clipboard_light(native_chest);
    let with_runes = ItemFeatures::from_clipboard_light(socketed_chest);

    assert_eq!(clean.category, "armour.chest");
    assert_eq!(clean.sockets, 2, "must count S/A sockets and ignore J");
    assert_eq!(with_runes.sockets, 2);
    assert!((clean.life - 62.0).abs() < 1e-6);
    assert!(
        (with_runes.life - 62.0).abs() < 1e-6,
        "rune life must not inflate native life"
    );
    assert!((clean.total_ele_res - 52.0).abs() < 1e-6);
    assert!(
        (with_runes.total_ele_res - 52.0).abs() < 1e-6,
        "rune & Bonded resists must not inflate native total_ele_res (got {})",
        with_runes.total_ele_res
    );
    assert!((with_runes.pdps - 0.0).abs() < 1e-6);
    assert!((with_runes.edps - 0.0).abs() < 1e-6);
}

#[test]
fn pricing_item_features_parses_weapon_chaos_damage_jewel_es_life_and_status_flags() {
    // Weapon with Physical + Elemental + Chaos Damage
    let chaos_bow = "\
Item Class: Bows
Rarity: Rare
Gloom Song
Gemini Bow
--------
Physical Damage: 80-120
Elemental Damage: 20-40 (augmented)
Chaos Damage: 30-50
Attacks per Second: 1.50
--------
Item Level: 80
--------
+2 to Level of all Projectile Skills
";
    let bow_feat = ItemFeatures::from_clipboard_light(chaos_bow);
    assert_eq!(bow_feat.category, "weapon.bow");
    assert!((bow_feat.pdps - 150.0).abs() < 1e-6, "avg 100 * 1.5 = 150");
    assert!(
        (bow_feat.edps - 105.0).abs() < 1e-6,
        "ele avg 30 + chaos avg 40 = 70; 70 * 1.5 = 105 (got {})",
        bow_feat.edps
    );
    assert!((bow_feat.plus_skills - 2.0).abs() < 1e-6);

    // Pure Chaos Damage weapon
    let chaos_spear = "\
Item Class: Spears
Rarity: Rare
Venom Pike
Hunting Spear
--------
Chaos Damage: 40-80
Attacks per Second: 1.25
--------
Item Level: 75
";
    let spear_feat = ItemFeatures::from_clipboard_light(chaos_spear);
    assert_eq!(spear_feat.category, "weapon.spear");
    assert!(
        (spear_feat.edps - 75.0).abs() < 1e-6,
        "chaos avg 60 * 1.25 = 75"
    );

    // Jewel with % increased maximum Energy Shield & % increased maximum Life
    let jewel_txt = "\
Item Class: Jewels
Rarity: Rare
Mind Shard
Sapphire
--------
Item Level: 80
--------
12% increased maximum Energy Shield
8% increased maximum Life
14% increased Critical Damage Bonus
";
    let jewel_feat = ItemFeatures::from_clipboard_light(jewel_txt);
    assert_eq!(jewel_feat.category, "jewel");
    assert!((jewel_feat.es - 12.0).abs() < 1e-6);
    assert!((jewel_feat.life - 8.0).abs() < 1e-6);
    assert!((jewel_feat.crit - 14.0).abs() < 1e-6);

    // Item status flags: Unidentified, Corrupted, Twice Corrupted, Sanctified, Mirrored
    let unid = ItemFeatures::from_clipboard_light(
        "Item Class: Rings\nRarity: Rare\nGold Ring\n--------\nItem Level: 78\n--------\nUnidentified\n",
    );
    assert!(unid.unidentified);
    assert!(!unid.is_uncraftable());
    assert!((unid.open_affixes - 0.0).abs() < 1e-6);

    let corr = ItemFeatures::from_clipboard_light(
        "Item Class: Rings\nRarity: Rare\nDoom Band\nGold Ring\n--------\nItem Level: 78\n--------\nCorrupted\n",
    );
    assert!(corr.corrupted);
    assert!(corr.is_uncraftable());

    let dbl_corr = ItemFeatures::from_clipboard_light(
        "Item Class: Rings\nRarity: Rare\nDoom Band\nGold Ring\n--------\nItem Level: 78\n--------\nTwice Corrupted\n",
    );
    assert!(dbl_corr.corrupted);
    assert!(dbl_corr.is_uncraftable());

    let sanct = ItemFeatures::from_clipboard_light(
        "Item Class: Rings\nRarity: Rare\nDoom Band\nGold Ring\n--------\nItem Level: 78\n--------\nSanctified\n",
    );
    assert!(sanct.sanctified);
    assert!(sanct.is_uncraftable());

    let mirrored = ItemFeatures::from_clipboard_light(
        "Item Class: Rings\nRarity: Rare\nDoom Band\nGold Ring\n--------\nItem Level: 78\n--------\nMirrored\n",
    );
    assert!(mirrored.mirrored);
    assert!(mirrored.is_uncraftable());
}

#[test]
fn pricing_map_item_class_to_category_covers_poe2_classes() {
    let expected = [
        ("Charms", "flask.charm"),
        ("Charm", "flask.charm"),
        ("Life Flasks", "flask.life"),
        ("Life Flask", "flask.life"),
        ("Mana Flasks", "flask.mana"),
        ("Mana Flask", "flask.mana"),
        ("Bucklers", "armour.buckler"),
        ("Foci", "armour.focus"),
        ("Focus", "armour.focus"),
        ("Quarterstaves", "weapon.warstaff"),
        ("Warstaves", "weapon.warstaff"),
        ("Staves", "weapon.staff"),
        ("Staff", "weapon.staff"),
        ("Spears", "weapon.spear"),
        ("Talismans", "weapon.talisman"),
        ("Waystones", "map.waystone"),
        ("Jewels", "jewel"),
    ];
    for (cls, slug) in expected {
        assert_eq!(
            map_item_class_to_category(cls),
            slug,
            "unexpected category slug for Item Class {cls:?}"
        );
    }
}

// =============================================================================
// 2. PRICING ENGINE: estimate_offline_price & estimate_market_price
// =============================================================================

#[test]
fn pricing_offline_and_market_enforce_strict_rare_prior_gating() {
    let rates = CurrencyRates {
        divine_ex: 100.0,
        chaos_ex: 3.0,
    };

    let unique_feat = ItemFeatures {
        category: "armour.chest".to_string(),
        base_type: "Expert Hexer's Robe".to_string(),
        is_unique: true,
        ilvl: 82,
        ..Default::default()
    };
    let unid_rare = ItemFeatures {
        category: "armour.boots".to_string(),
        base_type: "Expert Feathered Sandals".to_string(),
        is_unique: false,
        unidentified: true,
        ilvl: 82,
        ..Default::default()
    };
    let waystone = ItemFeatures {
        category: "map.waystone".to_string(),
        base_type: "Waystone (Tier 15)".to_string(),
        ilvl: 80,
        ..Default::default()
    };
    let charm = ItemFeatures {
        category: "flask.charm".to_string(),
        base_type: "Thawing Charm".to_string(),
        ilvl: 75,
        ..Default::default()
    };

    for (label, feat) in [
        ("Unique", &unique_feat),
        ("Unidentified Rare", &unid_rare),
        ("Waystone", &waystone),
        ("Charm", &charm),
    ] {
        assert!(
            estimate_offline_price(feat, &rates).is_none(),
            "{label} must never receive a Rare equipment offline prior"
        );
        // Live market estimation on non-prior categories must rely 100% on live listings (`live_weight == 1.0`)
        let comps: Vec<MarketListing> = (0..4)
            .map(|i| make_listing(&format!("s{i}"), 40.0 + i as f64, true, 2.0, feat.clone()))
            .collect();
        let out = estimate_market_price(feat, &comps, &rates, &EstimatorParams::default());
        assert!(out.ok, "{label} market estimate must succeed");
        assert!(
            (out.live_weight - 1.0).abs() < 1e-6,
            "{label} must not blend with Rare ML prior (live_weight={})",
            out.live_weight
        );
        assert!(
            out.quick_sell_ex <= out.fair_ex && out.fair_ex <= out.patient_ex,
            "{label} quartile ordering violated"
        );
        assert!(
            (38.0..=45.0).contains(&out.fair_ex),
            "{label} fair_ex={} should stay anchored to 40..43 Ex comps",
            out.fair_ex
        );
    }

    // Identified Rare boots SHOULD receive an offline estimate with ordered quartiles
    let rare_boots = ItemFeatures::from_clipboard(
        "\
Item Class: Boots
Rarity: Rare
Gale Stride
Expert Feathered Sandals
--------
Energy Shield: 140
--------
Item Level: 81
--------
30% increased Movement Speed
+75 to maximum Life
+36% to Fire Resistance
+34% to Cold Resistance
",
    );
    let offline = estimate_offline_price(&rare_boots, &rates)
        .expect("identified Rare equipment must receive offline prior");
    assert_eq!(offline.confidence, PriceConfidence::Low);
    assert!(offline.quick_sell_ex > 0.0 && offline.quick_sell_ex <= offline.fair_ex);
    assert!(offline.fair_ex <= offline.patient_ex);
}

#[test]
fn pricing_market_asymmetric_evidence_mass_blocks_stale_asks_and_honors_fresh_and_floor() {
    let rates = CurrencyRates {
        divine_ex: 100.0,
        chaos_ex: 3.0,
    };
    let rare_boots = ItemFeatures::from_clipboard(
        "\
Item Class: Boots
Rarity: Rare
Storm March
Expert Hunting Shoes
--------
Evasion Rating: 240
--------
Item Level: 78
--------
25% increased Movement Speed
+68 to maximum Life
+32% to Fire Resistance
+28% to Cold Resistance
",
    );
    let prior = estimate_offline_price(&rare_boots, &rates)
        .expect("rare boots offline prior")
        .fair_ex;
    assert!(prior.is_finite() && prior > 0.0);

    // A) Stale 10-14d dump-tab asks (2 stale 10d Instant Buyouts and 2 stale 14d AFK asks)
    //    priced 20x above prior must NOT hijack fair_ex upward.
    let stale_high_price = (prior * 20.0).max(500.0);
    let stale_inst_comps: Vec<MarketListing> = (0..2)
        .map(|i| {
            make_listing(
                &format!("stale_inst_{i}"),
                stale_high_price,
                true,
                240.0, // 10 days unsold
                rare_boots.clone(),
            )
        })
        .collect();
    let stale_out = estimate_market_price(
        &rare_boots,
        &stale_inst_comps,
        &rates,
        &EstimatorParams::default(),
    );
    assert!(stale_out.ok);
    assert!(stale_out.quick_sell_ex <= stale_out.fair_ex);
    assert!(stale_out.fair_ex <= stale_out.patient_ex);
    assert!(
        stale_out.fair_ex < stale_high_price * 0.25,
        "stale 10d dump-tab asks ({stale_high_price:.1} Ex) hijacked fair_ex={:.1} Ex (prior={prior:.1})",
        stale_out.fair_ex
    );
    assert!(
        stale_out.live_weight < 0.25,
        "2 stale 10d asks above prior must carry low live_weight (got {:.3})",
        stale_out.live_weight
    );

    let stale_afk_comps: Vec<MarketListing> = (0..2)
        .map(|i| {
            let mut l = make_listing(
                &format!("stale_afk_{i}"),
                stale_high_price,
                false,
                336.0, // 14 days unsold
                rare_boots.clone(),
            );
            l.is_afk = true;
            l
        })
        .collect();
    let stale_afk_out = estimate_market_price(
        &rare_boots,
        &stale_afk_comps,
        &rates,
        &EstimatorParams::default(),
    );
    assert!(stale_afk_out.ok);
    assert!(stale_afk_out.quick_sell_ex <= stale_afk_out.fair_ex);
    assert!(stale_afk_out.fair_ex <= stale_afk_out.patient_ex);
    assert!(
        stale_afk_out.live_weight < 0.05 && stale_afk_out.fair_ex < prior * 2.5,
        "stale 14d AFK asks must barely move prior (fair={:.1}, prior={prior:.1}, live_w={:.3})",
        stale_afk_out.fair_ex,
        stale_afk_out.live_weight
    );

    // B) Fresh Instant Buyout comps at a real market shift pull fair_ex cleanly.
    let fresh_target = (prior * 4.0).max(40.0);
    let fresh_comps: Vec<MarketListing> = (0..8)
        .map(|i| {
            make_listing(
                &format!("fresh_{i}"),
                fresh_target * (0.95 + 0.015 * i as f64),
                true,
                1.5, // 1.5h fresh Instant Buyout
                rare_boots.clone(),
            )
        })
        .collect();
    let fresh_out = estimate_market_price(
        &rare_boots,
        &fresh_comps,
        &rates,
        &EstimatorParams::default(),
    );
    assert!(fresh_out.ok);
    assert!(fresh_out.quick_sell_ex <= fresh_out.fair_ex);
    assert!(fresh_out.fair_ex <= fresh_out.patient_ex);
    assert!(
        fresh_out.live_weight > stale_out.live_weight + 0.30,
        "fresh Instant Buyouts must carry far higher live_weight ({:.3}) than stale asks ({:.3})",
        fresh_out.live_weight,
        stale_out.live_weight
    );
    assert!(
        fresh_out.fair_ex > prior * 2.0,
        "fresh Instant Buyout consensus ({fresh_target:.1} Ex) must pull fair_ex={:.1} Ex above prior={prior:.1} Ex",
        fresh_out.fair_ex
    );

    // C) Flooded 1 Ex commodity floor below prior pulls fair_ex cleanly downward even when old.
    let floor_comps: Vec<MarketListing> = (0..10)
        .map(|i| {
            make_listing(
                &format!("floor_{i}"),
                1.0,
                true,
                240.0, // 10d unsold at 1 Ex is still a real buyable substitute ceiling
                rare_boots.clone(),
            )
        })
        .collect();
    let floor_out = estimate_market_price(
        &rare_boots,
        &floor_comps,
        &rates,
        &EstimatorParams::default(),
    );
    assert!(floor_out.ok);
    assert!(floor_out.quick_sell_ex <= floor_out.fair_ex);
    assert!(floor_out.fair_ex <= floor_out.patient_ex);
    assert!(
        floor_out.fair_ex <= 3.0,
        "flooded 1 Ex commodity floor must pull fair_ex={:.2} Ex down near 1 Ex",
        floor_out.fair_ex
    );
}

#[test]
fn pricing_single_listing_unique_has_non_zero_iqr_protection() {
    let rates = CurrencyRates {
        divine_ex: 100.0,
        chaos_ex: 3.0,
    };
    let unique_amulet = ItemFeatures {
        category: "accessory.amulet".to_string(),
        base_type: "Stellar Amulet".to_string(),
        is_unique: true,
        ilvl: 82,
        ..Default::default()
    };
    let listings = vec![make_listing(
        "solo_seller",
        100.0,
        true,
        3.0,
        unique_amulet.clone(),
    )];
    let out = estimate_market_price(
        &unique_amulet,
        &listings,
        &rates,
        &EstimatorParams::default(),
    );

    assert!(out.ok);
    assert!(
        (out.fair_ex - 100.0).abs() < 1e-3,
        "fair_ex={}",
        out.fair_ex
    );
    assert!(
        out.quick_sell_ex < out.fair_ex * 0.90 && out.patient_ex > out.fair_ex * 1.10,
        "single-listing Unique must preserve protective non-zero IQR band: q25={:.2}, q50={:.2}, q75={:.2}",
        out.quick_sell_ex,
        out.fair_ex,
        out.patient_ex
    );
    assert_eq!(out.confidence, PriceConfidence::Low);
    assert!(out.confidence_pct <= 40);
}

// =============================================================================
// 3. PRICING ENGINE: model_v3
// =============================================================================

#[test]
fn pricing_model_v3_clipboard_is_deterministic_ordered_and_gated() {
    let rare_ring = "\
Item Class: Rings
Rarity: Rare
Loath Loop
Prismatic Ring
--------
Item Level: 82
--------
+10% to all Elemental Resistances (implicit)
--------
+84 to maximum Life
+41% to Fire Resistance
+39% to Lightning Resistance
+22% to Chaos Resistance
+28 to Strength
";
    let p1 = evaluate_v3_from_clipboard(
        rare_ring,
        "accessory.ring",
        "Rare",
        "Loath Loop",
        "Prismatic Ring",
    )
    .expect("v3 must evaluate identified Rare ring");
    let p2 = evaluate_v3_from_clipboard(
        rare_ring,
        "accessory.ring",
        "Rare",
        "Loath Loop",
        "Prismatic Ring",
    )
    .expect("v3 must evaluate deterministically");

    assert_eq!(p1, p2, "v3 evaluation must be 100% deterministic");
    assert!(p1.ref_divine_ex.is_finite() && p1.ref_divine_ex > 1.0);
    assert!(p1.q10_ln.is_finite() && p1.q25_ln.is_finite() && p1.q50_ln.is_finite());
    assert!(p1.q75_ln.is_finite() && p1.q90_ln.is_finite() && p1.nat_q50_ln.is_finite());
    assert!(
        p1.q10_ln <= p1.q25_ln
            && p1.q25_ln <= p1.q50_ln
            && p1.q50_ln <= p1.q75_ln
            && p1.q75_ln <= p1.q90_ln,
        "quantiles must be monotonic: {:?}",
        (p1.q10_ln, p1.q25_ln, p1.q50_ln, p1.q75_ln, p1.q90_ln)
    );
    assert!(p1.family_sigma.is_finite() && p1.family_sigma >= 0.0);
    assert!(p1.cat_sigma.is_finite() && p1.cat_sigma > 0.0);

    // Gating: None for Unique, Relic, Unidentified, and Currency
    assert!(
        evaluate_v3_from_clipboard(
            rare_ring,
            "accessory.ring",
            "Unique",
            "Dream Fragments",
            "Sapphire Ring"
        )
        .is_none(),
        "v3 must return None for Unique"
    );
    assert!(
        evaluate_v3_from_clipboard(
            rare_ring,
            "accessory.ring",
            "Relic",
            "Dream Fragments",
            "Sapphire Ring"
        )
        .is_none(),
        "v3 must return None for Relic"
    );
    let unid_ring = "\
Item Class: Rings
Rarity: Rare
Prismatic Ring
--------
Item Level: 82
--------
Unidentified
";
    assert!(
        evaluate_v3_from_clipboard(
            unid_ring,
            "accessory.ring",
            "Rare",
            "Prismatic Ring",
            "Prismatic Ring"
        )
        .is_none(),
        "v3 must return None for Unidentified Rare"
    );
    let currency = "\
Item Class: Stackable Currency
Rarity: Currency
Divine Orb
--------
Stack Size: 1/20
";
    assert!(
        evaluate_v3_from_clipboard(currency, "currency", "Currency", "Divine Orb", "Divine Orb")
            .is_none(),
        "v3 must return None for Currency"
    );
}

// =============================================================================
// 4. PRICING ENGINE: trade_api (filters, queries, URLs, TradeRateLimiter)
// =============================================================================

#[test]
fn trade_api_campaign_chest_with_runes_caps_req_lvl_and_excludes_runes() {
    let stats_idx = build_offline_trade_stats_index();
    let raw = "\
Item Class: Body Armours
Rarity: Rare
Bramble Coat
Leather Vest
--------
Armour: 85
--------
Requirements:
Level: 24
--------
Sockets: S S
--------
Item Level: 28
--------
+40 to maximum Life (rune)
+18% to Lightning Resistance (rune)
--------
+42 to maximum Life
+26% to Fire Resistance
+12% to Cold Resistance
";
    let hdr = parse_item_header(raw);
    let feat = ItemFeatures::from_clipboard_light(raw);
    let opts = PriceQueryOptions::default();

    let filters = build_default_filters(raw, &hdr, &feat, &stats_idx, &opts);
    let req_lvl = filters
        .iter()
        .find(|f| f.id == "req.lvl_max")
        .expect("campaign chest must include req.lvl_max");
    assert!(
        req_lvl.enabled,
        "req.lvl_max must be auto-enabled on campaign chest"
    );
    assert!(
        req_lvl
            .min_value
            .is_some_and(|v| (40.0..=62.0).contains(&v)),
        "campaign req.lvl_max should clamp into 40..=62, got {:?}",
        req_lvl.min_value
    );

    let enabled_non_req = filters
        .iter()
        .filter(|f| f.enabled && f.id != "req.lvl_max")
        .count();
    assert!(
        enabled_non_req <= 3,
        "must enable at most 3 non-req stat filters, got {enabled_non_req}"
    );

    // Native-only life (42, not 82) and ele res (38, not 56)
    if let Some(life_f) = filters.iter().find(|f| f.id == "pseudo.pseudo_total_life") {
        assert!((life_f.item_value - 42.0).abs() < 1e-6);
    }
    if let Some(res_f) = filters
        .iter()
        .find(|f| f.id == "pseudo.pseudo_total_elemental_resistance")
    {
        assert!((res_f.item_value - 38.0).abs() < 1e-6);
    }

    let query = build_trade_query(&hdr, &feat, &filters, &opts, 0);
    assert_eq!(
        query["query"]["filters"]["trade_filters"]["filters"]["collapse"]["option"],
        "true"
    );
    assert_eq!(
        query["query"]["filters"]["type_filters"]["filters"]["category"]["option"],
        "armour.chest"
    );
    assert_eq!(
        query["query"]["filters"]["type_filters"]["filters"]["rarity"]["option"],
        "nonunique"
    );
    assert!(
        query["query"]["filters"]["req_filters"]["filters"]["lvl"]["max"]
            .as_i64()
            .is_some_and(|v| (40..=62).contains(&v)),
        "req_filters.filters.lvl.max missing in query: {query}"
    );
}

#[test]
fn trade_api_offensive_slots_prioritize_offense_over_generic_attrs_and_resists() {
    let stats_idx = build_offline_trade_stats_index();
    let opts = PriceQueryOptions::default();

    // Wand with Spell Damage + Cast Speed + Crit Chance alongside high Int + Ele Res
    let wand_raw = "\
Item Class: Wands
Rarity: Rare
Doom Spire
Siphoning Wand
--------
Item Level: 81
--------
88% increased Spell Damage
24% increased Cast Speed
42% increased Critical Hit Chance
+34 to Intelligence
+38% to Fire Resistance
+36% to Cold Resistance
";
    let wand_hdr = parse_item_header(wand_raw);
    let wand_feat = ItemFeatures::from_clipboard_light(wand_raw);
    let wand_filters = build_default_filters(wand_raw, &wand_hdr, &wand_feat, &stats_idx, &opts);
    let wand_enabled: Vec<&str> = wand_filters
        .iter()
        .filter(|f| f.enabled)
        .map(|f| f.id.as_str())
        .collect();
    assert_eq!(
        wand_enabled.len(),
        3,
        "enabled wand filters: {wand_enabled:?}"
    );
    assert!(
        !wand_enabled.contains(&"pseudo.pseudo_total_attributes")
            && !wand_enabled.contains(&"pseudo.pseudo_total_elemental_resistance"),
        "Wand must prioritize offensive mods before generic attrs/res: {wand_enabled:?}"
    );

    // Focus with offensive spell mods + generic resists
    let focus_raw = "\
Item Class: Foci
Rarity: Rare
Soul Ward
Expert Plumed Focus
--------
Energy Shield: 90
--------
Item Level: 81
--------
78% increased Spell Damage
22% increased Cast Speed
45% increased Critical Hit Chance
+32 to Intelligence
+36% to Lightning Resistance
+34% to Cold Resistance
";
    let focus_hdr = parse_item_header(focus_raw);
    let focus_feat = ItemFeatures::from_clipboard_light(focus_raw);
    let focus_filters =
        build_default_filters(focus_raw, &focus_hdr, &focus_feat, &stats_idx, &opts);
    let focus_enabled: Vec<&str> = focus_filters
        .iter()
        .filter(|f| f.enabled)
        .map(|f| f.id.as_str())
        .collect();
    assert!(
        !focus_enabled.contains(&"pseudo.pseudo_total_attributes")
            && !focus_enabled.contains(&"pseudo.pseudo_total_elemental_resistance"),
        "Focus must prioritize offensive mods before generic attrs/res: {focus_enabled:?}"
    );

    // Quiver with Bow Damage + Attack Speed + Crit Chance alongside generic Dex + Life
    let quiver_raw = "\
Item Class: Quivers
Rarity: Rare
Arrow Spine
Primed Quiver
--------
Item Level: 81
--------
16% increased Attack Speed
38% increased Critical Hit Chance
42% increased Damage with Bow Skills
+35 to Dexterity
+80 to maximum Life
+35% to Fire Resistance
";
    let quiver_hdr = parse_item_header(quiver_raw);
    let quiver_feat = ItemFeatures::from_clipboard_light(quiver_raw);
    let quiver_filters =
        build_default_filters(quiver_raw, &quiver_hdr, &quiver_feat, &stats_idx, &opts);
    let quiver_enabled: Vec<&str> = quiver_filters
        .iter()
        .filter(|f| f.enabled)
        .map(|f| f.id.as_str())
        .collect();
    assert_eq!(quiver_enabled.len(), 3);
    assert!(
        !quiver_enabled.contains(&"pseudo.pseudo_total_attributes")
            && !quiver_enabled.contains(&"pseudo.pseudo_total_elemental_resistance"),
        "Quiver must prioritize offensive mods before generic attrs/res: {quiver_enabled:?}"
    );

    // Bow with strong pDPS + Attack Speed + Crit alongside generic resists
    let bow_raw = "\
Item Class: Bows
Rarity: Rare
Windrender
Expert Dualstring Bow
--------
Physical Damage: 180-320
Attacks per Second: 1.40
--------
Item Level: 82
--------
18% increased Attack Speed
35% increased Critical Hit Chance
+34 to Dexterity
+38% to Fire Resistance
";
    let bow_hdr = parse_item_header(bow_raw);
    let bow_feat = ItemFeatures::from_clipboard_light(bow_raw);
    let bow_filters = build_default_filters(bow_raw, &bow_hdr, &bow_feat, &stats_idx, &opts);
    let bow_enabled: Vec<&str> = bow_filters
        .iter()
        .filter(|f| f.enabled)
        .map(|f| f.id.as_str())
        .collect();
    assert!(bow_enabled.contains(&"equip.pdps"));
    assert!(
        !bow_enabled.contains(&"pseudo.pseudo_total_attributes")
            && !bow_enabled.contains(&"pseudo.pseudo_total_elemental_resistance"),
        "Bow must prioritize pDPS + offensive mods before generic attrs/res: {bow_enabled:?}"
    );
}

#[test]
fn trade_api_normal_ilvl82_base_belt_charm_slots_jewel_es_boolean_and_misc_filters() {
    let stats_idx = build_offline_trade_stats_index();
    let opts = PriceQueryOptions::default();

    // 1. Normal iLv 82 crafting base
    let base_raw = "\
Item Class: Amulets
Rarity: Normal
Superior Stellar Amulet
--------
Quality: +10%
--------
Item Level: 82
--------
+6 to all Attributes (implicit)
";
    let base_hdr = parse_item_header(base_raw);
    let base_feat = ItemFeatures::from_clipboard_light(base_raw);
    let base_filters = build_default_filters(base_raw, &base_hdr, &base_feat, &stats_idx, &opts);
    let ilvl_f = base_filters
        .iter()
        .find(|f| f.id == "type.ilvl")
        .expect("normal crafting base must include type.ilvl");
    assert!(
        ilvl_f.enabled,
        "type.ilvl must be auto-enabled on Normal iLv 82 base"
    );
    assert_eq!(ilvl_f.min_value, Some(82.0));
    let base_query = build_trade_query(&base_hdr, &base_feat, &base_filters, &opts, 0);
    assert_eq!(base_query["query"]["type"], "Stellar Amulet");
    assert_eq!(
        base_query["query"]["filters"]["type_filters"]["filters"]["rarity"]["option"],
        "normal"
    );
    assert_eq!(
        base_query["query"]["filters"]["type_filters"]["filters"]["ilvl"]["min"],
        82
    );

    // 2. Belt with `Has 2 Charm Slots (implicit)`
    let belt_raw = "\
Item Class: Belts
Rarity: Rare
Viper Clasp
Fine Belt
--------
Item Level: 80
--------
Has 2 Charm Slots (implicit)
--------
+95 to maximum Life
+35% to Fire Resistance
";
    let belt_hdr = parse_item_header(belt_raw);
    let belt_feat = ItemFeatures::from_clipboard_light(belt_raw);
    let belt_filters = build_default_filters(belt_raw, &belt_hdr, &belt_feat, &stats_idx, &opts);
    let charm_f = belt_filters
        .iter()
        .find(|f| f.id == "implicit.stat_2582079000")
        .expect("belt charm slots implicit must be extracted");
    assert!(
        charm_f.enabled,
        "Has 2 Charm Slots (implicit) must be auto-enabled"
    );
    assert!(
        charm_f.is_anchor,
        "Has 2 Charm Slots (implicit) must be an anchor"
    );
    assert_eq!(
        charm_f.min_value,
        Some(2.0),
        "Has 2 Charm Slots must keep exact floor 2.0"
    );

    // 3. Jewel with `12% increased maximum Energy Shield`
    let jewel_raw = "\
Item Class: Jewels
Rarity: Rare
Glimmer Core
Sapphire
--------
Item Level: 80
--------
12% increased maximum Energy Shield
+12% to Fire Resistance
";
    let jewel_hdr = parse_item_header(jewel_raw);
    let jewel_feat = ItemFeatures::from_clipboard_light(jewel_raw);
    let jewel_filters =
        build_default_filters(jewel_raw, &jewel_hdr, &jewel_feat, &stats_idx, &opts);
    let es_f = jewel_filters
        .iter()
        .find(|f| f.id == "explicit.stat_jewel_max_es")
        .expect("jewel % max ES must resolve");
    assert!(
        es_f.enabled,
        "12% increased maximum Energy Shield must be auto-enabled on Jewel"
    );
    assert!((es_f.item_value - 12.0).abs() < 1e-6);

    // 4. Boolean / non-numeric stat lookup & serialization + misc_filters (identified, mirrored, sanctified)
    assert_eq!(
        stats_idx.lookup_mod("Cannot be Frozen").map(|(id, _)| id),
        Some("explicit.stat_cannot_freeze".to_string())
    );
    let bool_raw = "\
Item Class: Boots
Rarity: Rare
Frost Step
Expert Silk Slippers
--------
Item Level: 82
--------
Cannot be Frozen
--------
Mirrored
Sanctified
Unidentified
";
    let bool_hdr = parse_item_header(bool_raw);
    let bool_feat = ItemFeatures::from_clipboard_light(bool_raw);
    assert!(bool_feat.unidentified && bool_feat.mirrored && bool_feat.sanctified);

    let bool_filters = build_default_filters(bool_raw, &bool_hdr, &bool_feat, &stats_idx, &opts);
    let bool_f = bool_filters
        .iter()
        .find(|f| f.id == "explicit.stat_cannot_freeze")
        .expect("boolean stat Cannot be Frozen must be included");
    assert!(
        bool_f.enabled,
        "high-priority boolean mod must be auto-enabled"
    );
    assert_eq!(
        bool_f.min_value, None,
        "boolean stat must not synthesize numeric min_value"
    );

    let bool_query = build_trade_query(&bool_hdr, &bool_feat, &bool_filters, &opts, 0);
    let misc = &bool_query["query"]["filters"]["misc_filters"]["filters"];
    assert_eq!(misc["identified"]["option"], "false");
    assert_eq!(misc["mirrored"]["option"], "true");
    assert_eq!(misc["sanctified"]["option"], "true");
    let stat_entries = bool_query["query"]["stats"][0]["filters"]
        .as_array()
        .expect("stats AND filters array");
    let frozen_entry = stat_entries
        .iter()
        .find(|e| e["id"] == "explicit.stat_cannot_freeze")
        .expect("boolean stat serialized in stats query");
    assert_eq!(frozen_entry["value"], json!({}));

    // 5. Web URL builders
    let query_url = build_trade_query_web_url("Dawn of the Hunt", &base_query, Some("fallback123"));
    assert!(
        query_url.starts_with(
            "https://www.pathofexile.com/trade2/search/poe2/Dawn%20of%20the%20Hunt?q="
        )
    );
    assert!(query_url.contains("Stellar%20Amulet"));

    let blank_league_url = build_trade_query_web_url("   ", &base_query, None);
    assert!(
        blank_league_url.starts_with("https://www.pathofexile.com/trade2/search/poe2/Standard?q=")
    );

    assert!(
        build_trade_listing_web_url(
            "Standard",
            "",
            "Stellar Amulet",
            None,
            82,
            false,
            10.0,
            "exalted"
        )
        .is_none(),
        "empty account must return None"
    );
    let listing_url = build_trade_listing_web_url(
        "Dawn of the Hunt",
        "Seller#1234",
        "Superior Stellar Amulet",
        Some("Astramentis"),
        82,
        true,
        5.0,
        "divine",
    )
    .expect("valid listing URL");
    assert!(
        listing_url.starts_with(
            "https://www.pathofexile.com/trade2/search/poe2/Dawn%20of%20the%20Hunt?q="
        )
    );
    assert!(listing_url.contains("Astramentis"));
    assert!(listing_url.contains("Stellar%20Amulet"));
    assert!(listing_url.contains("Seller%231234"));
    assert!(listing_url.contains("divine"));
}

#[test]
fn trade_api_rate_limiter_sliding_window_429_cooldown_and_clean_200_pacing() {
    let mut lim = TradeRateLimiter::default();
    let t0 = Instant::now();

    // Default `search` bucket has (5, 10) -> safe limit = 5 - 2 = 3 hits per 10s
    for i in 0..3 {
        let ts = t0 + Duration::from_millis(i * 100);
        assert!(lim.check_allowed_at("search", ts).is_ok());
        lim.record_request_at("search", ts);
    }

    // 4th request inside the 10s window is blocked WITHOUT setting a sticky cooldown
    let t_blocked = t0 + Duration::from_secs(1);
    let err = lim
        .check_allowed_at("search", t_blocked)
        .expect_err("4th hit within 10s window must be throttled");
    assert!(
        matches!(err, crate::price::TradeApiError::RateLimited { .. }),
        "expected TradeApiError::RateLimited, got: {err:?}"
    );
    assert!(
        err.to_string().contains("rate-limited"),
        "unexpected err: {err}"
    );
    assert_eq!(
        lim.remaining_cooldown_secs_at("search", t_blocked),
        None,
        "sliding-window pacing must not stamp sticky cooldown_until"
    );

    // Once the 10s window elapses, requests are immediately permitted again
    let t_recovered = t0 + Duration::from_secs(11);
    assert!(lim.check_allowed_at("search", t_recovered).is_ok());

    // Clean `200 OK` headers with active_penalty == 0 must NEVER stamp a cooldown
    let ok_headers = vec![
        (
            "X-Rate-Limit-Ip".to_string(),
            "5:10:60,15:60:120".to_string(),
        ),
        (
            "X-Rate-Limit-Ip-State".to_string(),
            "2:10:0,4:60:0".to_string(),
        ),
    ];
    lim.update_from_headers_at("search", 200, &ok_headers, t_recovered);
    assert_eq!(lim.remaining_cooldown_secs_at("search", t_recovered), None);
    assert!(lim.check_allowed_at("search", t_recovered).is_ok());

    // HTTP 429 with Retry-After: 20 stamps a ~21s cooldown and blocks until expiry
    let err_headers = vec![("Retry-After".to_string(), "20".to_string())];
    lim.update_from_headers_at("search", 429, &err_headers, t_recovered);
    let rem = lim
        .remaining_cooldown_secs_at("search", t_recovered + Duration::from_secs(5))
        .expect("429 must establish active cooldown");
    assert!(
        (15..=17).contains(&rem),
        "expected ~16s remaining, got {rem}s"
    );
    assert!(
        lim.check_allowed_at("search", t_recovered + Duration::from_secs(10))
            .is_err()
    );
    assert!(
        lim.check_allowed_at("search", t_recovered + Duration::from_secs(25))
            .is_ok(),
        "must recover cleanly after 429 cooldown expires"
    );
}

// =============================================================================
// 5. PRICING ENGINE: economy & wealth
// =============================================================================

#[test]
fn economy_snapshot_currency_conversion_reforge_3to1_ev_and_chronological_trend() {
    let mut snap = EconomySnapshot::default();

    // 1. Parse poe.ninja Currency overview with `core.primary = "divine"`
    let ninja_currency = json!({
        "core": {
            "primary": "divine",
            "rates": { "exalted": 120.0, "chaos": 30.0 },
            "items": [
                { "id": "divine", "name": "Divine Orb" },
                { "id": "exalted", "name": "Exalted Orb" },
                { "id": "chaos", "name": "Chaos Orb" }
            ]
        },
        "lines": [
            { "id": "exalted", "primaryValue": 0.0083333333, "volumePrimaryValue": 50.0, "sparkline": { "totalChange": 0.0 } },
            { "id": "chaos", "primaryValue": 0.0333333333, "volumePrimaryValue": 20.0, "sparkline": { "totalChange": 5.5 } }
        ]
    });
    let parsed_curr = parse_poe_ninja_overview(&ninja_currency, "Currency", &mut snap);
    assert_eq!(parsed_curr, 2);
    assert!((snap.divine_ex_rate - 120.0).abs() < 1e-6);
    assert!((snap.chaos_ex_rate - 4.0).abs() < 1e-4);

    // Parse a non-Currency overview priced in `chaos` using derived chaos_ex_rate (4.0)
    let ninja_runes = json!({
        "core": {
            "primary": "chaos",
            "rates": { "exalted": 4.0, "divine": 0.0333333333 },
            "items": []
        },
        "items": [
            { "id": "lesser-iron-rune", "name": "Lesser Iron Rune" },
            { "id": "iron-rune", "name": "Iron Rune" },
            { "id": "greater-iron-rune", "name": "Greater Iron Rune" }
        ],
        "lines": [
            { "id": "lesser-iron-rune", "primaryValue": 0.5, "volumePrimaryValue": 100.0 },
            { "id": "iron-rune", "primaryValue": 2.0, "volumePrimaryValue": 100.0 },
            { "id": "greater-iron-rune", "primaryValue": 10.0, "volumePrimaryValue": 80.0 }
        ]
    });
    let parsed_runes = parse_poe_ninja_overview(&ninja_runes, "Runes", &mut snap);
    assert_eq!(parsed_runes, 3);
    assert!((snap.exchange_items["lesser iron rune"].price_ex - 2.0).abs() < 1e-6);
    assert!((snap.exchange_items["iron rune"].price_ex - 8.0).abs() < 1e-6);
    assert!((snap.exchange_items["greater iron rune"].price_ex - 40.0).abs() < 1e-6);

    // Stack multiplication via lookup_item_with_text
    let rune_stack_txt = "\
Item Class: Socketable
Rarity: Currency
Iron Rune
--------
Stack Size: 5/20
";
    let stack_hit = snap
        .lookup_item_with_text("Iron Rune", "", "Currency", "Socketable", rune_stack_txt)
        .expect("Iron Rune must resolve");
    assert_eq!(stack_hit.stack_size, Some(5));
    assert!((stack_hit.unit_price_ex - 8.0).abs() < 1e-6);
    assert!((stack_hit.total_price_ex - 40.0).abs() < 1e-6);

    // 2. 3:1 Reforging Bench EV (profitable Runes, profitable Liquid Emotions, unprofitable Waystones, excluded Essences/Greater->Perfect)
    let rune_ev = snap
        .compute_reforge_3to1_ev("Lesser Iron Rune")
        .expect("Lesser -> Base rune reforge EV");
    assert_eq!(rune_ev.output_name, "Iron Rune");
    assert!((rune_ev.profit_ex - 2.0).abs() < 1e-6, "8 - 3*2 = +2 Ex");
    assert!((rune_ev.roi_pct - (2.0 / 6.0 * 100.0)).abs() < 1e-4);
    assert!(rune_ev.profitable);

    // Greater -> Perfect is intentionally NOT a deterministic PoE 2 3:1 recipe
    assert!(snap.compute_reforge_3to1_ev("Greater Iron Rune").is_none());

    snap.exchange_items.insert(
        "diluted liquid ire".to_string(),
        ExchangeItemEntry {
            name: "Diluted Liquid Ire".to_string(),
            price_ex: 1.0,
            trend_7d_pct: None,
            volume: 200.0,
            category: "Delirium".to_string(),
            image_url: None,
        },
    );
    snap.exchange_items.insert(
        "diluted liquid guilt".to_string(),
        ExchangeItemEntry {
            name: "Diluted Liquid Guilt".to_string(),
            price_ex: 5.0,
            trend_7d_pct: None,
            volume: 150.0,
            category: "Delirium".to_string(),
            image_url: None,
        },
    );
    let liq_ev = snap
        .compute_reforge_3to1_ev("Diluted Liquid Ire")
        .expect("Liquid Emotion 3:1 EV");
    assert_eq!(liq_ev.output_name, "Diluted Liquid Guilt");
    assert!((liq_ev.profit_ex - 2.0).abs() < 1e-6);
    assert!(liq_ev.profitable);

    snap.exchange_items.insert(
        "waystone (tier 14)".to_string(),
        ExchangeItemEntry {
            name: "Waystone (Tier 14)".to_string(),
            price_ex: 3.0,
            trend_7d_pct: None,
            volume: 100.0,
            category: "Fragments".to_string(),
            image_url: None,
        },
    );
    snap.exchange_items.insert(
        "waystone (tier 15)".to_string(),
        ExchangeItemEntry {
            name: "Waystone (Tier 15)".to_string(),
            price_ex: 5.0,
            trend_7d_pct: None,
            volume: 100.0,
            category: "Fragments".to_string(),
            image_url: None,
        },
    );
    let ws_ev = snap
        .compute_reforge_3to1_ev("Waystone (Tier 14)")
        .expect("T14 -> T15 Waystone 3:1 EV");
    assert!((ws_ev.profit_ex - (-4.0)).abs() < 1e-6, "5 - 3*3 = -4 Ex");
    assert!(!ws_ev.profitable);

    // 3. Chronological price-log trend in parse_poe2scout_uniques (unsorted ISO-8601 timestamps)
    let scout_json = json!({
        "Pages": 1,
        "Items": [
            {
                "Name": "Astramentis",
                "Type": "Stellar Amulet",
                "CurrentPrice": 1500.0,
                "CurrentQuantity": 45,
                "PriceLogs": [
                    { "Price": 1200.0, "Time": "2026-04-05T12:00:00Z" },
                    { "Price": 1500.0, "Time": "2026-04-07T12:00:00Z" },
                    { "Price": 1000.0, "Time": "2026-04-01T12:00:00Z" }
                ]
            },
            {
                "Name": "Astramentis",
                "Type": "Jade Amulet",
                "CurrentPrice": 500.0,
                "CurrentQuantity": 12,
                "PriceLogs": [
                    { "Price": 500.0 },
                    { "Price": 400.0 }
                ]
            }
        ]
    });
    let (added, pages) = parse_poe2scout_uniques(&scout_json, &mut snap);
    assert_eq!((added, pages), (2, 1));
    assert!(matches!(
        snap.uniques.bucket("astramentis"),
        Some(UniqueBucket::Multi(_))
    ));
    let stellar = snap
        .lookup_item("Astramentis", "Stellar Amulet", "Unique", "Amulets")
        .expect("Astramentis Stellar Amulet must resolve");
    // Chronological oldest=1000 (Apr 1) -> newest=1500 (Apr 7) => +50.0%
    assert_eq!(stellar.trend_7d_pct, Some(50.0));
    let jade = snap
        .lookup_item("Astramentis", "Jade Amulet", "Unique", "Amulets")
        .expect("Astramentis Jade Amulet disambiguation");
    // Timestamp-free newest-first fallback: newest=500, oldest=400 => +25.0%
    assert_eq!(jade.trend_7d_pct, Some(25.0));
}

#[test]
fn wealth_evaluate_sell_decision_strictness_tts_and_safety_guards() {
    let wealth = CharacterWealth {
        effective_wealth_ex: 1000.0,
        valued_slots: 10,
        divine_ex_rate: 100.0,
        ..Default::default()
    };

    // 1. Strictness monotonicity: Relaxed < Balanced < Strict < UberStrict
    let t_relaxed =
        compute_sell_threshold_ex(1000.0, SellStrictness::Relaxed, None, None, None, None);
    let t_balanced =
        compute_sell_threshold_ex(1000.0, SellStrictness::Balanced, None, None, None, None);
    let t_strict =
        compute_sell_threshold_ex(1000.0, SellStrictness::Strict, None, None, None, None);
    let t_uber =
        compute_sell_threshold_ex(1000.0, SellStrictness::UberStrict, None, None, None, None);
    assert!(t_relaxed < t_balanced && t_balanced < t_strict && t_strict < t_uber);
    assert!((t_relaxed / t_balanced - 0.50).abs() < 1e-6);
    assert!((t_strict / t_balanced - 2.20).abs() < 1e-6);
    assert!((t_uber / t_balanced - 5.00).abs() < 1e-6);

    // 2. TTS multiplier: <= 2h -> 0.85x, 12h -> 1.00x, >= 72h -> 1.25x
    let t_fast = compute_sell_threshold_ex(
        1000.0,
        SellStrictness::Balanced,
        None,
        None,
        None,
        Some(1.0),
    );
    let t_mid = compute_sell_threshold_ex(
        1000.0,
        SellStrictness::Balanced,
        None,
        None,
        None,
        Some(12.0),
    );
    let t_slow = compute_sell_threshold_ex(
        1000.0,
        SellStrictness::Balanced,
        None,
        None,
        None,
        Some(96.0),
    );
    assert!((t_fast / t_balanced - 0.85).abs() < 1e-6);
    assert!((t_mid / t_balanced - 1.00).abs() < 1e-6);
    assert!((t_slow / t_balanced - 1.25).abs() < 1e-6);

    // 3. `evaluate_sell_decision` across presets & safety guards
    let base_est = PriceEstimate {
        ok: true,
        loading: false,
        source: PriceSource::Trade2Comps,
        divine_ex_rate: 100.0,
        quick_sell_ex: 100.0,
        fair_ex: 120.0,
        patient_ex: 150.0,
        comp_count: 8,
        ..Default::default()
    };

    // At 1000 Ex wealth: Balanced thresh ≈ 49.88 Ex, Strict ≈ 109.7 Ex, UberStrict ≈ 249.4 Ex
    for (preset, expected_sell) in [
        ("relaxed", true),
        ("balanced", true),
        ("strict", true),
        ("uber_strict", false),
    ] {
        let cfg = PriceConfig {
            sell_strictness: preset.to_string(),
            ..PriceConfig::default()
        };
        let dec = evaluate_sell_decision(
            false,
            Some(SlotDecision::Bad),
            &base_est,
            Some(&wealth),
            &cfg,
            None,
        );
        assert_eq!(
            dec.should_sell, expected_sell,
            "preset={preset} thresh={:.2} fair={:.2}",
            dec.threshold_ex, dec.item_fair_ex
        );
    }

    let balanced_cfg = PriceConfig::default();

    // Guard: price_only suppresses SELL!
    assert!(
        !evaluate_sell_decision(
            true,
            Some(SlotDecision::Bad),
            &base_est,
            Some(&wealth),
            &balanced_cfg,
            None
        )
        .should_sell
    );
    // Guard: upgrade ("good") suppresses SELL!
    assert!(
        !evaluate_sell_decision(
            false,
            Some(SlotDecision::Good),
            &base_est,
            Some(&wealth),
            &balanced_cfg,
            None
        )
        .should_sell
    );
    // Guard: rate-limited error suppresses SELL!
    let mut rate_limited = base_est.clone();
    rate_limited.error = Some("HTTP 429 rate limit exceeded".to_string());
    assert!(
        !evaluate_sell_decision(
            false,
            Some(SlotDecision::Bad),
            &rate_limited,
            Some(&wealth),
            &balanced_cfg,
            None
        )
        .should_sell
    );
    // Guard: barren live market (comp_count = 1 or 2) suppresses SELL!
    let mut barren = base_est.clone();
    barren.comp_count = 2;
    assert!(
        !evaluate_sell_decision(
            false,
            Some(SlotDecision::Bad),
            &barren,
            Some(&wealth),
            &balanced_cfg,
            None
        )
        .should_sell
    );
    // Guard: below_trade_friction suppresses SELL!
    let mut friction = base_est.clone();
    friction.sellability = Some(SellabilityInfo {
        below_trade_friction: true,
        sell_prob_24h: 0.05,
        clear_price_ex: 0.5,
        ..Default::default()
    });
    assert!(
        !evaluate_sell_decision(
            false,
            Some(SlotDecision::Bad),
            &friction,
            Some(&wealth),
            &balanced_cfg,
            None
        )
        .should_sell
    );
    // Guard: offline model evaluates conservative Q25 (quick_sell_ex), not inflated fair_ex
    let mut offline_borderline = base_est.clone();
    offline_borderline.source = PriceSource::OfflineModel;
    offline_borderline.quick_sell_ex = 20.0;
    offline_borderline.fair_ex = 120.0;
    assert!(
        !evaluate_sell_decision(
            false,
            Some(SlotDecision::Bad),
            &offline_borderline,
            Some(&wealth),
            &balanced_cfg,
            None
        )
        .should_sell
    );
}

// =============================================================================
// 6. MAPS: regex
// =============================================================================

#[test]
fn maps_regex_enforces_250_char_cap_and_filters_waystone_mods_accurately() {
    // Select EVERY built-in Waystone rule simultaneously + custom excludes to stress the 250-char cap
    let all_ws_ids: Vec<String> = rules_for_mode(RegexMode::Waystones)
        .into_iter()
        .map(|r| r.id.to_string())
        .collect();
    let compiled_all = compile_regex(&RegexCompileRequest {
        mode: RegexMode::Waystones,
        selected_ids: all_ws_ids,
        positive_match_all: false,
        extra_excludes: vec!["reflect".to_string(), "curses".to_string()],
        extra_includes: vec!["tier 15".to_string()],
        max_len: 999, // deliberately oversized to confirm hard clamp at MAX_POE2_REGEX_LEN (250)
    });

    assert_eq!(compiled_all.max_len, MAX_POE2_REGEX_LEN);
    assert!(
        compiled_all.byte_len <= MAX_POE2_REGEX_LEN,
        "regex exceeded 250 bytes: {}",
        compiled_all.byte_len
    );
    assert_eq!(compiled_all.byte_len, compiled_all.regex.len());
    assert_eq!(
        compiled_all.remaining_chars,
        MAX_POE2_REGEX_LEN - compiled_all.byte_len
    );
    assert!(
        compiled_all.included_ids.contains(&"ws_minus_max_res")
            && compiled_all.included_ids.contains(&"ws_ele_pen")
            && compiled_all.included_ids.contains(&"ws_no_regen"),
        "highest-priority bricks must be packed first"
    );
    assert!(
        !compiled_all.dropped_ids.is_empty(),
        "overflowing low-priority rules must be reported in dropped_ids"
    );

    // Targeted Waystone exclusion + positive juice matching contract
    let compiled = compile_regex(&RegexCompileRequest {
        mode: RegexMode::Waystones,
        selected_ids: vec![
            "ws_minus_max_res".into(),
            "ws_ele_pen".into(),
            "ws_no_regen".into(),
            "ws_juice_rarity".into(),
            "ws_juice_pack".into(),
        ],
        positive_match_all: false,
        ..Default::default()
    });
    assert!(compiled.byte_len <= MAX_POE2_REGEX_LEN);

    let safe_juiced_ws = "\
Item Class: Waystones
Rarity: Rare
Blighted Path
Waystone (Tier 15)
--------
24% increased Monster Pack Size
95% increased Rarity of Items found in this Area
";
    let brick_max_res_ws = "\
Item Class: Waystones
Rarity: Rare
Blighted Path
Waystone (Tier 15)
--------
-12% maximum Player Resistances
24% increased Monster Pack Size
";
    let brick_ele_pen_ws = "\
Item Class: Waystones
Rarity: Rare
Blighted Path
Waystone (Tier 15)
--------
Monsters Penetrate 15% Elemental Resistances
95% increased Rarity of Items found in this Area
";
    let plain_rare_no_juice = "\
Item Class: Waystones
Rarity: Rare
Plain Path
Waystone (Tier 15)
--------
Monsters have 30% increased Life
";

    assert!(
        matches_poe2_search_query(&compiled.regex, safe_juiced_ws),
        "safe juiced waystone must match {}",
        compiled.regex
    );
    assert!(!matches_poe2_search_query(
        &compiled.regex,
        brick_max_res_ws
    ));
    assert!(!matches_poe2_search_query(
        &compiled.regex,
        brick_ele_pen_ws
    ));
    assert!(
        !matches_poe2_search_query(&compiled.regex, plain_rare_no_juice),
        "ws_juice_rarity must not false-match header 'Rarity: Rare'"
    );

    // Build-aware auto-selection adapts cleanly to CI/ES vs Armour/Leech profiles
    let ci_ctx = BuildRegexContext {
        defense: DefenseProfile {
            has_stats: true,
            energy_shield: true,
            chaos_inoculation: true,
            ..Default::default()
        },
        ..Default::default()
    };
    let ci_req = default_selection_for_build(RegexMode::Waystones, &ci_ctx);
    assert!(ci_req.selected_ids.contains(&"ws_less_es".to_string()));
    assert!(
        !ci_req.selected_ids.contains(&"ws_extra_chaos".to_string()),
        "CI build is immune to chaos damage and should not waste regex chars on ws_extra_chaos"
    );
    let ci_compiled = compile_regex(&ci_req);
    assert!(ci_compiled.byte_len <= MAX_POE2_REGEX_LEN);
}

// =============================================================================
// 7. MAPS: session
// =============================================================================

#[test]
fn maps_session_timestamps_log_parsing_and_drop_aggregation_invariants() {
    // 1. Deterministic UTC civil timestamp parsing
    assert_eq!(
        parse_poe_log_timestamp("2025/01/01 00:00:00 12345 [INFO Client 1] : test"),
        Some(1_735_689_600)
    );
    assert_eq!(
        parse_poe_log_timestamp("2024/02/29 12:30:45 12345 [INFO Client 1] : leap"),
        Some(1_709_209_845)
    );
    assert_eq!(parse_poe_log_timestamp("not a timestamp"), None);
    assert_eq!(
        parse_poe_log_timestamp("2025/13/01 00:00:00 bad month"),
        None
    );

    // 2. Local timestamp parsing preserves exact elapsed seconds within same day
    let loc1 = parse_poe_log_timestamp_local("2025/06/15 10:00:00 [INFO Client 1] : a")
        .expect("local ts 1");
    let loc2 = parse_poe_log_timestamp_local("2025/06/15 10:05:30 [INFO Client 1] : b")
        .expect("local ts 2");
    assert_eq!(loc2 - loc1, 330);
    assert_eq!(local_civil_to_utc_epoch(2025, 13, 1, 0, 0, 0), None);
    assert_eq!(local_civil_to_utc_epoch(2025, 6, 15, 10, 0, 0), Some(loc1));

    // 3. Log line classification & anti-spoof chat rejection
    assert_eq!(
        classify_zone("Dreadnought Hideout"),
        ZoneKind::HideoutOrTown
    );
    assert_eq!(classify_zone("Sandspit"), ZoneKind::CombatMap);
    assert!(
        parse_client_log_line(
            "2025/06/15 10:00:00 1 [INFO Client 1] @From Troll: You have entered Sandspit.",
            1000
        )
        .is_none(),
        "whisper chat must never spoof zone entry"
    );
    assert!(
        parse_client_log_line(
            "2025/06/15 10:00:00 1 [INFO Client 1] LocalTroll: Hero has been slain.",
            1000
        )
        .is_none(),
        "local area chat without ': ' prefix must never spoof death"
    );
    assert_eq!(
        parse_client_log_line(
            "2025/06/15 10:00:00 1 [DEBUG Client 1] Generating level 79 area \"MapSandspit\" with seed 987654",
            0
        ),
        Some(ClientLogEvent::InstanceSeed {
            epoch_secs: parse_poe_log_timestamp("2025/06/15 10:00:00").unwrap(),
            area_id: "MapSandspit".to_string(),
            seed: 987_654,
        })
    );

    // 4. Full session run lifecycle + quick portal resume + drop dedup + snapshot invariants
    let mut tracker = SessionTracker::new("Dawn of the Hunt", 100.0);
    let t0 = 1_750_000_000u64;

    // Enter map 1 with seed 42
    tracker.apply_event(ClientLogEvent::InstanceSeed {
        epoch_secs: t0,
        area_id: "MapSandspit".into(),
        seed: 42,
    });
    tracker.apply_event(ClientLogEvent::ZoneEntered {
        epoch_secs: t0,
        zone: "Sandspit".into(),
        kind: ZoneKind::CombatMap,
    });

    // Record a drop + verify duplicate Ctrl+C within DROP_DEDUP_WINDOW_SECS is ignored
    assert!(tracker.record_copied_drop("Divine Orb", "Divine Orb", "", 1, 100.0, t0 + 30));
    assert!(
        !tracker.record_copied_drop("Divine Orb", "Divine Orb", "", 1, 100.0, t0 + 60),
        "duplicate copy inside dedup window must be suppressed"
    );
    // Different stack size or after dedup window logs cleanly
    assert!(tracker.record_copied_drop("Exalted Orb", "Exalted Orb", "", 5, 5.0, t0 + 65));
    assert!(tracker.record_copied_drop(
        "Divine Orb",
        "Divine Orb",
        "",
        1,
        100.0,
        t0 + 30 + DROP_DEDUP_WINDOW_SECS + 5
    ));

    // Quick hideout dump (<= PORTAL_RESUME_WINDOW_SECS) & re-enter same instance seed
    let t_ho = t0 + 120;
    tracker.apply_event(ClientLogEvent::ZoneEntered {
        epoch_secs: t_ho,
        zone: "Dreadnought Hideout".into(),
        kind: ZoneKind::HideoutOrTown,
    });
    let t_resume = t_ho + (PORTAL_RESUME_WINDOW_SECS / 2);
    tracker.apply_event(ClientLogEvent::InstanceSeed {
        epoch_secs: t_resume,
        area_id: "MapSandspit".into(),
        seed: 42,
    });
    tracker.apply_event(ClientLogEvent::ZoneEntered {
        epoch_secs: t_resume,
        zone: "Sandspit".into(),
        kind: ZoneKind::CombatMap,
    });
    tracker.apply_event(ClientLogEvent::PlayerDied {
        epoch_secs: t_resume + 20,
        character: None,
    });

    // Leave to Hideout and let pause window expire to finalize map 1 (active duration = 120 + 60 = 180s)
    let t_done = t_resume + 60;
    tracker.apply_event(ClientLogEvent::ZoneEntered {
        epoch_secs: t_done,
        zone: "Dreadnought Hideout".into(),
        kind: ZoneKind::HideoutOrTown,
    });
    assert!(tracker.tick(t_done + PORTAL_RESUME_WINDOW_SECS + 5));

    // Short map < MIN_COMPLETED_MAP_SECS must not increment maps_completed
    let t_short = t_done + PORTAL_RESUME_WINDOW_SECS + 10;
    tracker.apply_event(ClientLogEvent::ZoneEntered {
        epoch_secs: t_short,
        zone: "Mire".into(),
        kind: ZoneKind::CombatMap,
    });
    tracker.apply_event(ClientLogEvent::ZoneEntered {
        epoch_secs: t_short + MIN_COMPLETED_MAP_SECS.saturating_sub(5),
        zone: "Dreadnought Hideout".into(),
        kind: ZoneKind::HideoutOrTown,
    });
    let t_snap = t_short + MIN_COMPLETED_MAP_SECS + PORTAL_RESUME_WINDOW_SECS + 10;
    tracker.tick(t_snap);

    let snap = tracker.snapshot(t_snap);
    assert_eq!(snap.maps_completed, 1);
    assert_eq!(snap.deaths, 1);
    assert_eq!(snap.drops_logged, 3);
    assert!((snap.gross_ex - 205.0).abs() < 1e-6);
    assert!((snap.gross_div - 2.05).abs() < 1e-6);
    assert_eq!(snap.recent_maps[0].portal_trips, 1);
    assert_eq!(snap.recent_maps[0].duration_secs, 180);
    assert!(snap.hideout_pct.is_finite() && (0.0..=100.0).contains(&snap.hideout_pct));
    assert!(snap.ex_per_hour.is_finite() && snap.ex_per_hour > 0.0);
    assert!(snap.div_per_hour.is_finite() && snap.div_per_hour > 0.0);

    // Overnight idle (> STALE_LIVE_TIMER_SECS) must not blow up total_hideout_secs in snapshot
    let stale_snap = tracker.snapshot(t_snap + STALE_LIVE_TIMER_SECS + 3600);
    assert!(
        stale_snap.total_hideout_secs <= snap.total_hideout_secs,
        "stale hideout timer must not accumulate overnight AFK time"
    );
}

// =============================================================================
// 8. MAPS: tablet
// =============================================================================

#[test]
fn maps_tablet_and_sekhema_relic_tier_and_verdict_contracts() {
    // Rejects foil Reliquary gear (`Rarity: Relic` on Belt) and normal equipment
    let foil_belt = "\
Item Class: Belts
Rarity: Relic
Headhunter
Heavy Belt
--------
Item Level: 80
";
    assert!(!is_tablet_or_relic(foil_belt));
    assert!(evaluate_tablet_or_relic(foil_belt, None).is_none());

    // 1. S-tier Breach Precursor Tablet (`KEEP / JUICE`)
    let s_tablet = "\
Item Class: Tablet
Rarity: Magic
Bountiful Breach Precursor Tablet of Fortune
--------
Item Level: 80
--------
Affects 10 Maps in Range (implicit)
--------
8% increased Quantity of Items found in your Maps
18% increased Rarity of Items found in your Maps
";
    let rep_s = evaluate_tablet_or_relic(s_tablet, None).expect("must detect Precursor Tablet");
    assert_eq!(rep_s.kind, TabletRelicKind::PrecursorTablet);
    assert_eq!(rep_s.mechanic, TabletMechanic::Breach);
    assert_eq!(rep_s.maps_in_range, Some(10));
    assert_eq!(rep_s.tier, TabletTier::S);
    assert_eq!(rep_s.verdict, TabletVerdict::KeepJuice);
    assert!(rep_s.juice_score >= 78);

    // 2. C-tier Hazard Precursor Tablet (`REFORGE 3:1`)
    let c_tablet = "\
Item Class: Tablet
Rarity: Magic
Smouldering Precursor Tablet
--------
Item Level: 76
--------
Affects 4 Maps in Range (implicit)
--------
Maps have patches of Burning Ground
10% increased Gold found in your Maps
";
    let rep_c = evaluate_tablet_or_relic(c_tablet, None).expect("must detect low Tablet");
    assert_eq!(rep_c.tier, TabletTier::C);
    assert_eq!(rep_c.verdict, TabletVerdict::Reforge);

    // 3. Normal uncrafted Tablet (`CRAFT`)
    let norm_tablet = "\
Item Class: Tablet
Rarity: Normal
Delirium Precursor Tablet
--------
Item Level: 79
--------
Affects 7 Maps in Range (implicit)
";
    let rep_norm = evaluate_tablet_or_relic(norm_tablet, None).expect("must detect normal Tablet");
    assert_eq!(rep_norm.verdict, TabletVerdict::Craft);
    assert_eq!(rep_norm.mechanic, TabletMechanic::Delirium);

    // 4. S-tier Compact Sekhema Urn Relic (`KEEP / JUICE`)
    let s_relic = "\
Item Class: Relics
Rarity: Magic
Warded Urn Relic of the Bazaar
--------
Item Level: 78
--------
+38% to Honour Resistance
The Merchant has 2 additional Choices
";
    let rel_s = evaluate_tablet_or_relic(s_relic, None).expect("must detect Sekhema Relic");
    assert_eq!(rel_s.kind, TabletRelicKind::SekhemaRelic);
    assert_eq!(rel_s.relic_shape, Some(RelicShape::Urn));
    assert_eq!(rel_s.tier, TabletTier::S);
    assert_eq!(rel_s.verdict, TabletVerdict::KeepJuice);

    // 5. A-tier Sekhema Amphora Relic (`SELLABLE`)
    let a_relic = "\
Item Class: Relics
Rarity: Magic
Collector's Amphora Relic of Fortitude
--------
Item Level: 78
--------
18% increased Quantity of Relics dropped by Monsters
14% increased Defences
";
    let rel_a = evaluate_tablet_or_relic(a_relic, None).expect("must detect A-tier Relic");
    assert_eq!(rel_a.relic_shape, Some(RelicShape::Amphora));
    assert_eq!(rel_a.tier, TabletTier::A);
    assert_eq!(rel_a.verdict, TabletVerdict::Sellable);

    // 6. C-tier filler Sekhema Relic (`REFORGE 3:1`)
    let c_relic = "\
Item Class: Relics
Rarity: Magic
Plain Coffer Relic
--------
Item Level: 72
--------
5% increased Gold found from Monsters
";
    let rel_c = evaluate_tablet_or_relic(c_relic, None).expect("must detect C-tier Relic");
    assert_eq!(rel_c.tier, TabletTier::C);
    assert_eq!(rel_c.verdict, TabletVerdict::Reforge);

    // 7. Chase Unique Relic (`The Last Flame`) -> S-tier, never REFORGE 3:1
    let unique_relic = "\
Item Class: Relics
Rarity: Unique
The Last Flame
Incense Relic
--------
Item Level: 80
--------
Maximum Honour is 1
";
    let rel_u = evaluate_tablet_or_relic(unique_relic, None).expect("must detect Unique Relic");
    assert_eq!(rel_u.tier, TabletTier::S);
    assert_eq!(rel_u.verdict, TabletVerdict::KeepJuice);
}

// =============================================================================
// 9. AFFIX: classification, importance tiers & open prefix/suffix caps
// =============================================================================

#[test]
fn affix_classification_all_tags_importance_tiers_and_open_caps() {
    // Direct explicit classification (including item-class-aware +Spell Skills Prefix on Wand vs Suffix on Amulet)
    assert_eq!(
        classify_affix_type("+75 to maximum Life"),
        AffixType::Prefix
    );
    assert_eq!(
        classify_affix_type("30% increased Movement Speed"),
        AffixType::Prefix
    );
    assert_eq!(
        classify_affix_type("+35% to Fire Resistance"),
        AffixType::Suffix
    );
    assert_eq!(
        classify_affix_type("18% increased Stun and Block Recovery"),
        AffixType::Suffix
    );
    assert_eq!(
        classify_affix_type("15% increased Block chance"),
        AffixType::Prefix
    );
    assert_eq!(
        classify_affix_type("Grants mysterious blessing"),
        AffixType::Mod
    );
    assert_eq!(
        classify_affix_type_for_class("+4 to Level of all Spell Skills", "Wands"),
        AffixType::Prefix
    );
    assert_eq!(
        classify_affix_type_for_class("+2 to Level of all Spell Skills", "Amulets"),
        AffixType::Suffix
    );

    // Full rank_item_affixes covering PRE, SUF, IMP, RUNE, ENC, FRAC, CRAFT, MOD & all 4 importance tiers
    let item_meta = ItemMeta {
        item_name: "Gale Treads".to_string(),
        base_name: "Expert Silk Slippers".to_string(),
        item_type: "Boots".to_string(),
        rarity: ItemRarity::Rare,
        props: ItemProps {
            raw_mods: vec![
                RawMod {
                    line: "+10 to maximum Energy Shield".into(),
                    kind: ModKind::Implicit,
                },
                RawMod {
                    line: "+12% to Cold Resistance".into(),
                    kind: ModKind::Rune,
                },
                RawMod {
                    line: "8% increased Movement Speed".into(),
                    kind: ModKind::Enchant,
                },
                RawMod {
                    line: "30% increased Movement Speed".into(),
                    kind: ModKind::Fractured,
                },
                RawMod {
                    line: "+40% to Fire Resistance".into(),
                    kind: ModKind::Crafted,
                },
                RawMod {
                    line: "+65 to maximum Life".into(),
                    kind: ModKind::Explicit,
                },
                RawMod {
                    line: "+22 to Strength".into(),
                    kind: ModKind::Explicit,
                },
                RawMod {
                    line: "14% increased Light Radius".into(),
                    kind: ModKind::Explicit,
                },
                RawMod {
                    line: "Unusual mysterious modifier".into(),
                    kind: ModKind::Explicit,
                },
            ],
            ..Default::default()
        },
        ..Default::default()
    };

    let ranked = rank_item_affixes("Boots", &item_meta, &HashMap::new(), &[], None, "");
    let types: HashSet<&str> = ranked.iter().map(|r| r.affix_type.as_str()).collect();
    for expected_tag in ["IMP", "RUNE", "ENC", "FRAC", "CRAFT", "PRE", "SUF", "MOD"] {
        assert!(
            types.contains(expected_tag),
            "missing affix_type {expected_tag:?} in {types:?}"
        );
    }

    let tiers: HashSet<&str> = ranked.iter().map(|r| r.tier.as_str()).collect();
    for expected_tier in ["unique", "rare", "magic", "normal"] {
        assert!(
            tiers.contains(expected_tier),
            "missing importance tier {expected_tier:?} in {tiers:?}"
        );
    }

    // Open prefix/suffix cap detection across standard gear, jewels, special rings, and uniques
    assert_eq!(base_affix_caps("Body Armours", "Rarity: Rare\n"), (3, 3));
    assert_eq!(base_affix_caps("Jewels", "Rarity: Rare\n"), (2, 2));
    assert_eq!(base_affix_caps("Dusk Ring", "Rarity: Rare\n"), (4, 2));
    assert_eq!(base_affix_caps("Dusk Ring", "Rarity: Magic\n"), (2, 0));
    assert_eq!(base_affix_caps("Gloam Ring", "Rarity: Rare\n"), (2, 4));
    assert_eq!(
        max_affix_caps_from_raw(
            "Item Class: Rings\nRarity: Unique\nDream Fragments\n",
            "Sapphire Ring"
        ),
        (0, 0)
    );

    let std_mods = vec![
        RankedAffix {
            text: "+75 to maximum Life".into(),
            affix_type: AffixType::Prefix,
            ..Default::default()
        },
        RankedAffix {
            text: "30% increased Movement Speed".into(),
            affix_type: AffixType::Fractured,
            ..Default::default()
        },
        RankedAffix {
            text: "+38% to Fire Resistance".into(),
            affix_type: AffixType::Suffix,
            ..Default::default()
        },
        RankedAffix {
            text: "+12% to Cold Resistance".into(),
            affix_type: AffixType::Rune,
            ..Default::default()
        },
    ];
    // 2 prefixes used (1 PRE + 1 FRAC prefix) -> 1 open prefix; 1 suffix used -> 2 open suffixes; RUNE excluded
    assert_eq!(
        count_open_affixes("Rare", "Boots", &std_mods, ""),
        (Some(1), Some(2))
    );
    // Rare Jewel caps at 2P/2S -> 0 open prefixes, 1 open suffix
    assert_eq!(
        count_open_affixes("Rare", "Jewels", &std_mods, ""),
        (Some(0), Some(1))
    );
    // Uniques always return (None, None)
    assert_eq!(
        count_open_affixes("Unique", "Boots", &std_mods, ""),
        (None, None)
    );
    // Unclassified explicit "MOD" returns (None, None) instead of inflating open slots
    let unknown_mods = vec![RankedAffix {
        text: "Unusual mysterious modifier".into(),
        affix_type: AffixType::Mod,
        ..Default::default()
    }];
    assert_eq!(
        count_open_affixes("Rare", "Boots", &unknown_mods, ""),
        (None, None)
    );

    // Alt+Ctrl+C advanced modifier blocks: 2-line hybrid prefix counts as 1 prefix, not 2
    let adv_raw = "\
Item Class: Body Armours
Rarity: Rare
Test Vest
Expert Plate
--------
{ Prefix Modifier \"Stout\" (Tier: 2) }
+65 to maximum Life
+35 to Armour
{ Suffix Modifier \"of the Furnace\" (Tier: 3) }
+36% to Fire Resistance
";
    assert_eq!(
        count_open_affixes("Rare", "Body Armours", &[], adv_raw),
        (Some(2), Some(2))
    );
}

// =============================================================================
// 10. GUIDE: pure stage parsing & item-vs-guide matching (zero HTTP)
// =============================================================================

#[test]
fn guide_pure_stage_parsing_progress_and_item_matching_contracts() {
    let xml = r#"
<PathOfBuilding>
  <Build className="Ranger" ascendClassName="Deadeye" level="85" />
  <Tree activeSpec="2">
    <Spec title="Campaign (1-60)" nodes="101,102,103" />
    <Spec title="Endgame (70-100)" nodes="101,102,103,201,202" />
  </Tree>
  <Skills activeSkillSet="2">
    <SkillSet id="1" title="Campaign">
      <Skill enabled="true">
        <Gem skillId="SkillGemLightningArrow" nameSpec="Lightning Arrow" enabled="true" />
      </Skill>
    </SkillSet>
    <SkillSet id="2" title="Endgame">
      <Skill enabled="true">
        <Gem skillId="SkillGemLightningArrow" nameSpec="Lightning Arrow" enabled="true" />
        <Gem skillId="SupportGemMartialTempo" nameSpec="Martial Tempo" enabled="true" />
      </Skill>
    </SkillSet>
  </Skills>
  <Items activeItemSet="2">
    <Item id="1">
Rarity: RARE
Gale Stride
Expert Hunting Shoes
Implicits: 0
30% increased Movement Speed
+85 to maximum Life
+38% to Fire Resistance
    </Item>
    <ItemSet id="1" title="Campaign">
      <Slot name="Boots" itemId="1" />
    </ItemSet>
    <ItemSet id="2" title="Endgame">
      <Slot name="Boots" itemId="1" />
    </ItemSet>
  </Items>
</PathOfBuilding>
"#;

    let guide = parse_pob_xml_guide(xml, "local/test.xml", "PoB XML")
        .expect("inline PoB XML guide must parse");
    assert_eq!(guide.title, "Ranger (Deadeye)");
    assert_eq!(guide.stages.len(), 2);
    assert_eq!(guide.stages[0].min_level, 1);
    assert_eq!(guide.stages[0].max_level, 60);
    assert_eq!(guide.stages[1].min_level, 70);
    assert_eq!(guide.stages[1].max_level, 100);
    assert_eq!(guide.stages[1].passive_order, vec![101, 102, 103, 201, 202]);

    // Stage selection: level-based, gap fallback, and explicit override
    assert_eq!(pick_stage_index(&guide, 35, None), 0);
    assert_eq!(pick_stage_index(&guide, 85, None), 1);
    assert_eq!(
        pick_stage_index(&guide, 68, None),
        1,
        "level 68 is closer to 70 than 60"
    );
    assert_eq!(
        pick_stage_index(&guide, 85, Some(0)),
        0,
        "override takes precedence"
    );

    // Guide progress calculation
    let snap = BuildSnapshotLite {
        level: 85,
        allocated_node_ids: HashSet::from([101, 102, 103]),
        equipped_gem_names_lower: HashSet::from(["lightning arrow".to_string()]),
        equipped_gem_ids_lower: HashSet::new(),
    };
    let mut node_meta = HashMap::new();
    node_meta.insert(
        201,
        ResolvedNodeMeta {
            id: 201,
            name: "Wind Dancer".into(),
            node_type: "Notable".into(),
            stats: vec!["20% increased Evasion".into()],
        },
    );
    let gem_meta: HashMap<String, ResolvedGemMeta> = HashMap::new();
    let progress = compute_guide_progress(&guide, &snap, 1, &node_meta, &gem_meta);
    assert_eq!(progress.allocated_in_stage, 3);
    assert_eq!(progress.total_in_stage, 5);
    assert_eq!(progress.next_nodes.len(), 2);
    assert_eq!(progress.next_nodes[0].name, "Wind Dancer");
    assert_eq!(progress.next_nodes[1].name, "Node #202");
    assert_eq!(progress.skill_groups.len(), 1);
    assert!(progress.skill_groups[0].active_equipped);
    assert!(!progress.skill_groups[0].supports[0].equipped);

    // Item-vs-guide matching: ignores downsides & minion lines, scores positive matches accurately
    let custom_guide = ParsedGuide {
        title: "Test Guide".into(),
        provider: "Test".into(),
        source_url: "local".into(),
        stages: vec![ParsedGuideStage {
            name: "Endgame".into(),
            min_level: 70,
            max_level: 100,
            passive_order: vec![],
            skill_groups: vec![ParsedGuideSkillGroup {
                active_id: "SkillGemSpark".into(),
                support_ids: vec![],
            }],
            slot_affixes: HashMap::from([(
                "Boots".to_string(),
                vec![
                    "Movement Speed".to_string(),
                    "Maximum Life".to_string(),
                    "Fire Resistance".to_string(),
                    "Chaos Resistance".to_string(),
                ],
            )]),
            notes: vec![],
        }],
    };
    let boots_meta = ItemMeta {
        item_name: "Storm Stride".into(),
        base_name: "Expert Boots".into(),
        item_type: "Boots".into(),
        rarity: ItemRarity::Rare,
        props: ItemProps {
            mods: vec![
                "30% increased Movement Speed".into(),
                "+82 to maximum Life".into(),
                "-15% to Fire Resistance".into(), // downside: MUST NOT match Fire Resistance!
                "Minions have +30% to Chaos Resistance".into(), // minion-only: MUST NOT match player Chaos Res!
            ],
            ..Default::default()
        },
        ..Default::default()
    };
    let gm = evaluate_item_against_guide(&custom_guide, 0, "Boots", &boots_meta)
        .expect("Boots guide match");
    assert_eq!(gm.matched_affixes, vec!["Movement Speed", "Maximum Life"]);
    assert_eq!(
        gm.missing_affixes,
        vec!["Fire Resistance", "Chaos Resistance"]
    );
    assert_eq!(gm.match_pct, 50);

    // Slot & gem humanization helpers
    assert_eq!(normalize_pob_slot("Ring 1"), "Ring");
    assert_eq!(normalize_pob_slot("Weapon 1 Swap"), "Weapon 1");
    assert_eq!(humanize_gem_id("SupportGemBrutalityTwo"), "Brutality II");
}

// =============================================================================
// 11. PURE UI: theme CSS validity & scaling contracts (strictly GTK-free)
// =============================================================================

#[test]
fn ui_theme_build_css_valid_gtk4_across_all_4_themes_and_scaling_preserves_invariants() {
    for theme_name in ["t3", "poe2", "noctalia", "obsidian"] {
        let cfg = UiConfig {
            theme: theme_name.to_string(),
            ..UiConfig::default()
        };
        let css = build_css(&cfg);
        assert!(!css.is_empty(), "theme {theme_name} generated empty CSS");

        // 1. Balanced braces
        let stripped = strip_css_comments(&css);
        let mut depth: i32 = 0;
        for ch in stripped.chars() {
            if ch == '{' {
                depth += 1;
            } else if ch == '}' {
                depth -= 1;
                assert!(
                    depth >= 0,
                    "theme {theme_name}: unbalanced closing brace in CSS"
                );
            }
        }
        assert_eq!(
            depth, 0,
            "theme {theme_name}: unclosed braces remaining ({depth})"
        );

        // 2. Zero forbidden GTK4 CSS properties outside comments/URLs
        let low = stripped.to_ascii_lowercase();
        for forbidden in ["line-height", "backdrop-filter", "gap:"] {
            assert!(
                !low.contains(forbidden),
                "theme {theme_name}: forbidden GTK4 CSS property {forbidden:?} found"
            );
        }
        for line in stripped.lines() {
            let trimmed = line.trim();
            if trimmed.contains("url(") {
                continue;
            }
            assert!(
                !trimmed.contains("--"),
                "theme {theme_name}: forbidden CSS custom property token '--' in line: {trimmed}"
            );
        }

        // 3. scale_cached_base_css / scale_css_px 1.0 identity & 1.5x proportional scaling
        assert_eq!(
            scale_cached_base_css(&css, 1.0),
            css,
            "theme {theme_name}: scale_cached_base_css at 1.0 must be byte-for-byte identity"
        );
        let scaled = build_css_scaled(&cfg, 1.5);
        assert_ne!(
            scaled, css,
            "theme {theme_name}: 1.5x scaled CSS must differ"
        );
        let mut s_depth: i32 = 0;
        for ch in strip_css_comments(&scaled).chars() {
            if ch == '{' {
                s_depth += 1;
            } else if ch == '}' {
                s_depth -= 1;
                assert!(s_depth >= 0);
            }
        }
        assert_eq!(
            s_depth, 0,
            "theme {theme_name}: scaled CSS braces unbalanced"
        );
    }

    // Direct scale_css_px (via scale_cached_base_css) precision check: layout/font px scales, 1px borders/hairlines stay crisp
    let mini =
        ".box { border: 1px solid #fff; padding: 10px 20px; font-size: 12px; min-height: 1px; }";
    assert_eq!(scale_cached_base_css(mini, 1.0), mini);
    let scaled_mini = scale_cached_base_css(mini, 1.5);
    assert!(scaled_mini.contains("border: 1px solid #fff;"));
    assert!(scaled_mini.contains("padding: 15px 30px;"));
    assert!(scaled_mini.contains("font-size: 18px;"));
    assert!(scaled_mini.contains("min-height: 1px;"));
}

// =============================================================================
// 12. PURE UI: ui::format non-GTK formatting contracts
// =============================================================================

#[test]
fn ui_format_pure_sell_hint_key_changes_and_price_formatting_contracts() {
    // 1. format_sell_threshold_hint
    let sd_with_wealth_ex = crate::price::wealth::SellDecision {
        threshold_ex: 85.0,
        wealth_ex: 1200.0,
        strictness_label: "Balanced".to_string(),
        ..Default::default()
    };
    assert_eq!(
        format_sell_threshold_hint(&sd_with_wealth_ex, 100.0),
        "Gear ~12 Div · Balanced ≥85 Ex"
    );
    let sd_with_wealth_div = crate::price::wealth::SellDecision {
        threshold_ex: 150.0,
        wealth_ex: 1200.0,
        strictness_label: "Strict".to_string(),
        ..Default::default()
    };
    assert_eq!(
        format_sell_threshold_hint(&sd_with_wealth_div, 100.0),
        "Gear ~12 Div · Strict ≥1.5 Div"
    );
    let sd_manual = crate::price::wealth::SellDecision {
        threshold_ex: 50.0,
        wealth_ex: 0.0,
        strictness_label: "Manual".to_string(),
        is_manual: true,
        ..Default::default()
    };
    assert_eq!(
        format_sell_threshold_hint(&sd_manual, 100.0),
        "Manual ≥50 Ex"
    );

    // 2. key_changes: `%` before AND after arrow (`31% → 65%`) + cap-drop priority ordering
    let deltas = StatDeltas {
        old_fire_res: 31.0,
        new_fire_res: 65.0,
        fire_res: 34.0,
        fire_res_max_old: 75.0,
        fire_res_max_new: 75.0,
        old_cold_res: 75.0,
        new_cold_res: 62.0,
        cold_res: -13.0,
        cold_res_max_old: 75.0,
        cold_res_max_new: 75.0,
        move_speed_pct: 10.0,
        life: 85.0,
        ..Default::default()
    };
    let changes = key_changes(&deltas);
    assert_eq!(
        changes[0].0, "Cold Res",
        "res cap drop must sort first (prio 100)"
    );
    assert_eq!(changes[0].1, "75% → 62%");
    assert_eq!(changes[0].2, "warn");

    let fire_row = changes
        .iter()
        .find(|(lbl, _, _)| lbl == "Fire Res")
        .expect("Fire Res must appear in key_changes");
    assert_eq!(
        fire_row.1, "31% → 65%",
        "resistance % must appear before and after arrow"
    );
    assert_eq!(fire_row.2, "pos");

    // 3. Pure price formatting helpers
    assert_eq!(format_price_ex(0.0, 100.0), "0 Ex");
    assert_eq!(format_price_ex(0.004, 100.0), "<0.01 Ex");
    assert_eq!(format_price_ex(0.25, 100.0), "0.25 Ex");
    assert_eq!(format_price_ex(3.5, 100.0), "3.5 Ex");
    assert_eq!(format_price_ex(45.0, 100.0), "45 Ex");
    assert_eq!(format_price_ex(150.0, 100.0), "1.5 Div");
    assert_eq!(format_price_ex(12_000.0, 100.0), "120 Div");
    assert_eq!(format_price_alt(150.0, 100.0), "150 Ex");
    assert_eq!(format_price_alt(25.0, 100.0), "0.25 Div");
    assert!(has_price_spread(12.0, 20.0, 28.0, 100.0));
    assert_eq!(format_price_range(12.0, 28.0, 100.0), "12–28 Ex");
    assert_eq!(format_price_range(180.0, 320.0, 100.0), "1.8–3.2 Div");
    assert_eq!(format_price_range(80.0, 150.0, 100.0), "80 Ex–1.5 Div");

    // 4. Certainty classification & pill text
    let index_est = PriceEstimate {
        ok: true,
        source: PriceSource::PoeNinja,
        divine_ex_rate: 100.0,
        quick_sell_ex: 96.0,
        fair_ex: 100.0,
        patient_ex: 104.0,
        confidence: PriceConfidence::High,
        confidence_pct: 94,
        comp_count: 0,
        ..Default::default()
    };
    let index_cert = classify_price_certainty(&index_est);
    assert_eq!(index_cert.level, PriceCertainty::High);
    assert_eq!(index_cert.liquidity, MarketLiquidity::LeagueIndex);
    assert!(!index_cert.needs_tilde);
    assert_eq!(format_price_pill_text(&index_est, false), "1 Div");

    let mut barren_est = index_est.clone();
    barren_est.source = PriceSource::Trade2Comps;
    barren_est.comp_count = 2;
    assert_eq!(
        classify_price_certainty(&barren_est).level,
        PriceCertainty::Dead
    );

    let mut rl_est = index_est.clone();
    rl_est.error = Some("HTTP 429 rate-limited".into());
    assert_eq!(
        classify_price_certainty(&rl_est).level,
        PriceCertainty::Weak
    );
    assert_eq!(format_price_pill_text(&rl_est, false), "Rate Ltd");
}

// =============================================================================
// 13. PURE UI: tooltip_content glossary & rich tooltip spec invariants
// =============================================================================

#[test]
fn ui_tooltip_content_glossary_lookup_rich_specs_and_zero_em_dashes() {
    // 1. Glossary alias & normalization resolution
    assert_eq!(canonical_glossary_key("es"), Some("energy_shield"));
    assert_eq!(canonical_glossary_key("AR"), Some("armour"));
    assert_eq!(canonical_glossary_key("ci"), Some("chaos_inoculation"));
    assert_eq!(canonical_glossary_key("ilvl"), Some("item_level"));
    assert_eq!(
        canonical_glossary_key("Energy Shield"),
        Some("energy_shield")
    );
    assert_eq!(canonical_glossary_key("other"), None);
    assert_eq!(glossary_short_label("energy_shield"), "Energy Shield");

    // 2. Inline rich-text parser: exact byte spans, Pango escaping, filtering
    let parsed = parse_rich_text(
        "Scales **100%** with [[armour]] & [[resistance_cap|75% Cap]] (<tag>)",
        "#88b4e6",
        "#4a6b94",
    );
    assert_eq!(
        parsed.plain_text,
        "Scales 100% with Armour & 75% Cap (<tag>)"
    );
    assert_eq!(parsed.links.len(), 2);
    assert_eq!(&parsed.plain_text[parsed.links[0].0.clone()], "Armour");
    assert_eq!(parsed.links[0].1, "armour");
    assert_eq!(&parsed.plain_text[parsed.links[1].0.clone()], "75% Cap");
    assert_eq!(parsed.links[1].1, "resistance_cap");
    assert!(parsed.markup.contains("&amp;") && parsed.markup.contains("&lt;tag&gt;"));

    let filtered = parse_rich_text_filtered(
        "Links [[armour]] and [[evasion]]",
        "#88b4e6",
        "#4a6b94",
        |k| k != "armour",
    );
    assert_eq!(filtered.links.len(), 1);
    assert_eq!(filtered.links[0].1, "evasion");

    // 3. Broad sweep of glossary tooltips & rich spec generators: non-empty + ZERO em-dashes (`—`)
    for key in [
        "armour",
        "evasion",
        "energy_shield",
        "ehp",
        "resistances",
        "resistance_cap",
        "chaos_inoculation",
        "spirit",
        "item_level",
        "prefix",
        "suffix",
        "fair_value",
        "instant_buyout",
        "price_fixer",
        "reforge_3to1",
        "stash_regex",
        "precursor_tablet",
        "sekhema_relic",
    ] {
        let tip = glossary_tooltip(key).unwrap_or_else(|| panic!("missing glossary key {key}"));
        assert_tooltip_no_em_dash(key, &tip);
    }

    let sample_eval = SlotEvaluation {
        slot: "Body Armour".into(),
        decision: SlotDecision::Good,
        verdict: SlotVerdict::Upgrade,
        ..Default::default()
    };
    let sample_price = PriceEstimate {
        ok: true,
        source: PriceSource::Trade2Comps,
        divine_ex_rate: 100.0,
        quick_sell_ex: 80.0,
        fair_ex: 100.0,
        patient_ex: 130.0,
        confidence: PriceConfidence::High,
        confidence_pct: 84,
        comp_count: 10,
        instant_count: 7,
        ..Default::default()
    };
    let sample_res = ComparisonResult {
        ok: true,
        price: Some(sample_price.clone()),
        slots: vec![sample_eval.clone()],
        ..Default::default()
    };
    let sample_ws = WaystoneReport {
        name: "Waystone (Tier 15)".into(),
        tier: 15,
        area_level: 79,
        decision: SlotDecision::Good,
        verdict: WaystoneVerdict::SafeToRun,
        mods: vec![WaystoneModRisk {
            text: "25% increased Monster Pack Size".into(),
            severity: WaystoneSeverity::Safe,
            reason: "Bonus density".into(),
        }],
        ..Default::default()
    };
    let sample_tab = evaluate_tablet_or_relic(
        "Item Class: Tablet\nRarity: Magic\nBreach Precursor Tablet\n--------\nAffects 8 Maps in Range (implicit)\n--------\n7% increased Quantity of Items found in your Maps\n",
        None,
    )
    .expect("sample tablet");
    let sample_reforge = ReforgeEvInfo {
        input_name: "Lesser Iron Rune".into(),
        output_name: "Iron Rune".into(),
        input_ex: 2.0,
        output_ex: 8.0,
        profit_ex: 2.0,
        roi_pct: 33.3,
        profitable: true,
    };
    let sample_affix = RankedAffix {
        text: "+80 to maximum Life".into(),
        affix_type: AffixType::Prefix,
        tier: AffixTier::Rare,
        priority: 85,
        tag: "Core".into(),
        mod_tier: Some(2),
        roll_pct: Some(90),
    };

    let generated_specs: Vec<(&str, RichTooltip)> = vec![
        (
            "explain_modifier_line",
            explain_modifier_line(
                "+80 to maximum Life",
                Some("PRE"),
                Some(2),
                Some(90),
                None,
                Some("Ring 1"),
            ),
        ),
        (
            "explain_affix",
            explain_affix(&sample_affix, Some("Ring 1")),
        ),
        ("explain_prop_chip_ilvl", explain_prop_chip("iLv 82")),
        ("explain_prop_chip_open", explain_prop_chip("1P/2S open")),
        (
            "explain_hero_kpi_dps",
            explain_hero_kpi("DPS", &sample_eval),
        ),
        (
            "explain_hero_kpi_ehp",
            explain_hero_kpi("EHP", &sample_eval),
        ),
        (
            "explain_price_kpi_fair",
            explain_price_kpi("FAIR VALUE", &sample_price),
        ),
        ("explain_price_pill", explain_price_pill(&sample_res, false)),
        (
            "explain_waystone_kpi",
            explain_waystone_kpi("VERDICT", &sample_ws),
        ),
        (
            "explain_tablet_relic_report",
            explain_tablet_relic_report(&sample_tab, 100.0),
        ),
        ("explain_reforge_ev", explain_reforge_ev(&sample_reforge)),
        ("explain_craft_tab_button", explain_craft_tab_button()),
        ("explain_control_pin", explain_control("pin", None)),
        (
            "explain_section_header",
            explain_section_header("KEY CHANGES"),
        ),
        ("explain_table_column", explain_table_column("DELTA")),
    ];

    for (label, tip) in &generated_specs {
        assert_tooltip_no_em_dash(label, tip);
    }
}
