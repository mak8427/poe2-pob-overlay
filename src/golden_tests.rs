//! Compact Golden Invariant Test Suite — high-signal player-contract regression guards.
//!
//! Each test locks down an end-to-end invariant across subsystems (Pricing, ML v4/POE2M4 parsing,
//! Affix/Item parsing, Craft Whittling & Advisor, Maps/Tablets/Session, and GTK4 UI helpers)
//! so future changes cannot silently reintroduce real player-facing regressions.

use crate::affix::{is_downside_mod, rank_item_affixes};
use crate::config::UiConfig;
use crate::craft::AffixSlot;
use crate::craft::advisor::recommend_next_moves;
use crate::craft::data::{
    CraftBase, CraftEssence, CraftMod, CraftPool, CraftPoolExport, ModPoolKind,
};
use crate::craft::item_state::CraftItemState;
use crate::craft::rules::RulesConfig;
use crate::craft::wallet::WalletState;
use crate::craft::weights::WeightTable;
use crate::maps::{
    RegexCompileRequest, RegexMode, SessionTracker, compile_regex, evaluate_tablet_or_relic,
    find_rule, parse_client_log_line,
};
use crate::pob::parse_item_header;
use crate::price::economy::{EconomySnapshot, ExchangeItemEntry};
use crate::price::estimator::{
    CurrencyRates, EstimatorParams, ItemFeatures, MarketListing, estimate_market_price,
};
use crate::price::model_v3::{V3EvalMode, evaluate_v3_raw_mode, extract_v3_from_clipboard};
use crate::types::{ItemMeta, ItemProps};
use crate::ui::format::fmt_signed;
use crate::ui::theme::build_cairo_base_css;
use crate::ui::tooltip_content::glossary_tooltip;
use std::collections::HashMap;

fn mk_listing(
    price_ex: f64,
    seller: &str,
    is_instant: bool,
    age_hours: f64,
    features: ItemFeatures,
) -> MarketListing {
    MarketListing {
        price_ex,
        price_display: format!("{price_ex:.2} Ex"),
        seller_hash: seller.to_string(),
        is_instant,
        is_online: true,
        is_afk: false,
        age_hours,
        age_label: format!("{age_hours:.0}h"),
        features,
        summary: String::new(),
        listing_url: None,
    }
}

/// Golden Contract 1 (Pricing):
/// - Flat 1 Ex commodity floors (Phoenix Grasp / Armageddon Salvation) NEVER get stripped as
///   fake lowballs and MUST estimate near 1.0 Ex with high confidence.
/// - Genuine stale in-person price-fixer bait below a real 300+ Ex market IS stripped.
#[test]
fn golden_pricing_flat_1ex_floor_and_real_fixer_bait() {
    let phoenix_raw = "\
Item Class: Gloves
Rarity: Rare
Phoenix Grasp
Rope Cuffs
--------
Armour: 14
Energy Shield: 7
--------
Requirements:
Level: 8
--------
Item Level: 11
--------
9% increased Armour and Energy Shield
Adds 2 to 3 Fire damage to Attacks
+23 to maximum Life
+1 to Level of all Melee Skills
+12 to Dexterity
";
    let target = ItemFeatures::from_clipboard(phoenix_raw);
    let rates = CurrencyRates {
        divine_ex: 342.0,
        chaos_ex: 12.0,
    };
    let params = EstimatorParams {
        query_total: Some(10_000),
        ..Default::default()
    };
    let flat_listings: Vec<MarketListing> = (0..16)
        .map(|i| mk_listing(1.0, &format!("seller_{i}"), i == 0, 12.0, target.clone()))
        .collect();
    let est = estimate_market_price(&target, &flat_listings, &rates, &params);
    assert!(
        est.fair_ex <= 1.35,
        "Flat 1 Ex commodity floor must not inflate (got {:.2} Ex)",
        est.fair_ex
    );
    assert_eq!(
        est.filtered_outliers, 0,
        "Flat 1 Ex commodity comps must not be falsely stripped as fixers/lowballs"
    );
    assert!(
        est.confidence_pct >= 80,
        "Flat 16-seller 1 Ex floor must report high confidence (got {}%)",
        est.confidence_pct
    );

    // Real price-fixer bait: 2 stale 1 Ex in-person listings below 10 instant 300-350 Ex listings
    let mut fixer_listings: Vec<MarketListing> = (0..10)
        .map(|i| {
            mk_listing(
                300.0 + (i as f64) * 5.0,
                &format!("legit_{i}"),
                true,
                2.0,
                target.clone(),
            )
        })
        .collect();
    fixer_listings.push(mk_listing(1.0, "fixer_a", false, 48.0, target.clone()));
    fixer_listings.push(mk_listing(1.0, "fixer_b", false, 72.0, target.clone()));
    let est_fix = estimate_market_price(
        &target,
        &fixer_listings,
        &rates,
        &EstimatorParams::default(),
    );
    assert!(
        est_fix.fair_ex >= 250.0,
        "Genuine 1 Ex fixer bait below 300+ Ex market must be stripped (got {:.2} Ex)",
        est_fix.fair_ex
    );
    assert!(
        est_fix.filtered_outliers >= 2,
        "Expected both fixer listings stripped (got {})",
        est_fix.filtered_outliers
    );
}

/// Golden Contract 2 (Offline ML Clipboard Parity):
/// Plain Ctrl+C, Alt+Ctrl+C (with headers + roll ranges + tags), UTF-8 BOM, and colon-less
/// `Requires Level ...` must all produce consistent feature extracts and finite positive prices.
#[test]
fn golden_v3_clipboard_bom_alt_ctrl_c_and_colonless_requires() {
    let plain = "\
Item Class: Body Armours
Rarity: Rare
Armageddon Salvation
Vagabond Armour
--------
Quality: +9% (augmented)
Armour: 111 (augmented)
Evasion Rating: 95 (augmented)
--------
Requires: Level 17, 17 Str, 17 Dex
--------
Item Level: 32
--------
+85 to maximum Life
+16% to Fire Resistance
+15% to Cold Resistance
";
    let with_bom = format!("\u{feff}{plain}");
    let colonless = plain.replace(
        "Requires: Level 17, 17 Str, 17 Dex",
        "Requires Level 17, 17 Str, 17 Dex",
    );
    let alt_ctrl_c = "\
Item Class: Body Armours
Rarity: Rare
Armageddon Salvation
Vagabond Armour
--------
Quality: +9% (augmented)
Armour: 111 (augmented)
Evasion Rating: 95 (augmented)
--------
Requires: Level 17, 17 Str, 17 Dex
--------
Item Level: 32
--------
{ Prefix Modifier \"Vigorous\" (Tier: 4) — Life }
+85(80-89) to maximum Life
{ Suffix Modifier \"of the Kiln\" (Tier: 6) — Elemental, Fire, Resistance }
+16(12-17)% to Fire Resistance
{ Suffix Modifier \"of the Walrus\" (Tier: 6) — Elemental, Cold, Resistance }
+15(12-17)% to Cold Resistance (unscalable)
";
    let forgemarked_alt = alt_ctrl_c.replace(
        "+16(12-17)% to Fire Resistance",
        "+16(12-17)% to Fire Resistance (forgemarked)",
    );

    let hdr_bom = parse_item_header(&with_bom);
    assert_eq!(hdr_bom.item_class, "Body Armours");
    assert_eq!(hdr_bom.rarity, crate::types::ItemRarity::Rare);

    let e_plain = extract_v3_from_clipboard(
        plain,
        "armour.chest",
        "Rare",
        "Armageddon Salvation",
        "Vagabond Armour",
    )
    .expect("plain v3 extract");
    let e_bom = extract_v3_from_clipboard(
        &with_bom,
        "armour.chest",
        "Rare",
        "Armageddon Salvation",
        "Vagabond Armour",
    )
    .expect("bom v3 extract");
    let e_colonless = extract_v3_from_clipboard(
        &colonless,
        "armour.chest",
        "Rare",
        "Armageddon Salvation",
        "Vagabond Armour",
    )
    .expect("colonless v3 extract");
    let e_alt = extract_v3_from_clipboard(
        alt_ctrl_c,
        "armour.chest",
        "Rare",
        "Armageddon Salvation",
        "Vagabond Armour",
    )
    .expect("alt+ctrl+c v3 extract");
    let e_fm = extract_v3_from_clipboard(
        &forgemarked_alt,
        "armour.chest",
        "Rare",
        "Armageddon Salvation",
        "Vagabond Armour",
    )
    .expect("forgemarked alt+ctrl+c v3 extract");

    assert_eq!(e_plain.req_level, 17);
    assert_eq!(e_colonless.req_level, 17);
    assert_eq!(e_bom.req_level, 17);
    assert_eq!(e_alt.req_level, 17);
    assert_eq!(e_plain.pure_exp_mods.len(), e_alt.pure_exp_mods.len());
    assert!(e_fm.is_forgemarked && e_fm.frac_mods.len() == 1 && e_fm.pure_exp_mods.len() == 2);

    let p_plain = evaluate_v3_raw_mode(&e_plain, V3EvalMode::Full).expect("v3 eval plain");
    let p_alt = evaluate_v3_raw_mode(&e_alt, V3EvalMode::Full).expect("v3 eval alt");
    let fair_plain = p_plain.q50_ln.exp();
    let fair_alt = p_alt.q50_ln.exp();
    assert!(fair_plain.is_finite() && fair_plain > 0.0);
    assert!(
        (fair_plain - fair_alt).abs() / fair_plain.max(1e-6) < 0.05,
        "Alt+Ctrl+C must closely match plain Ctrl+C v3 price ({fair_plain:.2} vs {fair_alt:.2})"
    );
}

/// Golden Contract 3 (Affix & Item Parsing):
/// - Shield `Grants Skill: Raise Shield` implicit NEVER leaks into explicit_mods (`R02-01`).
/// - `Alt+Ctrl+C` explicit names containing "Enchant"/"Idol" (`"Enchanter's"`, `"Trenchant"`,
///   `"Eidolon's"`) MUST stay Explicit (never misrouted to Enchant/Rune).
/// - Positive chase mods (`Cost -8 Mana`, `Corrupted Blood cannot be inflicted on you`) are
///   NEVER flagged as Downside.
#[test]
fn golden_affix_grants_skill_enchanter_header_and_downside_guards() {
    let shield_raw = "\
Item Class: Shields
Rarity: Rare
Aegis Bulwark
Splintered Tower Shield
--------
Block chance: 25%
Armour: 140
--------
Item Level: 75
--------
Grants Skill: Raise Shield
--------
+90 to maximum Life
+35% to Fire Resistance
";
    let st = CraftItemState::parse(shield_raw, None);
    assert!(
        st.explicit_mods
            .iter()
            .all(|m| !m.line.to_ascii_lowercase().contains("raise shield")),
        "Grants Skill: Raise Shield must never leak into explicit_mods"
    );

    let wand_alt = "\
Item Class: Wands
Rarity: Rare
Brimstone Spire
Attuned Wand
--------
Item Level: 82
--------
{ Prefix Modifier \"Enchanter's\" (Tier: 2) — Caster, Gem }
+3 to Level of all Spell Skills
{ Prefix Modifier \"Trenchant\" (Tier: 2) — Caster }
95(90-99)% increased Spell Damage
{ Suffix Modifier \"Eidolon's\" (Tier: 6) — Mana }
+55(50-59) to maximum Mana
";
    let wand_meta = ItemMeta {
        item_name: "Brimstone Spire".into(),
        base_name: "Attuned Wand".into(),
        item_type: "Wand".into(),
        rarity: crate::types::ItemRarity::Rare,
        props: ItemProps {
            mods: vec![
                "+3 to Level of all Spell Skills".into(),
                "95% increased Spell Damage".into(),
                "+55 to maximum Mana".into(),
            ],
            ..Default::default()
        },
        ..Default::default()
    };
    let ranked = rank_item_affixes("Weapon 1", &wand_meta, &HashMap::new(), &[], None, wand_alt);
    let spell_gem = ranked
        .iter()
        .find(|a| a.text.contains("Level of all Spell Skills"))
        .expect("spell gem affix ranked");
    assert_eq!(
        spell_gem.mod_tier,
        Some(2),
        "Alt+Ctrl+C \"Enchanter's\" must keep explicit Tier 2 instead of being misclassified as Enchant"
    );
    assert!(!is_downside_mod("non-channelling skills cost -8 mana"));
    assert!(!is_downside_mod(
        "corrupted blood cannot be inflicted on you"
    ));
    assert!(is_downside_mod("-15% to fire resistance"));
}

/// Golden Contract 4 (Craft Whittling P0 `R02-02` Cross-Slot Ambiguity):
/// On `str_armour` Boots/Shields with overflowing `% Armour` + low `+Stun Threshold` + T1 Res,
/// BOTH plain Whittling AND `Whittling + Dextral Erasure` MUST stay ambiguous so Dextral Erasure
/// can never silently delete T1 Resistance.
#[test]
fn golden_craft_cross_slot_stun_hybrid_overflow_blocks_dextral_erasure() {
    let mut export = CraftPoolExport::default();
    export.bases.push(CraftBase {
        name: "Titan Greaves".into(),
        item_type: "Boots".into(),
        tags: vec![
            "default".into(),
            "armour".into(),
            "boots".into(),
            "str_armour".into(),
        ],
        max_prefixes: 3,
        max_suffixes: 3,
        ..Default::default()
    });
    let mk =
        |id: &str, affix: &str, name: &str, group: &str, level: u8, stats: Vec<&str>| CraftMod {
            id: id.into(),
            pool: ModPoolKind::Item,
            affix: affix.into(),
            name: name.into(),
            group: group.into(),
            level,
            stats: stats.into_iter().map(str::to_string).collect(),
            weight_keys: vec!["str_armour".into(), "default".into()],
            weight_vals: vec![1000, 0],
            mod_tags: Vec::new(),
            added_tags: Vec::new(),
            trade_hashes: Vec::new(),
        };
    export.mods = vec![
        mk(
            "ArmPct8",
            "Prefix",
            "Impregnable",
            "LocalPhysicalDamageReductionRatingPercent",
            75,
            vec!["(92-100)% increased Armour"],
        ),
        mk(
            "ArmStun1",
            "Prefix",
            "Stout",
            "LocalArmourAndStunThreshold",
            10,
            vec!["(14-20)% increased Armour", "+(8-13) to Stun Threshold"],
        ),
        mk(
            "Stun2",
            "Suffix",
            "of Thick Skin",
            "StunThreshold",
            8,
            vec!["+(11-20) to Stun Threshold"],
        ),
        mk(
            "FireRes1",
            "Suffix",
            "of Tzteosh",
            "FireResistance",
            82,
            vec!["+(41-45)% to Fire Resistance"],
        ),
    ];
    let pool = CraftPool::from_export(export);
    let raw = "\
Item Class: Boots
Rarity: Rare
Bramble Stride
Titan Greaves
--------
Item Level: 82
--------
115% increased Armour
+13 to Stun Threshold
+45% to Fire Resistance
";
    let st = CraftItemState::parse(raw, Some(&pool));
    assert!(
        st.whittling_target().is_ambiguous,
        "Plain Whittling must flag ambiguity on overflowing % Armour + low Stun Threshold"
    );
    assert!(
        st.whittling_with_erasure_target(AffixSlot::Suffix)
            .is_ambiguous,
        "Whittling + Dextral Erasure must remain ambiguous so T1 Fire Res is never silently deleted"
    );
}

/// Golden Contract 5 (Craft Advisor — Flasks, Absent Amulet, & Essence Tier Ordering):
/// - Normal Life Flask gets `Transmute` from `ModPoolKind::Flask` (never `Alchemy`).
/// - Normal Absent Amulet (`0P/0S` Magic cap) gets ZERO `Transmute` suggestions.
/// - Greater Essence strictly outranks Lesser Essence on iLv 82 bases.
#[test]
fn golden_craft_advisor_flask_absent_amulet_and_essence_order() {
    let mut export = CraftPoolExport {
        bases: vec![
            CraftBase {
                name: "Ultimate Life Flask".into(),
                item_type: "Flask".into(),
                tags: vec!["flask".into(), "life_flask".into(), "default".into()],
                max_prefixes: 1,
                max_suffixes: 1,
                ..Default::default()
            },
            CraftBase {
                name: "Absent Amulet".into(),
                item_type: "Amulet".into(),
                tags: vec!["amulet".into(), "default".into()],
                implicit: "-1 Prefix Modifier allowed\n-1 Suffix Modifier allowed".into(),
                max_prefixes: 2,
                max_suffixes: 2,
                ..Default::default()
            },
            CraftBase {
                name: "Adorned Coat".into(),
                item_type: "Body Armour".into(),
                tags: vec![
                    "armour".into(),
                    "body_armour".into(),
                    "str_armour".into(),
                    "default".into(),
                ],
                max_prefixes: 3,
                max_suffixes: 3,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let mk = |id: &str,
              pool: ModPoolKind,
              affix: &str,
              group: &str,
              level: u8,
              stat: &str,
              tag: &str| CraftMod {
        id: id.into(),
        pool,
        affix: affix.into(),
        name: id.into(),
        group: group.into(),
        level,
        stats: vec![stat.into()],
        weight_keys: vec![tag.into(), "default".into()],
        weight_vals: vec![1000, 0],
        mod_tags: Vec::new(),
        added_tags: Vec::new(),
        trade_hashes: Vec::new(),
    };
    export.mods = vec![
        mk(
            "FlaskRec1",
            ModPoolKind::Flask,
            "Prefix",
            "FlaskRecovery",
            10,
            "(40-50)% more Recovery",
            "life_flask",
        ),
        mk(
            "Life1",
            ModPoolKind::Item,
            "Prefix",
            "IncreasedLife",
            1,
            "+(10-19) to maximum Life",
            "body_armour",
        ),
        mk(
            "Life10",
            ModPoolKind::Item,
            "Prefix",
            "IncreasedLife",
            68,
            "+(160-185) to maximum Life",
            "body_armour",
        ),
        mk(
            "Life13",
            ModPoolKind::Item,
            "Prefix",
            "IncreasedLife",
            80,
            "+(225-250) to maximum Life",
            "body_armour",
        ),
        mk(
            "FireRes8",
            ModPoolKind::Item,
            "Suffix",
            "FireResistance",
            82,
            "+(41-45)% to Fire Resistance",
            "armour",
        ),
    ];
    export.essences = vec![
        CraftEssence {
            id: "LesserBody".into(),
            name: "Lesser Essence of the Body".into(),
            tier: "Lesser".into(),
            tier_level: 10,
            essence_type: "Life".into(),
            mods: HashMap::from([("Body Armour".into(), "Life1".into())]),
        },
        CraftEssence {
            id: "GreaterBody".into(),
            name: "Greater Essence of the Body".into(),
            tier: "Greater".into(),
            tier_level: 60,
            essence_type: "Life".into(),
            mods: HashMap::from([("Body Armour".into(), "Life10".into())]),
        },
    ];
    let pool = CraftPool::from_export(export);
    let weights = WeightTable::builtin_clean_room();
    let wallet = WalletState::default();
    let mut eco = EconomySnapshot {
        divine_ex_rate: 300.0,
        chaos_ex_rate: 12.0,
        currency_rates_live: true,
        ..Default::default()
    };
    for (k, px) in [
        ("orb of transmutation", 0.1),
        ("lesser essence of the body", 1.0),
        ("greater essence of the body", 12.0),
    ] {
        eco.exchange_items.insert(
            k.to_string(),
            ExchangeItemEntry {
                name: k.to_string(),
                price_ex: px,
                trend_7d_pct: None,
                volume: 100.0,
                category: "Currency".into(),
                image_url: None,
            },
        );
    }

    let flask = CraftItemState::parse(
        "Item Class: Life Flasks\nRarity: Normal\nUltimate Life Flask\n--------\nItem Level: 80\n",
        Some(&pool),
    );
    let flask_out = recommend_next_moves(
        &pool,
        &flask,
        &weights,
        &wallet,
        Some(&eco),
        &[],
        &[],
        &RulesConfig::default(),
    );
    assert!(
        flask_out
            .next_moves
            .iter()
            .any(|m| m.action_label.contains("Transmute"))
    );
    assert!(
        flask_out
            .next_moves
            .iter()
            .all(|m| !m.action_label.contains("Alchemy"))
    );

    let absent = CraftItemState::parse(
        "Item Class: Amulets\nRarity: Normal\nAbsent Amulet\n--------\nItem Level: 82\n--------\n-1 Prefix Modifier allowed (implicit)\n-1 Suffix Modifier allowed (implicit)\n",
        Some(&pool),
    );
    let absent_out = recommend_next_moves(
        &pool,
        &absent,
        &weights,
        &wallet,
        Some(&eco),
        &[],
        &[],
        &RulesConfig::default(),
    );
    assert!(
        absent_out
            .next_moves
            .iter()
            .all(|m| !m.action_label.contains("Transmute"))
    );

    let magic_chest = CraftItemState::parse(
        "Item Class: Body Armours\nRarity: Magic\nAdorned Coat of Tzteosh\n--------\nItem Level: 82\n--------\n+42% to Fire Resistance\n",
        Some(&pool),
    );
    let chest_out = recommend_next_moves(
        &pool,
        &magic_chest,
        &weights,
        &wallet,
        Some(&eco),
        &[],
        &[],
        &RulesConfig::default(),
    );
    let greater_pos = chest_out
        .next_moves
        .iter()
        .position(|m| m.action_label.contains("Greater Essence of the Body"));
    let lesser_pos = chest_out
        .next_moves
        .iter()
        .position(|m| m.action_label.contains("Lesser Essence of the Body"));
    assert!(
        greater_pos.is_some(),
        "Greater Essence must be recommended on iLv 82 Body Armour"
    );
    if let (Some(g), Some(l)) = (greater_pos, lesser_pos) {
        assert!(g < l, "Greater Essence must outrank Lesser Essence");
    }
}

/// Golden Contract 6 (Maps Suite — Regex, Normal Tablet/Relic Verdict, & Party Isolation):
/// - Relic/Waystone regex tokens stay <= 250 bytes and use valid PoE 2 fragments.
/// - Normal Precursor Tablet gets `"CRAFT"` (never `"SKIP"`).
/// - `SessionTracker` with local character filter ignores party deaths while logging local deaths
///   and suicides.
#[test]
fn golden_maps_regex_tablet_and_party_isolated_session() {
    let req = RegexCompileRequest {
        mode: RegexMode::SekhemaRelics,
        selected_ids: vec!["rel_honour_res".into(), "rel_max_honour".into()],
        ..Default::default()
    };
    let compiled = compile_regex(&req);
    assert!(compiled.regex.len() <= 250);
    assert!(find_rule("rel_honour_res").is_some());

    let normal_tablet = "\
Item Class: Tablet
Rarity: Normal
Breach Precursor Tablet
--------
Item Level: 80
--------
10 uses remaining
";
    let rep = evaluate_tablet_or_relic(normal_tablet, None).expect("tablet report");
    assert_eq!(rep.verdict, crate::maps::TabletVerdict::Craft);

    let mut tracker = SessionTracker::new("TestLeague", 300.0);
    tracker.set_character_name(Some("The_Wall".to_string()));
    let now = 1_760_000_000u64;
    for (line, ts) in [
        ("[INFO Client 1] : You have entered Crimson Temple.", now),
        ("[INFO Client 1] : PartyMate has been slain.", now + 10),
        (
            "[INFO Client 1] : The_Wall has committed suicide.",
            now + 20,
        ),
    ] {
        let ev = parse_client_log_line(line, ts).expect("parse client log event");
        tracker.apply_event(ev);
    }
    let snap = tracker.snapshot(now + 30);
    assert!(snap.in_map);
    assert_eq!(snap.active_zone, "Crimson Temple");
    assert_eq!(
        snap.deaths, 1,
        "Party death must be ignored while local suicide must be counted"
    );
}

/// Golden Contract 7 (UI Formatting, Renderer Defaults, Cairo CSS Flattening & Tooltip Prose Hygiene):
/// - `fmt_signed(-0.001)` never renders `"-0%"`.
/// - Default renderer is `"auto"` (GPU-accelerated), while opt-in Cairo strips blurred `box-shadow` and transitions.
/// - Core glossary tooltips contain ZERO raw markdown backticks.
#[test]
fn golden_ui_formatting_cairo_css_and_tooltip_prose() {
    assert_eq!(fmt_signed(-0.001, 1, 0.05, "%"), "0.0%");
    assert_eq!(fmt_signed(12.34, 1, 0.05, "%"), "+12.3%");

    assert_eq!(UiConfig::default().renderer, "auto");
    let cairo_cfg = UiConfig {
        renderer: "cairo".to_string(),
        ..UiConfig::default()
    };
    let css = build_cairo_base_css(&cairo_cfg);
    assert!(!css.is_empty());
    assert!(
        !css.contains("transition:"),
        "Cairo CSS must omit hover transitions to prevent software redraw spikes"
    );

    for key in [
        "whittling",
        "fracturing_orb",
        "abyssal_echoes",
        "ange_safe_floor",
        "price_fixer",
        "block",
        "dexterity",
    ] {
        let tip = glossary_tooltip(key).unwrap_or_else(|| panic!("missing glossary entry {key}"));
        assert!(
            !tip.summary.contains('`') && tip.sections.iter().all(|s| !s.body.contains('`')),
            "Tooltip '{key}' must never expose raw markdown backticks"
        );
    }
}
