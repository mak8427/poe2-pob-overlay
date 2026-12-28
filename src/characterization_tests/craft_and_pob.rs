//! Phase 1 Characterization Tests (1C): Craft Solver & PoB Domain Contracts.
//!
//! Deterministic, offline, zero-LuaJIT, zero-GTK regression guards locking down
//! core behavioral invariants across `src/craft/` and `src/pob/` prior to
//! architectural refactoring.

use std::collections::{HashMap, HashSet};

use crate::affix::rank_item_affixes;
use crate::config::{BuildProfile, ScoringWeights};
use crate::craft::advisor::{eval_bone_unveil_prob_with_range, recommend_next_moves};
use crate::craft::data::{
    AffixSlot, CraftBase, CraftEssence, CraftLiquidEmotion, CraftMod, CraftPool, CraftPoolExport,
    ModPoolKind,
};
use crate::craft::item_state::{CraftItemState, ItemRarity};
use crate::craft::profit::{
    ProfitCraftVerdict, ProfitMoveRecommendation, ProfitVerificationState,
    reanchor_profit_report_to_live_price, recommend_profit_moves_with_live_price,
};
use crate::craft::rules::{CraftAction, RulesConfig, validate_action};
use crate::craft::sim::VirtualBenchState;
use crate::craft::solver::{
    BasePoolModel, CraftPlanAction, CraftSolverConfig, CraftTargetSpec, SolveMode,
    extract_plan_report, solve_budget_survival, solve_craft_policy, solve_min_ev,
};
use crate::craft::wallet::WalletState;
use crate::craft::weights::{WeightProvenance, WeightTable};
use crate::craft::{CraftService, analyze_item_with_pool_arc_and_live_price};
use crate::guide::parse_pob_xml_guide;
use crate::pob::archetypes::{
    BuildArchetypeAtlas, BuildDetectionInput, DamageShares, EquippedSkillGroup, LiveSkill,
    StatSensitivity,
};
use crate::pob::breakage::{analyze_slot_breakage, analyze_slot_breakage_with_meta};
use crate::pob::build_doctor::{BuildDoctorInput, build_doctor_report};
use crate::pob::tiering::{
    compute_potential_tier_label, encounter_bench_for_level, evaluate_upgrade_tier, score_to_tier,
};
use crate::pob::trade_gen::{
    TradeUrlContext, build_weighted_sum_trade_url_with_context, slot_to_trade2_category,
    slot_to_trade2_category_with_subtype,
};
use crate::pob::waystone::evaluate_waystone;
use crate::pob::{
    is_poe_item, normalize_item_potential_for_level, parse_item_header, render_markdown,
};
use crate::price::economy::{EconomySnapshot, ExchangeItemEntry};
use crate::types::{
    AffixType, BreakageKind, BreakageSeverity, CharacterInfo, ComparisonResult, DoctorCategory,
    DoctorSeverity, ItemMeta, ItemProps, ModKind, PotentialSummary, RawMod, RoiCategory,
    SkillDelta, SlotDecision, SlotEvaluation, SlotLeverage, SlotVerdict, StatDeltas,
    UpgradeTierCode, WaystoneSeverity, WaystoneVerdict,
};

// =============================================================================
// Shared Deterministic Test Fixtures
// =============================================================================

#[allow(clippy::too_many_arguments)]
fn mk_mod(
    id: &str,
    pool: ModPoolKind,
    affix: &str,
    name: &str,
    group: &str,
    level: u8,
    stats: &[&str],
    weight_keys: &[&str],
    weight_vals: &[u32],
    added_tags: &[&str],
    trade_hashes: &[u64],
) -> CraftMod {
    CraftMod {
        id: id.to_string(),
        pool,
        affix: affix.to_string(),
        name: name.to_string(),
        group: group.to_string(),
        level,
        stats: stats.iter().map(|s| (*s).to_string()).collect(),
        weight_keys: weight_keys.iter().map(|s| (*s).to_string()).collect(),
        weight_vals: weight_vals.to_vec(),
        mod_tags: Vec::new(),
        added_tags: added_tags.iter().map(|s| (*s).to_string()).collect(),
        trade_hashes: trade_hashes.to_vec(),
    }
}

/// Self-contained deterministic `CraftPool` fixture with known Prefix/Suffix mod tiers,
/// ordered tag weights (including zero-weight tag gates), `ilvl` gates, Veiled mods,
/// Essences, Quiver/Sceptre/Ring/Body bases, and Liquid Emotion anoint recipes.
fn build_synthetic_craft_pool() -> CraftPool {
    let mut export = CraftPoolExport {
        pob_version: "0.27.0-char-1c".to_string(),
        ..Default::default()
    };

    export.bases = vec![
        CraftBase {
            id: "CharRingRuby".into(),
            name: "Ruby Ring".into(),
            item_type: "Ring".into(),
            tags: vec!["default".into(), "ring".into()],
            implicit: "+(20-30)% to Fire Resistance".into(),
            max_prefixes: 3,
            max_suffixes: 3,
            ..Default::default()
        },
        CraftBase {
            id: "CharRingDusk".into(),
            name: "Dusk Ring".into(),
            item_type: "Ring".into(),
            tags: vec!["default".into(), "ring".into()],
            implicit: "+1 Prefix Modifier allowed\n-1 Suffix Modifier allowed".into(),
            max_prefixes: 4,
            max_suffixes: 2,
            ..Default::default()
        },
        CraftBase {
            id: "CharRingBreach".into(),
            name: "Breach Ring".into(),
            item_type: "Ring".into(),
            tags: vec!["default".into(), "ring".into()],
            implicit: "+20% to Maximum Quality".into(),
            max_prefixes: 3,
            max_suffixes: 3,
            ..Default::default()
        },
        CraftBase {
            id: "CharQuiverBroadhead".into(),
            name: "Broadhead Quiver".into(),
            item_type: "Quiver".into(),
            tags: vec!["default".into(), "quiver".into()],
            implicit: "Adds 1 to 3 Physical Damage to Attacks".into(),
            max_prefixes: 3,
            max_suffixes: 3,
            ..Default::default()
        },
        CraftBase {
            id: "CharSceptreRattling".into(),
            name: "Rattling Sceptre".into(),
            item_type: "Sceptre".into(),
            tags: vec!["default".into(), "one_hand_weapon".into(), "sceptre".into()],
            implicit: "Grants Skill: Level 10 Skeletal Warrior".into(),
            max_prefixes: 3,
            max_suffixes: 3,
            socket_limit: 1,
            ..Default::default()
        },
        CraftBase {
            id: "CharBodyVileRobe".into(),
            name: "Vile Robe".into(),
            item_type: "Body Armour".into(),
            sub_type: "Energy Shield".into(),
            tags: vec![
                "armour".into(),
                "body_armour".into(),
                "int_armour".into(),
                "default".into(),
            ],
            energy_shield: 190.0,
            max_prefixes: 3,
            max_suffixes: 3,
            socket_limit: 2,
            ..Default::default()
        },
    ];

    export.mods = vec![
        // === Prefixes (Ring / Body / Quiver / Sceptre) ===
        mk_mod(
            "LifeT3",
            ModPoolKind::Item,
            "Prefix",
            "Hale",
            "IncreasedLife",
            1,
            &["+(20-39) to maximum Life"],
            &["ring", "body_armour", "quiver", "default"],
            &[1, 1, 1, 0],
            &[],
            &[3299347043],
        ),
        mk_mod(
            "LifeT2",
            ModPoolKind::Item,
            "Prefix",
            "Rotund",
            "IncreasedLife",
            54,
            &["+(80-99) to maximum Life"],
            &["ring", "body_armour", "quiver", "default"],
            &[1, 1, 1, 0],
            &[],
            &[3299347043],
        ),
        mk_mod(
            "LifeT1",
            ModPoolKind::Item,
            "Prefix",
            "Vigorous",
            "IncreasedLife",
            82,
            &["+(130-149) to maximum Life"],
            &["ring", "body_armour", "quiver", "default"],
            &[1, 1, 1, 0],
            &[],
            &[3299347043],
        ),
        mk_mod(
            "ManaT2",
            ModPoolKind::Item,
            "Prefix",
            "Beryl",
            "IncreasedMana",
            12,
            &["+(30-49) to maximum Mana"],
            &["ring", "sceptre", "default"],
            &[1, 1, 0],
            &[],
            &[1050105434],
        ),
        mk_mod(
            "ManaT1",
            ModPoolKind::Item,
            "Prefix",
            "Mazarine",
            "IncreasedMana",
            75,
            &["+(120-139) to maximum Mana"],
            &["ring", "sceptre", "default"],
            &[1, 1, 0],
            &[],
            &[1050105434],
        ),
        mk_mod(
            "FlatFireT2",
            ModPoolKind::Item,
            "Prefix",
            "Heated",
            "FireDamage",
            18,
            &["Adds (4-7) to (10-14) Fire Damage to Attacks"],
            &["ring", "quiver", "default"],
            &[1, 1, 0],
            &[],
            &[1573130764],
        ),
        mk_mod(
            "FlatFireT1",
            ModPoolKind::Item,
            "Prefix",
            "Cremating",
            "FireDamage",
            76,
            &["Adds (25-34) to (46-58) Fire Damage to Attacks"],
            &["ring", "quiver", "default"],
            &[1, 1, 0],
            &[],
            &[1573130764],
        ),
        mk_mod(
            "FlatColdT1",
            ModPoolKind::Item,
            "Prefix",
            "Entombing",
            "ColdDamage",
            72,
            &["Adds (20-28) to (40-50) Cold Damage to Attacks"],
            &["ring", "quiver", "default"],
            &[1, 1, 0],
            &[],
            &[4067062424],
        ),
        mk_mod(
            "SceptreSpiritPctT1",
            ModPoolKind::Item,
            "Prefix",
            "Transcendent",
            "LocalIncreasedSpiritPercent",
            72,
            &["(45-55)% increased Spirit"],
            &["sceptre", "default"],
            &[1, 0],
            &[],
            &[3981240776],
        ),
        // Ordered tag gate test: explicitly blocks `quiver` BEFORE `default = 1`!
        mk_mod(
            "NoQuiverOrderGate",
            ModPoolKind::Item,
            "Prefix",
            "Warded",
            "LocalEnergyShieldPercent",
            20,
            &["(30-45)% increased Energy Shield"],
            &["quiver", "default"],
            &[0, 1],
            &[],
            &[4015621042],
        ),
        // === Suffixes ===
        mk_mod(
            "FireResT2",
            ModPoolKind::Item,
            "Suffix",
            "of the Whelpling",
            "FireResistance",
            10,
            &["+(12-18)% to Fire Resistance"],
            &["ring", "body_armour", "quiver", "default"],
            &[1, 1, 1, 0],
            &[],
            &[3372524247],
        ),
        mk_mod(
            "FireResT1",
            ModPoolKind::Item,
            "Suffix",
            "of Tzteosh",
            "FireResistance",
            80,
            &["+(41-45)% to Fire Resistance"],
            &["ring", "body_armour", "quiver", "default"],
            &[1, 1, 1, 0],
            &[],
            &[3372524247],
        ),
        mk_mod(
            "ColdResT1",
            ModPoolKind::Item,
            "Suffix",
            "of Haast",
            "ColdResistance",
            76,
            &["+(41-45)% to Cold Resistance"],
            &["ring", "body_armour", "quiver", "default"],
            &[1, 1, 1, 0],
            &[],
            &[4220027924],
        ),
        mk_mod(
            "LightResT1",
            ModPoolKind::Item,
            "Suffix",
            "of Ephij",
            "LightningResistance",
            76,
            &["+(41-45)% to Lightning Resistance"],
            &["ring", "body_armour", "quiver", "default"],
            &[1, 1, 1, 0],
            &[],
            &[1671376347],
        ),
        mk_mod(
            "ChaosResT1",
            ModPoolKind::Item,
            "Suffix",
            "of Bameth",
            "ChaosResistance",
            78,
            &["+(24-27)% to Chaos Resistance"],
            &["ring", "body_armour", "quiver", "default"],
            &[1, 1, 1, 0],
            &[],
            &[2923486259],
        ),
        mk_mod(
            "StrengthT2",
            ModPoolKind::Item,
            "Suffix",
            "of the Brute",
            "Strength",
            15,
            &["+(10-15) to Strength"],
            &["ring", "body_armour", "sceptre", "default"],
            &[1, 1, 1, 0],
            &[],
            &[4080418644],
        ),
        mk_mod(
            "StrengthT1",
            ModPoolKind::Item,
            "Suffix",
            "of the Goliath",
            "Strength",
            66,
            &["+(28-33) to Strength"],
            &["ring", "body_armour", "sceptre", "default"],
            &[1, 1, 1, 0],
            &[],
            &[4080418644],
        ),
        mk_mod(
            "AttackSpeedT1",
            ModPoolKind::Item,
            "Suffix",
            "of Celebration",
            "AttackSpeed",
            74,
            &["(14-18)% increased Attack Speed"],
            &["quiver", "sceptre", "default"],
            &[1, 1, 0],
            &[],
            &[210067635],
        ),
        mk_mod(
            "MinionLevelsT1",
            ModPoolKind::Item,
            "Suffix",
            "of the Necromancer",
            "MinionSkillGemLevels",
            78,
            &["+3 to Level of all Minion Skills"],
            &["sceptre", "default"],
            &[1, 0],
            &[],
            &[3811191316],
        ),
        // Perfect-Essence exclusive mod (weight 0 on random orb pool)
        mk_mod(
            "EssenceRingAllResPerfect",
            ModPoolKind::Item,
            "Suffix",
            "of the Essence",
            "AllResistances",
            75,
            &["+(16-20)% to all Elemental Resistances"],
            &["default"],
            &[0],
            &[],
            &[2901986750],
        ),
        // === Veiled Abyssal Mods (distinct Prefix vs Suffix pools for unveil split testing) ===
        mk_mod(
            "VeiledPrefixLife",
            ModPoolKind::Veiled,
            "Prefix",
            "Ulaman's",
            "AbyssLife",
            65,
            &["+(85-105) to maximum Life"],
            &["ring", "quiver", "sceptre", "default"],
            &[1, 1, 1, 0],
            &[],
            &[3299347043],
        ),
        mk_mod(
            "VeiledPrefixDamage",
            ModPoolKind::Veiled,
            "Prefix",
            "Amanamu's",
            "AbyssDamage",
            65,
            &["(30-40)% increased Elemental Damage with Attacks"],
            &["ring", "quiver", "default"],
            &[1, 1, 0],
            &[],
            &[1573130764],
        ),
        mk_mod(
            "VeiledSuffixChaos",
            ModPoolKind::Veiled,
            "Suffix",
            "of Kurgal",
            "AbyssChaosRes",
            65,
            &["+(18-22)% to Chaos Resistance"],
            &["ring", "quiver", "sceptre", "default"],
            &[1, 1, 1, 0],
            &[],
            &[2923486259],
        ),
        mk_mod(
            "VeiledSuffixCrit",
            ModPoolKind::Veiled,
            "Suffix",
            "of Kulemak",
            "AbyssCrit",
            65,
            &["(20-30)% increased Critical Damage Bonus"],
            &["ring", "quiver", "sceptre", "default"],
            &[1, 1, 1, 0],
            &[],
            &[737908626],
        ),
    ];

    export.essences = vec![
        CraftEssence {
            id: "CharGreaterEssenceLife".into(),
            name: "Greater Essence of the Body".into(),
            tier: "Greater".into(),
            tier_level: 60,
            essence_type: "Life".into(),
            mods: HashMap::from([
                ("Ring".into(), "LifeT2".into()),
                ("Body Armour".into(), "LifeT2".into()),
                ("Quiver".into(), "LifeT2".into()),
            ]),
        },
        CraftEssence {
            id: "CharPerfectEssenceRes".into(),
            name: "Perfect Essence of Insulation".into(),
            tier: "Perfect".into(),
            tier_level: 75,
            essence_type: "Resistance".into(),
            mods: HashMap::from([
                ("Ring".into(), "EssenceRingAllResPerfect".into()),
                ("Body Armour".into(), "EssenceRingAllResPerfect".into()),
                ("Quiver".into(), "EssenceRingAllResPerfect".into()),
            ]),
        },
    ];

    export.liquid_emotions = vec![
        CraftLiquidEmotion {
            name: "Anoint_ThickSkin".into(),
            notable: "Thick Skin".into(),
            recipe: vec![
                "Diluted Liquid Ire".into(),
                "Diluted Liquid Guilt".into(),
                "Diluted Liquid Ire".into(),
            ],
            stats: vec![
                "12% increased maximum Life".into(),
                "+15% to all Elemental Resistances".into(),
            ],
            kind: "anoint".into(),
            ..Default::default()
        },
        CraftLiquidEmotion {
            name: "Anoint_HeavyStrikes".into(),
            notable: "Heavy Strikes".into(),
            recipe: vec![
                "Liquid Paranoia".into(),
                "Liquid Envy".into(),
                "Diluted Liquid Greed".into(),
            ],
            stats: vec![
                "25% increased Physical Damage".into(),
                "10% increased Attack Speed".into(),
            ],
            kind: "anoint".into(),
            ..Default::default()
        },
    ];

    CraftPool::from_export(export)
}

fn build_synthetic_economy() -> EconomySnapshot {
    let mut econ = EconomySnapshot {
        league: "Conquerors of Wraeclast".into(),
        divine_ex_rate: 120.0,
        chaos_ex_rate: 3.0,
        ..Default::default()
    };
    let entries: &[(&str, f64)] = &[
        ("Exalted Orb", 1.0),
        ("Greater Exalted Orb", 6.0),
        ("Perfect Exalted Orb", 45.0),
        ("Regal Orb", 0.5),
        ("Greater Regal Orb", 3.0),
        ("Perfect Regal Orb", 18.0),
        ("Orb of Transmutation", 0.1),
        ("Orb of Augmentation", 0.1),
        ("Orb of Alchemy", 0.5),
        ("Chaos Orb", 3.0),
        ("Greater Chaos Orb", 12.0),
        ("Perfect Chaos Orb", 60.0),
        ("Orb of Annulment", 15.0),
        ("Vaal Orb", 2.0),
        ("Fracturing Orb", 90.0),
        ("Armourer's Scrap", 0.25),
        ("Blacksmith's Whetstone", 0.25),
        ("Arcanist's Etcher", 0.4),
        ("Gnawed Jawbone", 2.0),
        ("Preserved Jawbone", 10.0),
        ("Ancient Jawbone", 45.0),
        ("Gnawed Collarbone", 2.0),
        ("Preserved Collarbone", 10.0),
        ("Ancient Collarbone", 45.0),
        ("Gnawed Rib", 2.0),
        ("Preserved Rib", 10.0),
        ("Ancient Rib", 45.0),
        ("Omen of Whittling", 40.0),
        ("Omen of Sinistral Erasure", 18.0),
        ("Omen of Dextral Erasure", 18.0),
        ("Omen of Sinistral Exaltation", 10.0),
        ("Omen of Dextral Exaltation", 10.0),
        ("Omen of Sinistral Annulment", 22.0),
        ("Omen of Dextral Annulment", 22.0),
        ("Omen of Light", 30.0),
        ("Omen of Abyssal Echoes", 25.0),
        ("Omen of Sinistral Necromancy", 14.0),
        ("Omen of Dextral Necromancy", 14.0),
        ("Greater Essence of the Body", 4.0),
        ("Perfect Essence of Insulation", 28.0),
        ("Diluted Liquid Ire", 0.5),
        ("Diluted Liquid Guilt", 1.0),
        ("Diluted Liquid Greed", 2.0),
        ("Liquid Paranoia", 8.0),
        ("Liquid Envy", 8.0),
        ("Glacial Rune", 1.0),
        ("Desert Rune", 1.0),
        ("Storm Rune", 1.0),
        ("Soul Core of Tacati", 60.0),
        ("Gemcutter's Prism", 3.0),
    ];
    for &(name, price_ex) in entries {
        econ.exchange_items.insert(
            name.to_ascii_lowercase(),
            ExchangeItemEntry {
                name: name.to_string(),
                category: "Currency".to_string(),
                price_ex,
                trend_7d_pct: None,
                volume: 500.0,
                image_url: None,
            },
        );
    }
    econ
}

fn mk_character(level: i64, class: &str, ascendancy: Option<&str>) -> CharacterInfo {
    CharacterInfo {
        level,
        class_name: class.to_string(),
        ascend_class_name: ascendancy.map(str::to_string),
        main_socket_group: 1,
        last_league: "Conquerors of Wraeclast".to_string(),
        ..Default::default()
    }
}

fn mk_base_stat_deltas() -> StatDeltas {
    StatDeltas {
        dps_key: "CombinedDPS".to_string(),
        old_dps: 100_000.0,
        new_dps: 100_000.0,
        old_avg_hit: 50_000.0,
        new_avg_hit: 50_000.0,
        old_speed: 2.0,
        new_speed: 2.0,
        old_action_speed: 1.0,
        new_action_speed: 1.0,
        old_ehp: 40_000.0,
        new_ehp: 40_000.0,
        old_phys_max: 12_000.0,
        new_phys_max: 12_000.0,
        old_fire_max: 18_000.0,
        new_fire_max: 18_000.0,
        old_cold_max: 18_000.0,
        new_cold_max: 18_000.0,
        old_light_max: 18_000.0,
        new_light_max: 18_000.0,
        old_ele_max: 18_000.0,
        new_ele_max: 18_000.0,
        old_chaos_max: 10_000.0,
        new_chaos_max: 10_000.0,
        old_worst_max_hit: 10_000.0,
        new_worst_max_hit: 10_000.0,
        old_life: 3_000.0,
        new_life: 3_000.0,
        old_spirit: 100.0,
        new_spirit: 100.0,
        old_spirit_unreserved: 15.0,
        new_spirit_unreserved: 15.0,
        old_fire_res: 75.0,
        new_fire_res: 75.0,
        old_cold_res: 75.0,
        new_cold_res: 75.0,
        old_light_res: 75.0,
        new_light_res: 75.0,
        old_chaos_res: 35.0,
        new_chaos_res: 35.0,
        fire_res_max_old: 75.0,
        cold_res_max_old: 75.0,
        light_res_max_old: 75.0,
        chaos_res_max_old: 75.0,
        fire_res_max_new: 75.0,
        cold_res_max_new: 75.0,
        light_res_max_new: 75.0,
        chaos_res_max_new: 75.0,
        old_str: 180.0,
        new_str: 180.0,
        old_dex: 140.0,
        new_dex: 140.0,
        old_int: 120.0,
        new_int: 120.0,
        ..Default::default()
    }
}

// =============================================================================
// 1. Craft Domain Characterization Tests (`src/craft/`)
// =============================================================================

#[test]
fn craft_item_state_parses_rarities_locks_special_bases_and_runes() {
    let pool = build_synthetic_craft_pool();

    // 1a. Normal item: 3P/3S open, craftable
    let normal_ring = "\
Item Class: Rings
Rarity: Normal
Ruby Ring
--------
Item Level: 82
--------
+26% to Fire Resistance (implicit)
";
    let st_norm = CraftItemState::parse(normal_ring, Some(&pool));
    assert_eq!(st_norm.rarity, ItemRarity::Normal);
    assert_eq!(st_norm.base_name, "Ruby Ring");
    assert_eq!(st_norm.ilvl, 82);
    assert!(st_norm.is_craftable());
    assert_eq!(st_norm.max_prefixes, 3);
    assert_eq!(st_norm.max_suffixes, 3);
    assert_eq!(st_norm.open_prefixes, 3);
    assert_eq!(st_norm.open_suffixes, 3);

    // 1b. Magic item: Magic clamps to 1P/1S while preserving rare_max_prefixes/suffixes
    let magic_ring = "\
Item Class: Rings
Rarity: Magic
Rotund Ruby Ring of the Whelpling
--------
Item Level: 82
--------
+24% to Fire Resistance (implicit)
--------
+88 to maximum Life
+15% to Fire Resistance
";
    let st_magic = CraftItemState::parse(magic_ring, Some(&pool));
    assert_eq!(st_magic.rarity, ItemRarity::Magic);
    assert_eq!(st_magic.base_name, "Ruby Ring");
    assert!(st_magic.is_craftable());
    assert_eq!(st_magic.max_prefixes, 1);
    assert_eq!(st_magic.max_suffixes, 1);
    assert_eq!(st_magic.open_prefixes, 0);
    assert_eq!(st_magic.open_suffixes, 0);
    assert_eq!(st_magic.rare_open_prefixes(), 2);
    assert_eq!(st_magic.rare_open_suffixes(), 2);

    // 1c. Rare item with Fractured Prefix + revealed Desecrated Suffix + open slot tracking
    let rare_frac_desec = "\
Item Class: Rings
Rarity: Rare
Grim Knot
Ruby Ring
--------
Item Level: 82
--------
{ Implicit Modifier }
+25% to Fire Resistance (implicit)
--------
{ Fractured Prefix Modifier \"Vigorous\" (Tier: 1) }
+142(130-149) to maximum Life (fractured)
{ Prefix Modifier \"Mazarine\" (Tier: 1) }
+131(120-139) to maximum Mana
{ Desecrated Suffix Modifier \"of Kurgal\" (Tier: 1) }
+20(18-22)% to Chaos Resistance (desecrated)
";
    let st_rare = CraftItemState::parse(rare_frac_desec, Some(&pool));
    assert_eq!(st_rare.rarity, ItemRarity::Rare);
    assert!(st_rare.is_craftable());
    assert!(st_rare.is_advanced_copy);
    assert!(st_rare.has_fractured());
    assert!(st_rare.has_desecrated());
    assert!(!st_rare.has_unrevealed_desecrated());
    assert_eq!(st_rare.open_prefixes, 1);
    assert_eq!(st_rare.open_suffixes, 2);
    assert_eq!(st_rare.non_fractured_count(Some(AffixSlot::Prefix)), 1);
    assert_eq!(st_rare.non_fractured_count(Some(AffixSlot::Suffix)), 1);
    assert_eq!(st_rare.non_fractured_count(None), 2);

    // 1d. Unrevealed Desecrated mod detection (blocks Whittling until revealed at Well of Souls)
    let rare_unrev = "\
Item Class: Rings
Rarity: Rare
Dusk Seal
Ruby Ring
--------
Item Level: 82
--------
+90 to maximum Life
Desecrated Prefix
";
    let st_unrev = CraftItemState::parse(rare_unrev, Some(&pool));
    assert!(st_unrev.has_desecrated());
    assert!(st_unrev.has_unrevealed_desecrated());
    assert!(st_unrev.whittling_target().blocked_by_unrevealed_desecrated);

    // 1e. Immutable items: Unique, Corrupted, Mirrored, Sanctified, Unidentified
    let unique_ring = "\
Item Class: Rings
Rarity: Unique
Polcirkeln
Sapphire Ring
--------
Item Level: 70
--------
+30% to Cold Resistance
";
    let st_unique = CraftItemState::parse(unique_ring, Some(&pool));
    assert_eq!(st_unique.rarity, ItemRarity::Unique);
    assert!(!st_unique.is_craftable());
    assert!(
        st_unique
            .lock_reason()
            .is_some_and(|r| r.contains("Unique"))
    );

    let corrupted_ring = format!("{normal_ring}--------\nCorrupted\n");
    let st_corr = CraftItemState::parse(&corrupted_ring, Some(&pool));
    assert!(st_corr.corrupted);
    assert!(!st_corr.is_craftable());
    assert!(
        st_corr
            .lock_reason()
            .is_some_and(|r| r.contains("Corrupted"))
    );

    let mirrored_ring = format!("{normal_ring}--------\nMirrored\n");
    let st_mirr = CraftItemState::parse(&mirrored_ring, Some(&pool));
    assert!(st_mirr.mirrored);
    assert!(!st_mirr.is_craftable());

    let unid_ring = "\
Item Class: Rings
Rarity: Rare
Ruby Ring
--------
Item Level: 82
--------
Unidentified
";
    let st_unid = CraftItemState::parse(unid_ring, Some(&pool));
    assert!(st_unid.unidentified);
    assert!(!st_unid.is_craftable());

    // 1f. Quiver: max_quality == 0 (cannot use Armourer's Scrap), pre-lock skips quality
    let quiver_raw = "\
Item Class: Quivers
Rarity: Rare
Gale Quiver
Broadhead Quiver
--------
Item Level: 82
--------
Adds 1 to 3 Physical Damage to Attacks (implicit)
--------
+90 to maximum Life
+42% to Fire Resistance
";
    let st_quiv = CraftItemState::parse(quiver_raw, Some(&pool));
    assert_eq!(st_quiv.item_type, "Quiver");
    assert_eq!(
        st_quiv.max_quality, 0,
        "Quivers cannot gain Quality in PoE 2"
    );
    assert!(st_quiv.is_craftable());
    let quiv_checks = st_quiv.pre_lock_checklist();
    assert!(
        quiv_checks
            .iter()
            .filter(|c| c.label.to_ascii_lowercase().contains("quality"))
            .all(|c| !c.applicable),
        "Quiver pre-lock checklist must mark Quality not applicable, got {quiv_checks:?}"
    );

    // 1g. Sceptre: Spirit property stays out of explicit_mods, max_quality == 20
    let sceptre_raw = "\
Item Class: Sceptres
Rarity: Rare
Soul Call
Rattling Sceptre
--------
Spirit: 100
--------
Sockets: S
--------
Item Level: 82
--------
Grants Skill: Level 10 Skeletal Warrior
--------
50% increased Spirit
+3 to Level of all Minion Skills
";
    let st_scep = CraftItemState::parse(sceptre_raw, Some(&pool));
    assert_eq!(st_scep.item_type, "Sceptre");
    assert_eq!(st_scep.max_quality, 20);
    assert_eq!(st_scep.max_sockets, 1);
    assert_eq!(st_scep.sockets, 1);
    assert_eq!(st_scep.empty_sockets, 1);
    assert!(
        st_scep
            .explicit_mods
            .iter()
            .all(|m| !m.line.starts_with("Spirit:")),
        "Property line 'Spirit: 100' must not leak into explicit_mods"
    );

    // 1h. Rune-socketed Body Armour: tracks sockets, filled_rune_sockets, empty_sockets, keeps runes separate
    let rune_chest = "\
Item Class: Body Armours
Rarity: Rare
Astral Shroud
Vile Robe
--------
Quality: +20% (augmented)
Energy Shield: 310 (augmented)
--------
Sockets: S S
--------
Item Level: 82
--------
+12% to Cold Resistance (rune)
--------
+95 to maximum Life
+43% to Fire Resistance
";
    let st_chest = CraftItemState::parse(rune_chest, Some(&pool));
    assert_eq!(st_chest.quality, 20);
    assert_eq!(st_chest.sockets, 2);
    assert_eq!(st_chest.filled_rune_sockets, 1);
    assert_eq!(st_chest.empty_sockets, 1);
    assert_eq!(st_chest.runes.len(), 1);
    assert!(st_chest.runes[0].contains("Cold Resistance"));
    assert_eq!(st_chest.explicit_mods.len(), 2);

    // 1i. Special ring bases: Dusk Ring (4P/2S) and Breach Ring (40% max quality)
    let dusk_ring = "\
Item Class: Rings
Rarity: Rare
Dusk Loop
Dusk Ring
--------
Item Level: 82
--------
+1 Prefix Modifier allowed (implicit)
-1 Suffix Modifier allowed (implicit)
--------
+90 to maximum Life
";
    let st_dusk = CraftItemState::parse(dusk_ring, Some(&pool));
    assert_eq!(st_dusk.max_prefixes, 4);
    assert_eq!(st_dusk.max_suffixes, 2);
    assert_eq!(st_dusk.open_prefixes, 3);
    assert_eq!(st_dusk.open_suffixes, 2);

    let breach_ring = "\
Item Class: Rings
Rarity: Rare
Chayula's Eye
Breach Ring
--------
Item Level: 82
--------
+20% to Maximum Quality (implicit)
--------
+90 to maximum Life
";
    let st_breach = CraftItemState::parse(breach_ring, Some(&pool));
    assert_eq!(st_breach.max_quality, 40);
}

#[test]
fn craft_pool_eligibility_ilvl_gates_and_ordered_tag_precedence() {
    let pool = build_synthetic_craft_pool();

    // Ring ilvl 60 excludes LifeT1 (ilvl 82) & FireResT1 (ilvl 80), includes LifeT2 (54) & LifeT3 (1)
    let ring_tags: HashSet<&str> = ["default", "ring"].into_iter().collect();
    let elig_60 = pool.eligible_mods_for_item(
        &ring_tags,
        60,
        &[ModPoolKind::Item],
        Some(AffixSlot::Prefix),
        true,
    );
    assert!(elig_60.iter().any(|e| e.mod_entry.id == "LifeT2"));
    assert!(!elig_60.iter().any(|e| e.mod_entry.id == "LifeT1"));
    // Ordered tag gate: `NoQuiverOrderGate` has weight_keys ["quiver", "default"] -> [0, 1],
    // so Ring matches `"default" = 1` while Quiver hits `"quiver" = 0` first and is excluded!
    assert!(
        elig_60
            .iter()
            .any(|e| e.mod_entry.id == "NoQuiverOrderGate")
    );

    let quiver_tags: HashSet<&str> = ["default", "quiver"].into_iter().collect();
    let elig_quiver = pool.eligible_mods_for_item(
        &quiver_tags,
        82,
        &[ModPoolKind::Item],
        Some(AffixSlot::Prefix),
        true,
    );
    assert!(
        !elig_quiver
            .iter()
            .any(|e| e.mod_entry.id == "NoQuiverOrderGate"),
        "Ordered weight_keys ['quiver': 0, 'default': 1] must block Quiver"
    );

    // At ilvl 82 on Ring, LifeT1 is eligible and ranked tier_rank == 1 out of 3 tiers
    let elig_82 = pool.eligible_mods_for_item(
        &ring_tags,
        82,
        &[ModPoolKind::Item],
        Some(AffixSlot::Prefix),
        true,
    );
    let life_t1 = elig_82
        .iter()
        .find(|e| e.mod_entry.id == "LifeT1")
        .expect("LifeT1 must be eligible at iLv 82");
    assert_eq!(life_t1.tier_rank, 1);
    assert_eq!(life_t1.total_tiers_for_base, 3);
    assert!(
        elig_82
            .iter()
            .all(|e| pool.mod_slot(e.mod_entry) == AffixSlot::Prefix),
        "Prefix slot filter must only return Prefixes"
    );

    // BasePoolModel builds cleanly for concrete target specs
    let ring_item = CraftItemState::parse(
        "Item Class: Rings\nRarity: Normal\nRuby Ring\n--------\nItem Level: 82\n",
        Some(&pool),
    );
    let t_life = CraftTargetSpec::from_pool_group(
        &pool,
        &ring_tags,
        82,
        "IncreasedLife",
        "T1 Life",
        AffixSlot::Prefix,
        1,
    );
    assert_eq!(t_life.min_ilvl, 82);
    let wt = WeightTable::builtin_clean_room();
    let model = BasePoolModel::build(&pool, &ring_item, &[t_life], &wt);
    assert_eq!(model.max_prefixes, 3);
    assert_eq!(model.max_suffixes, 3);
    assert!(!model.mutually_exclusive_targets);
}

#[test]
fn craft_solver_transitions_sum_to_one_and_dp_budget_monotonicity() {
    let pool = build_synthetic_craft_pool();
    let econ = build_synthetic_economy();
    let weights = WeightTable::builtin_clean_room();
    let ring_raw = "\
Item Class: Rings
Rarity: Normal
Ruby Ring
--------
Item Level: 82
--------
+25% to Fire Resistance (implicit)
";
    let item = CraftItemState::parse(ring_raw, Some(&pool));
    let tags = item.effective_tag_refs();

    let target_life = CraftTargetSpec::from_pool_group(
        &pool,
        &tags,
        82,
        "IncreasedLife",
        "T2+ Life",
        AffixSlot::Prefix,
        2,
    );
    let target_fire = CraftTargetSpec::from_pool_group(
        &pool,
        &tags,
        82,
        "FireResistance",
        "T1 Fire Res",
        AffixSlot::Suffix,
        1,
    );
    let targets = vec![target_life, target_fire];

    let cfg = CraftSolverConfig {
        mode: SolveMode::MinExpectedCost,
        base_cost_ex: 5.0,
        max_states: 8_000,
        ..Default::default()
    };
    let wallet = WalletState::default();

    // 1. Solve Min-EV policy and inspect every transition probability row in the MDP graph
    let policy = solve_min_ev(&pool, &item, &targets, &weights, &wallet, Some(&econ), &cfg);
    assert!(policy.feasible, "2-target ring plan must be feasible");
    assert!(policy.vi_converged, "Value Iteration must converge");
    assert!(
        policy.abstract_ev_ex.is_finite() && policy.abstract_ev_ex > 0.0,
        "Expected craft cost must be positive & finite, got {}",
        policy.abstract_ev_ex
    );
    assert!(policy.reachable_states > 1);

    let g = &policy.graph;
    let num_states = g.states.len();
    assert_eq!(g.state_action_offset.len(), num_states + 1);
    let mut checked_sa = 0usize;
    for sid in 0..num_states {
        let sa_start = g.state_action_offset[sid] as usize;
        let sa_end = g.state_action_offset[sid + 1] as usize;
        for sa_idx in sa_start..sa_end {
            let e_start = g.sa_edge_offset[sa_idx] as usize;
            let e_end = g.sa_edge_offset[sa_idx + 1] as usize;
            let mut sum = 0.0f64;
            for e_idx in e_start..e_end {
                let dst = g.edge_to[e_idx] as usize;
                let p = g.edge_prob[e_idx] as f64;
                assert!(dst < num_states, "Edge destination {dst} out of bounds");
                assert!(p.is_finite() && p >= 0.0, "Invalid edge probability {p}");
                sum += p;
            }
            assert!(
                (sum - 1.0).abs() < 1e-3,
                "State {sid} action slot {sa_idx} transition probs must sum to 1.0, got {sum:.6}"
            );
            checked_sa += 1;
        }
    }
    assert!(
        checked_sa > 0,
        "Solver graph must contain state-action transitions"
    );

    // 2. Plan extraction produces a valid finite step sequence
    let report = extract_plan_report(&policy, &pool, &wallet, Some(&econ), None);
    assert!(report.feasible);
    assert!(!report.steps.is_empty(), "Plan report must contain steps");
    assert!(report.expected_cost_ex.is_finite() && report.expected_cost_ex > 0.0);
    for (idx, step) in report.steps.iter().enumerate() {
        assert_eq!(step.step_num, idx + 1);
        assert!(!step.action_label.is_empty());
        assert!(step.cost_ex.is_finite() && step.cost_ex >= 0.0);
        assert!(
            step.hit_prob.is_finite() && (0.0..=1.0).contains(&step.hit_prob),
            "Step hit_prob out of [0,1]: {}",
            step.hit_prob
        );
    }

    // 3. Budget Survival DP: success probability is in [0, 1] and non-decreasing with budget
    let budgets = [5.0_f64, 25.0, 100.0, 400.0];
    let mut probs = Vec::with_capacity(budgets.len());
    for &b in &budgets {
        let w = WalletState {
            budget_ex: Some(b),
            ..Default::default()
        };
        let b_pol = solve_budget_survival(&pool, &item, &targets, &weights, &w, Some(&econ), &cfg);
        assert!(b_pol.feasible);
        let p = b_pol.dp_budget_success_prob;
        assert!(
            p.is_finite() && (0.0..=1.0).contains(&p),
            "Budget {b} survival prob out of [0,1]: {p}"
        );
        probs.push(p);
    }
    for win in probs.windows(2) {
        assert!(
            win[1] + 1e-6 >= win[0],
            "Budget survival prob must be non-decreasing across {budgets:?}, got {probs:?}"
        );
    }
    assert!(
        probs[3] > probs[0],
        "400 Ex budget must strictly outperform 5 Ex budget, got {probs:?}"
    );

    // 4. Infeasible guard: Corrupted item returns feasible == false without panicking
    let corr_item = CraftItemState::parse(&format!("{ring_raw}--------\nCorrupted\n"), Some(&pool));
    let corr_pol = solve_craft_policy(
        &pool,
        &corr_item,
        &targets,
        &weights,
        &wallet,
        Some(&econ),
        &cfg,
    );
    assert!(!corr_pol.feasible);
    assert!(corr_pol.warning.is_some());
}

#[test]
fn craft_sim_virtual_orbs_immutability_full_affix_fracture_and_what_if() {
    let pool = build_synthetic_craft_pool();
    let econ = build_synthetic_economy();
    let weights = WeightTable::builtin_clean_room();
    let rules_cfg = RulesConfig::default();

    // 1. Virtual progression: Normal -> Transmute -> Augment -> Regal -> Exalt -> Chaos -> Annul
    let normal_ring = CraftItemState::parse(
        "Item Class: Rings\nRarity: Normal\nRuby Ring\n--------\nItem Level: 82\n",
        Some(&pool),
    );
    let mut bench =
        VirtualBenchState::from_item_with_db(normal_ring, 0x00C0_FFEE_1234, Some(&pool));

    bench
        .apply_action(&CraftPlanAction::Transmute, &pool, &weights, Some(&econ))
        .expect("Transmute on Normal succeeds");
    assert_eq!(bench.item.rarity, ItemRarity::Magic);
    assert_eq!(bench.item.explicit_mods.len(), 1);

    bench
        .apply_action(&CraftPlanAction::Augment, &pool, &weights, Some(&econ))
        .expect("Augment on 1-mod Magic succeeds");
    assert_eq!(bench.item.rarity, ItemRarity::Magic);
    assert_eq!(bench.item.explicit_mods.len(), 2);

    // Regal on Magic -> Rare with 3 mods
    bench
        .apply_action(&CraftPlanAction::Regal, &pool, &weights, Some(&econ))
        .expect("Regal on Magic succeeds");
    assert_eq!(bench.item.rarity, ItemRarity::Rare);
    assert_eq!(bench.item.explicit_mods.len(), 3);

    // Regal on already-Rare must error cleanly
    assert!(
        bench
            .apply_action(&CraftPlanAction::Regal, &pool, &weights, Some(&econ))
            .is_err(),
        "Regal on Rare must fail"
    );

    // Exalt adds a 4th mod
    bench
        .apply_action(&CraftPlanAction::Exalt, &pool, &weights, Some(&econ))
        .expect("Exalt on 3-mod Rare succeeds");
    assert_eq!(bench.item.explicit_mods.len(), 4);

    // Chaos replaces one mod (still Rare, still 4 mods)
    bench
        .apply_action(&CraftPlanAction::Chaos, &pool, &weights, Some(&econ))
        .expect("Chaos on Rare succeeds");
    assert_eq!(bench.item.rarity, ItemRarity::Rare);
    assert_eq!(bench.item.explicit_mods.len(), 4);

    // Annul removes 1 mod (down to 3)
    bench
        .apply_action(&CraftPlanAction::Annul, &pool, &weights, Some(&econ))
        .expect("Annul on Rare succeeds");
    assert_eq!(bench.item.explicit_mods.len(), 3);

    // 2. EssenceMagic on Magic -> Rare guaranteeing LifeT2; PerfectEssence on Rare -> guarantees AllRes
    let magic_for_ess = CraftItemState::parse(
        "Item Class: Rings\nRarity: Magic\nRuby Ring of the Whelpling\n--------\nItem Level: 82\n--------\n+15% to Fire Resistance\n",
        Some(&pool),
    );
    let mut ess_bench = VirtualBenchState::from_item_with_db(magic_for_ess, 42, Some(&pool));
    ess_bench
        .apply_action(
            &CraftPlanAction::EssenceMagic {
                essence_id: "CharGreaterEssenceLife".into(),
                target_idx: 0,
            },
            &pool,
            &weights,
            Some(&econ),
        )
        .expect("Greater Essence on Magic upgrades to Rare");
    assert_eq!(ess_bench.item.rarity, ItemRarity::Rare);
    assert!(
        ess_bench
            .item
            .explicit_mods
            .iter()
            .any(|m| m.mod_id.as_deref() == Some("LifeT2")),
        "Greater Essence of the Body must guarantee LifeT2"
    );

    ess_bench
        .apply_action(
            &CraftPlanAction::PerfectEssence {
                essence_id: "CharPerfectEssenceRes".into(),
                target_idx: 0,
                crystallisation: None,
            },
            &pool,
            &weights,
            Some(&econ),
        )
        .expect("Perfect Essence on Rare succeeds");
    assert!(
        ess_bench
            .item
            .explicit_mods
            .iter()
            .any(|m| m.mod_id.as_deref() == Some("EssenceRingAllResPerfect")),
        "Perfect Essence must guarantee EssenceRingAllResPerfect"
    );

    // 3. Vaal / Corrupt legality via rules::validate_action
    assert!(validate_action(&ess_bench.item, &CraftAction::Vaal, rules_cfg).legal);

    // 4. Immutable items (Corrupted, Mirrored, Unique) reject orbs cleanly
    for raw in [
        "Item Class: Rings\nRarity: Rare\nDead Band\nRuby Ring\n--------\nItem Level: 82\n--------\n+90 to maximum Life\n--------\nCorrupted\n",
        "Item Class: Rings\nRarity: Rare\nMirror Band\nRuby Ring\n--------\nItem Level: 82\n--------\n+90 to maximum Life\n--------\nMirrored\n",
        "Item Class: Rings\nRarity: Unique\nPolcirkeln\nSapphire Ring\n--------\nItem Level: 82\n--------\n+30% to Cold Resistance\n",
    ] {
        let locked = CraftItemState::parse(raw, Some(&pool));
        assert!(!validate_action(&locked, &CraftAction::Vaal, rules_cfg).legal);
        let mut locked_bench = VirtualBenchState::from_item_with_db(locked, 7, Some(&pool));
        assert!(
            locked_bench
                .apply_action(&CraftPlanAction::Exalt, &pool, &weights, Some(&econ))
                .is_err(),
            "Immutable item must reject Exalt"
        );
        assert!(locked_bench.undo_stack.is_empty());
    }

    // 5. Full 3P/3S Rare rejects Exalt
    let full_rare = CraftItemState::parse(
        "\
Item Class: Rings
Rarity: Rare
Full Loop
Ruby Ring
--------
Item Level: 82
--------
{ Prefix Modifier \"Vigorous\" (Tier: 1) }
+140(130-149) to maximum Life
{ Prefix Modifier \"Mazarine\" (Tier: 1) }
+130(120-139) to maximum Mana
{ Prefix Modifier \"Cremating\" (Tier: 1) }
Adds 28(25-34) to 50(46-58) Fire Damage to Attacks
{ Suffix Modifier \"of Tzteosh\" (Tier: 1) }
+43(41-45)% to Fire Resistance
{ Suffix Modifier \"of Haast\" (Tier: 1) }
+42(41-45)% to Cold Resistance
{ Suffix Modifier \"of Ephij\" (Tier: 1) }
+44(41-45)% to Lightning Resistance
",
        Some(&pool),
    );
    assert_eq!(full_rare.open_prefixes, 0);
    assert_eq!(full_rare.open_suffixes, 0);
    let mut full_bench = VirtualBenchState::from_item_with_db(full_rare, 99, Some(&pool));
    assert!(
        full_bench
            .apply_action(&CraftPlanAction::Exalt, &pool, &weights, Some(&econ))
            .is_err(),
        "Full 6-affix Rare must reject Exalt"
    );

    // 6. Fractured mod preservation under Chaos and Annul
    let frac_rare = CraftItemState::parse(
        "\
Item Class: Rings
Rarity: Rare
Anchor Loop
Ruby Ring
--------
Item Level: 82
--------
{ Fractured Prefix Modifier \"Vigorous\" (Tier: 1) }
+145(130-149) to maximum Life (fractured)
{ Suffix Modifier \"of the Whelpling\" (Tier: 2) }
+15(12-18)% to Fire Resistance
",
        Some(&pool),
    );
    let mut frac_bench = VirtualBenchState::from_item_with_db(frac_rare, 1337, Some(&pool));
    for _ in 0..5 {
        frac_bench
            .apply_action(&CraftPlanAction::Chaos, &pool, &weights, Some(&econ))
            .expect("Chaos with 1 fractured + 1 non-fractured mod succeeds");
        assert!(
            frac_bench
                .item
                .explicit_mods
                .iter()
                .any(|m| m.is_fractured && m.line.contains("+145 to maximum Life")),
            "Chaos Orb must NEVER remove or overwrite a fractured modifier"
        );
    }
    frac_bench
        .apply_action(&CraftPlanAction::Annul, &pool, &weights, Some(&econ))
        .expect("Annul removes the lone non-fractured modifier");
    assert_eq!(frac_bench.item.explicit_mods.len(), 1);
    assert!(frac_bench.item.explicit_mods[0].is_fractured);
    assert!(
        frac_bench
            .apply_action(&CraftPlanAction::Annul, &pool, &weights, Some(&econ))
            .is_err(),
        "Annul must fail when only fractured modifiers remain"
    );
    assert!(
        frac_bench
            .apply_action(&CraftPlanAction::Chaos, &pool, &weights, Some(&econ))
            .is_err(),
        "Chaos must fail when only fractured modifiers remain"
    );

    // 7. What-If Editor: add, edit roll (min vs max), remove, undo, reset
    let blank_ring = CraftItemState::parse(
        "Item Class: Rings\nRarity: Normal\nRuby Ring\n--------\nItem Level: 82\n",
        Some(&pool),
    );
    let mut wi = VirtualBenchState::from_item_with_db(blank_ring, 1, Some(&pool));
    wi.add_what_if_mod("LifeT1", 0.0, &pool)
        .expect("What-if add LifeT1 succeeds");
    assert_eq!(wi.item.explicit_mods.len(), 1);
    let min_line = wi.item.explicit_mods[0].line.clone();
    assert!(
        min_line.contains("130"),
        "Roll 0.0 should yield min roll: {min_line}"
    );

    wi.edit_what_if_roll(0, 1.0, &pool)
        .expect("What-if edit roll to 1.0 succeeds");
    let max_line = wi.item.explicit_mods[0].line.clone();
    assert!(
        max_line.contains("149"),
        "Roll 1.0 should yield max roll: {max_line}"
    );
    assert_ne!(min_line, max_line);

    wi.remove_what_if_mod(0).expect("What-if remove succeeds");
    assert!(wi.item.explicit_mods.is_empty());

    assert!(wi.undo(), "Undo restores removed mod");
    assert_eq!(wi.item.explicit_mods.len(), 1);
    wi.reset();
    assert_eq!(wi.item.rarity, ItemRarity::Normal);
    assert!(wi.item.explicit_mods.is_empty());
}

#[test]
fn craft_advisor_profit_quiver_sceptre_full_rare_unveil_and_reanchor() {
    let pool = build_synthetic_craft_pool();
    let econ = build_synthetic_economy();
    let weights = WeightTable::builtin_clean_room();
    let wallet = WalletState::default();
    let rules_cfg = RulesConfig::default();

    // 1. Quiver: excludes Armourer's Scrap quality move & uses Jawbone (never Rib)
    let quiver_raw = "\
Item Class: Quivers
Rarity: Rare
Viper Quiver
Broadhead Quiver
--------
Item Level: 82
--------
Adds 1 to 3 Physical Damage to Attacks (implicit)
--------
+88 to maximum Life
Adds 26 to 52 Fire Damage to Attacks
+42% to Fire Resistance
";
    let quiv_report = analyze_item_with_pool_arc_and_live_price(
        Some(&pool),
        Some(&weights),
        &rules_cfg,
        quiver_raw,
        Some(&wallet),
        Some(&econ),
        &[],
        &[],
        Some((25.0, 18.0, 35.0)),
    );
    assert_eq!(quiv_report.item.max_quality, 0);
    for mv in &quiv_report.profit_report.moves {
        let low = mv.action_label.to_ascii_lowercase();
        assert!(
            !low.contains("armourer's scrap") && !low.contains("quality to"),
            "Quiver profit moves must NEVER suggest Armourer's Scrap / Quality: {}",
            mv.action_label
        );
        assert!(
            !low.contains("rib"),
            "Quiver Abyssal Bone moves must use Jawbone, not Rib: {}",
            mv.action_label
        );
        assert!(mv.net_profit_ex.is_finite());
        assert!((0.0..=1.0).contains(&mv.profit_prob));
    }

    // 2. Sceptre: quality scaling uses Arcanist's Etcher (never Armourer's Scrap / Whetstone)
    let sceptre_raw = "\
Item Class: Sceptres
Rarity: Rare
Blight Sceptre
Rattling Sceptre
--------
Spirit: 165
--------
Item Level: 82
--------
Grants Skill: Level 10 Skeletal Warrior
--------
52% increased Spirit
+3 to Level of all Minion Skills
+125 to maximum Mana
";
    let mut service = CraftService::new();
    service.set_weights(weights.clone());
    let empty_pool_rep = service.analyze_item(sceptre_raw);
    assert!(empty_pool_rep.craftable);
    assert_eq!(empty_pool_rep.item.max_quality, 20);
    let scep_report = analyze_item_with_pool_arc_and_live_price(
        Some(&pool),
        Some(&weights),
        &rules_cfg,
        sceptre_raw,
        Some(&wallet),
        Some(&econ),
        &[],
        &[],
        Some((40.0, 30.0, 55.0)),
    );
    assert_eq!(scep_report.item.max_quality, 20);
    for mv in &scep_report.profit_report.moves {
        let low = mv.action_label.to_ascii_lowercase();
        assert!(!low.contains("armourer's scrap"));
        assert!(!low.contains("blacksmith's whetstone"));
        assert!(mv.expected_post_price_ex.is_finite());
        assert!(mv.net_profit_ex.is_finite());
        assert!((0.0..=1.0).contains(&mv.profit_prob));
    }

    // 3. Full 3P/3S Rare Ring: bones / whittling / annul / essence EVs are all finite
    let full_ring_raw = "\
Item Class: Rings
Rarity: Rare
Storm Coil
Ruby Ring
--------
Item Level: 82
--------
+28% to Fire Resistance (implicit)
--------
{ Prefix Modifier \"Vigorous\" (Tier: 1) }
+142(130-149) to maximum Life
{ Prefix Modifier \"Beryl\" (Tier: 2) }
+36(30-49) to maximum Mana
{ Prefix Modifier \"Heated\" (Tier: 2) }
Adds 5(4-7) to 12(10-14) Fire Damage to Attacks
{ Suffix Modifier \"of Tzteosh\" (Tier: 1) }
+44(41-45)% to Fire Resistance
{ Suffix Modifier \"of Haast\" (Tier: 1) }
+43(41-45)% to Cold Resistance
{ Suffix Modifier \"of the Brute\" (Tier: 2) }
+12(10-15) to Strength
";
    let full_item = CraftItemState::parse(full_ring_raw, Some(&pool));
    assert_eq!(full_item.open_prefixes, 0);
    assert_eq!(full_item.open_suffixes, 0);

    let adv = recommend_next_moves(
        &pool,
        &full_item,
        &weights,
        &wallet,
        Some(&econ),
        &[],
        &["maximum Life".to_string(), "Fire Resistance".to_string()],
        &rules_cfg,
    );
    assert!(
        !adv.next_moves.is_empty(),
        "Full rare should still have legal moves (Whittle/Annul/Bone/Essence)"
    );
    for mv in &adv.next_moves {
        assert!(mv.ev_score.is_finite());
        assert!(mv.cost_ex.is_finite() && mv.cost_ex >= 0.0);
        assert!(0.0 <= mv.hit_prob_low && mv.hit_prob_low <= mv.hit_prob_mid + 1e-9);
        assert!(mv.hit_prob_mid <= mv.hit_prob_high + 1e-9 && mv.hit_prob_high <= 1.0 + 1e-9);
    }

    let tags = full_item.effective_tag_refs();
    let elig_all = pool.eligible_mods_for_item(
        &tags,
        82,
        &[ModPoolKind::Item, ModPoolKind::Veiled],
        None,
        true,
    );
    let mut prof_rep = recommend_profit_moves_with_live_price(
        full_ring_raw,
        &pool,
        &full_item,
        &weights,
        &wallet,
        Some(&econ),
        &rules_cfg,
        &elig_all,
        Some((30.0, 20.0, 45.0)),
    );
    assert_ne!(prof_rep.verdict, ProfitCraftVerdict::Unavailable);
    assert!(
        !prof_rep.moves.is_empty(),
        "Full rare profit report must surface legal moves"
    );
    for mv in &prof_rep.moves {
        assert!(mv.expected_post_price_ex.is_finite());
        assert!(mv.expected_value_gain_ex.is_finite());
        assert!(mv.cost_ex.is_finite() && mv.cost_ex >= 0.0);
        assert!(mv.net_profit_ex.is_finite());
        assert!(mv.upside_price_ex.is_finite());
        assert!(
            mv.profit_prob.is_finite() && (0.0..=1.0).contains(&mv.profit_prob),
            "Move {} has out-of-range profit_prob {}",
            mv.action_label,
            mv.profit_prob
        );
    }

    // 4. Prefix vs Suffix unveil split probability invariant
    let veiled_prefix = pool.eligible_mods_for_item(
        &tags,
        82,
        &[ModPoolKind::Veiled],
        Some(AffixSlot::Prefix),
        true,
    );
    let veiled_suffix = pool.eligible_mods_for_item(
        &tags,
        82,
        &[ModPoolKind::Veiled],
        Some(AffixSlot::Suffix),
        true,
    );
    assert_eq!(veiled_prefix.len(), 2);
    assert_eq!(veiled_suffix.len(), 2);
    let p_target_flags: Vec<bool> = veiled_prefix
        .iter()
        .map(|e| e.mod_entry.group == "AbyssLife")
        .collect();
    let s_target_flags: Vec<bool> = veiled_suffix
        .iter()
        .map(|e| e.mod_entry.group == "AbyssLife")
        .collect();
    let p_unveil =
        eval_bone_unveil_prob_with_range(&veiled_prefix, &p_target_flags, false, &weights, "ring");
    let s_unveil =
        eval_bone_unveil_prob_with_range(&veiled_suffix, &s_target_flags, false, &weights, "ring");
    assert!(p_unveil.mid > 0.0 && p_unveil.mid <= 1.0);
    assert!(
        s_unveil.mid.abs() < 1e-9,
        "Prefix-only target must have 0% hit odds on Suffix unveil"
    );
    let p_echoes =
        eval_bone_unveil_prob_with_range(&veiled_prefix, &p_target_flags, true, &weights, "ring");
    assert!(
        p_echoes.mid >= p_unveil.mid,
        "Abyssal Echoes reroll must not reduce unveil hit probability"
    );

    // 5. reanchor_profit_report_to_live_price keeps probabilities in [0.0, 1.0] and rejects bad inputs
    // Push a deterministic move too so both ML and Deterministic branches are exercised
    prof_rep.moves.push(ProfitMoveRecommendation {
        action_label: "Synthetic Deterministic Step".into(),
        expected_post_price_ex: 50.0,
        expected_value_gain_ex: 20.0,
        cost_ex: 5.0,
        cost_label: "5 Ex".into(),
        net_profit_ex: 15.0,
        profit_prob: 1.0,
        upside_price_ex: 50.0,
        verdict: ProfitCraftVerdict::Profitable,
        owned_all: true,
        missing_mats: Vec::new(),
        summary: String::new(),
        risk_note: String::new(),
        provenance: WeightProvenance::Deterministic,
        verification: ProfitVerificationState::MlEstimate,
        ood_reason: None,
        ml_post_price_ex: 50.0,
        post_family_sigma: 0.0,
        post_iqr_ln: 0.0,
        verified_comp_count: None,
        verified_total_matches: None,
        verified_trade_url: None,
        verify_probe: None,
    });

    assert!(
        !reanchor_profit_report_to_live_price(&mut prof_rep, f64::NAN, 10.0, 20.0, 120.0),
        "NaN live price must be rejected"
    );
    assert!(
        !reanchor_profit_report_to_live_price(&mut prof_rep, 0.0, 0.0, 0.0, 120.0),
        "Zero live price must be rejected"
    );

    // Upward re-anchor (5x)
    assert!(reanchor_profit_report_to_live_price(
        &mut prof_rep,
        150.0,
        120.0,
        190.0,
        120.0
    ));
    assert!(prof_rep.current_price_live);
    assert!((prof_rep.current_price_ex - 150.0).abs() < 1e-6);
    for mv in &prof_rep.moves {
        assert!(mv.profit_prob.is_finite() && (0.0..=1.0).contains(&mv.profit_prob));
        assert!(mv.expected_post_price_ex.is_finite());
        assert!(mv.net_profit_ex.is_finite());
    }
    // Identical live price is a no-op returning false
    assert!(!reanchor_profit_report_to_live_price(
        &mut prof_rep,
        150.0,
        120.0,
        190.0,
        120.0
    ));

    // Downward re-anchor (0.1x)
    assert!(reanchor_profit_report_to_live_price(
        &mut prof_rep,
        15.0,
        10.0,
        20.0,
        120.0
    ));
    for mv in &prof_rep.moves {
        assert!(mv.profit_prob.is_finite() && (0.0..=1.0).contains(&mv.profit_prob));
        assert!(mv.net_profit_ex.is_finite());
    }
}

// =============================================================================
// 2. PoB Domain Characterization Tests (`src/pob/`)
// =============================================================================

#[test]
fn pob_item_parse_bom_runes_chaos_damage_alt_ctrl_c_and_pob_xml() {
    // 1. UTF-8 BOM stripping & header parsing
    let raw_weapon = "\u{feff}Item Class: Two Hand Swords
Rarity: Rare
Doom Cleaver
Broad Greatsword
--------
Quality: +10% (augmented)
Physical Damage: 120-210 (augmented)
Chaos Damage: 24-48
Critical Hit Chance: 5.00%
Attacks per Second: 1.35
--------
Requirements:
Level: 68
Str: 112
Dex: 72
--------
Sockets: S S
--------
Item Level: 82
--------
+20% increased Physical Damage (rune)
--------
{ Prefix Modifier \"Tyrannical\" (Tier: 1) }
162(155-169)% increased Physical Damage
{ Prefix Modifier \"Flaring\" (Tier: 1) }
Adds 22(20-25) to 46(42-49) Physical Damage
{ Suffix Modifier \"of Celebration\" (Tier: 1) }
24(23-25)% increased Attack Speed
";
    assert!(is_poe_item(raw_weapon));
    let hdr = parse_item_header(raw_weapon);
    assert_eq!(hdr.item_class, "Two Hand Swords");
    assert_eq!(hdr.rarity, ItemRarity::Rare);
    assert_eq!(hdr.name, "Doom Cleaver");
    assert_eq!(hdr.base, "Broad Greatsword");

    // Non-gear clipboard payloads rejected cleanly
    assert!(!is_poe_item(
        "Item Class: Stackable Currency\nRarity: Currency\nExalted Orb\n"
    ));
    assert!(!is_poe_item(
        "Item Class: Skill Gems\nRarity: Gem\nEviscerate\n"
    ));
    assert!(!is_poe_item("not a poe item at all"));

    // 2. Rune lines, Chaos Damage property line, and Alt+Ctrl+C tier annotations
    let st = CraftItemState::parse(raw_weapon, None);
    assert!(st.is_advanced_copy);
    assert_eq!(st.sockets, 2);
    assert_eq!(st.filled_rune_sockets, 1);
    assert_eq!(st.empty_sockets, 1);
    assert_eq!(st.runes.len(), 1);
    assert_eq!(st.explicit_mods.len(), 3);
    assert!(
        st.explicit_mods
            .iter()
            .all(|m| !m.line.starts_with("Chaos Damage:") && !m.line.contains("(rune)")),
        "Chaos Damage property and rune lines must not leak into explicit_mods: {:?}",
        st.explicit_mods
    );
    assert_eq!(
        st.explicit_mods[0].affix_name.as_deref(),
        Some("Tyrannical")
    );
    assert_eq!(st.explicit_mods[0].tier_rank, Some(1));

    // Affix ranking recognizes RUNE and explicit PRE/SUF annotations + Alt+Ctrl+C tier/roll_pct
    let meta = ItemMeta {
        item_name: hdr.name.clone(),
        base_name: hdr.base.clone(),
        item_type: "Two Hand Sword".into(),
        rarity: ItemRarity::Rare,
        props: ItemProps {
            raw_mods: vec![
                RawMod {
                    line: "+20% increased Physical Damage".into(),
                    kind: ModKind::Rune,
                },
                RawMod {
                    line: "162% increased Physical Damage".into(),
                    kind: ModKind::Explicit,
                },
                RawMod {
                    line: "Adds 22 to 46 Physical Damage".into(),
                    kind: ModKind::Explicit,
                },
                RawMod {
                    line: "24% increased Attack Speed".into(),
                    kind: ModKind::Explicit,
                },
            ],
            ..Default::default()
        },
        ..Default::default()
    };
    let ranked = rank_item_affixes("Weapon 1", &meta, &HashMap::new(), &[], None, raw_weapon);
    assert!(ranked.iter().any(|r| r.affix_type == AffixType::Rune));
    assert!(
        ranked
            .iter()
            .any(|r| r.affix_type == AffixType::Prefix && r.mod_tier == Some(1))
    );
    assert!(
        ranked
            .iter()
            .any(|r| r.affix_type == AffixType::Suffix && r.mod_tier == Some(1))
    );

    // 3. Potential normalization merges added Iron Rune into existing rune line & scales by level:
    //    existing 20% + 1× Lesser Iron Rune (14% at Lv 12) = 34%; existing 20% + Perfect (20% at Lv 68) = 40%.
    let (norm_low, lbl_low) =
        normalize_item_potential_for_level(raw_weapon, Some(12)).expect("Lv 12 normalizes");
    assert!(
        norm_low.contains("34% increased Physical Damage (rune)"),
        "Lv <15 must add Lesser Iron Rune (+14%) onto existing 20% rune -> 34%: {norm_low}"
    );
    assert!(lbl_low.contains("Q20"));

    let (norm_high, _) =
        normalize_item_potential_for_level(raw_weapon, Some(68)).expect("Lv 68 normalizes");
    assert!(
        norm_high.contains("40% increased Physical Damage (rune)"),
        "Lv >=50 must add Perfect Iron Rune (+20%) onto existing 20% rune -> 40%: {norm_high}"
    );

    let corr_weapon = format!("{raw_weapon}--------\nCorrupted\n");
    assert!(
        normalize_item_potential_for_level(&corr_weapon, Some(68)).is_none(),
        "Corrupted gear cannot be normalized for Q20/Runes"
    );

    // 4. PoB XML item block parsing via parse_pob_xml_guide
    let pob_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="85" className="Duelist" ascendClassName="Master at Arms" />
  <Tree activeSpec="1">
    <Spec title="Endgame" nodes="101,202,303" />
  </Tree>
  <Skills activeSkillSet="1">
    <SkillSet id="1" title="Endgame">
      <Skill enabled="true" mainActiveSkill="1">
        <Gem nameSpec="Eviscerate" enabled="true" />
        <Gem nameSpec="Brutality" enabled="true" />
      </Skill>
    </SkillSet>
  </Skills>
  <Items activeItemSet="1">
    <Item id="1">
Rarity: RARE
Grim Plate
Titan Plate
Item Level: 82
+140 to maximum Life
+42% to Fire Resistance
+40% to Cold Resistance
    </Item>
    <ItemSet id="1" title="Endgame">
      <Slot name="Body Armour" itemId="1" />
    </ItemSet>
  </Items>
</PathOfBuilding2>"#;
    let parsed_guide =
        parse_pob_xml_guide(pob_xml, "local://char_test.xml", "pob2").expect("PoB XML parses");
    assert!(parsed_guide.title.contains("Duelist"));
    assert_eq!(parsed_guide.stages.len(), 1);
    let stage = &parsed_guide.stages[0];
    assert_eq!(stage.passive_order, vec![101, 202, 303]);
    let body_affixes = stage
        .slot_affixes
        .get("Body Armour")
        .expect("Body Armour item block must be parsed from PoB XML");
    assert!(
        !body_affixes.is_empty(),
        "Parsed PoB XML Body Armour block must yield target affixes"
    );
}

#[test]
fn pob_scoring_presets_tiering_boundaries_and_markdown_contracts() {
    // 1. ScoringWeights preset contracts: Balanced / Tank / Dps / Speed
    let w_bal = ScoringWeights::for_preset("balanced");
    let w_tank = ScoringWeights::for_preset("tank");
    let w_dps = ScoringWeights::for_preset("dps");
    let w_spd = ScoringWeights::for_preset("speed");

    assert!(w_dps.dps > w_bal.dps && w_bal.dps > w_tank.dps);
    assert!(w_tank.ehp > w_bal.ehp && w_bal.ehp > w_dps.ehp);
    assert!(w_tank.max_hit > w_bal.max_hit && w_bal.max_hit > w_dps.max_hit);
    assert!(w_tank.resist_cap_penalty > w_bal.resist_cap_penalty);
    assert!(w_spd.move_speed > w_bal.move_speed && w_spd.light_radius > w_bal.light_radius);

    let prof = BuildProfile {
        preset: "tank".into(),
        weights: None,
        ..Default::default()
    };
    assert!((prof.effective_weights().ehp - w_tank.ehp).abs() < 1e-9);

    // 2. Exact score_to_tier boundary ladder (U4..=D3)
    for (score, expected_code) in [
        (30.0, UpgradeTierCode::U4),
        (22.0, UpgradeTierCode::U4),
        (21.99, UpgradeTierCode::U3),
        (12.0, UpgradeTierCode::U3),
        (11.99, UpgradeTierCode::U2),
        (5.5, UpgradeTierCode::U2),
        (5.49, UpgradeTierCode::U1),
        (2.0, UpgradeTierCode::U1),
        (1.99, UpgradeTierCode::Side),
        (0.0, UpgradeTierCode::Side),
        (-1.99, UpgradeTierCode::Side),
        (-2.0, UpgradeTierCode::D1),
        (-5.49, UpgradeTierCode::D1),
        (-5.5, UpgradeTierCode::D2),
        (-11.99, UpgradeTierCode::D2),
        (-12.0, UpgradeTierCode::D3),
        (-50.0, UpgradeTierCode::D3),
    ] {
        let (code, _label) = score_to_tier(score);
        assert_eq!(code, expected_code, "score_to_tier({score}) mismatch");
    }

    // 3. evaluate_upgrade_tier across presets for clear upgrade, downgrade, trade-off, speed, and blockers
    let ch = mk_character(85, "Warrior", Some("Titan"));
    let bench = encounter_bench_for_level(85);
    let meta = ItemMeta {
        item_name: "Test Axe".into(),
        base_name: "Executioner Greataxe".into(),
        item_type: "Two Hand Axe".into(),
        rarity: ItemRarity::Rare,
        req_level: 78,
        req_str: 150,
        ..Default::default()
    };
    let mut leverage = HashMap::new();
    leverage.insert(
        "Weapon 1".to_string(),
        SlotLeverage {
            dps_share: 0.40,
            ehp_share: 0.15,
            max_hit_share: 0.15,
            sustain_share: 0.10,
        },
    );

    // 3a. Clear upgrade -> U3/U4 across every preset
    let mut d_up = mk_base_stat_deltas();
    d_up.new_dps = 140_000.0;
    d_up.dps_delta = 40_000.0;
    d_up.dps_pct = 40.0;
    d_up.new_avg_hit = 70_000.0;
    d_up.new_ehp = 52_000.0;
    d_up.ehp = 12_000.0;
    d_up.ehp_pct = 30.0;
    d_up.new_phys_max = 16_000.0;
    d_up.new_fire_max = 24_000.0;
    d_up.new_cold_max = 24_000.0;
    d_up.new_light_max = 24_000.0;
    d_up.new_ele_max = 24_000.0;
    d_up.new_chaos_max = 14_000.0;
    d_up.new_worst_max_hit = 14_000.0;
    for preset in ["balanced", "tank", "dps", "speed"] {
        let rep = evaluate_upgrade_tier(
            &ch,
            &meta,
            "Weapon 1",
            &d_up,
            &[],
            &[],
            None,
            preset,
            Some(&bench),
            &leverage,
        );
        assert!(
            matches!(rep.tier_code.as_str(), "U4" | "U3" | "U2"),
            "Clear upgrade must be U2..=U4 under {preset}, got {} (net {:.2})",
            rep.tier_code,
            rep.net_score
        );
        assert!(rep.net_score > 5.5);
    }

    // 3b. Clear downgrade -> D2/D3 across every preset
    let mut d_down = mk_base_stat_deltas();
    d_down.new_dps = 68_000.0;
    d_down.dps_delta = -32_000.0;
    d_down.dps_pct = -32.0;
    d_down.new_avg_hit = 34_000.0;
    d_down.new_ehp = 28_000.0;
    d_down.ehp = -12_000.0;
    d_down.ehp_pct = -30.0;
    d_down.new_phys_max = 8_000.0;
    d_down.new_chaos_max = 7_000.0;
    d_down.new_worst_max_hit = 7_000.0;
    for preset in ["balanced", "tank", "dps", "speed"] {
        let rep = evaluate_upgrade_tier(
            &ch,
            &meta,
            "Weapon 1",
            &d_down,
            &[],
            &[],
            None,
            preset,
            Some(&bench),
            &leverage,
        );
        assert!(
            matches!(rep.tier_code.as_str(), "D3" | "D2"),
            "Clear downgrade must be D2/D3 under {preset}, got {} (net {:.2})",
            rep.tier_code,
            rep.net_score
        );
    }

    // 3c. Offense vs Tank trade-off: Dps preset strictly prefers offense over Tank preset
    let mut d_trade = mk_base_stat_deltas();
    d_trade.new_dps = 135_000.0;
    d_trade.dps_delta = 35_000.0;
    d_trade.dps_pct = 35.0;
    d_trade.new_avg_hit = 67_500.0;
    d_trade.new_ehp = 27_000.0;
    d_trade.ehp = -13_000.0;
    d_trade.ehp_pct = -32.5;
    d_trade.new_phys_max = 7_500.0;
    d_trade.new_chaos_max = 6_500.0;
    d_trade.new_worst_max_hit = 6_500.0;
    let rep_dps = evaluate_upgrade_tier(
        &ch,
        &meta,
        "Weapon 1",
        &d_trade,
        &[],
        &[],
        None,
        "dps",
        Some(&bench),
        &leverage,
    );
    let rep_tank = evaluate_upgrade_tier(
        &ch,
        &meta,
        "Weapon 1",
        &d_trade,
        &[],
        &[],
        None,
        "tank",
        Some(&bench),
        &leverage,
    );
    assert!(
        rep_dps.net_score > rep_tank.net_score,
        "DPS preset ({:.2}) must score offense/defense trade-off higher than Tank preset ({:.2})",
        rep_dps.net_score,
        rep_tank.net_score
    );
    assert!(
        rep_dps.tradeoff_note.is_some() || rep_tank.tradeoff_note.is_some(),
        "Strong axis divergence should emit a tradeoff_note"
    );

    // 3d. Move Speed upgrade: Speed preset outscores Tank preset
    let mut d_spd = mk_base_stat_deltas();
    d_spd.old_ms_pct = 10.0;
    d_spd.new_ms_pct = 40.0;
    d_spd.move_speed_pct = 30.0;
    let rep_speed = evaluate_upgrade_tier(
        &ch,
        &meta,
        "Boots",
        &d_spd,
        &[],
        &[],
        None,
        "speed",
        Some(&bench),
        &leverage,
    );
    let rep_tank_spd = evaluate_upgrade_tier(
        &ch,
        &meta,
        "Boots",
        &d_spd,
        &[],
        &[],
        None,
        "tank",
        Some(&bench),
        &leverage,
    );
    assert!(
        rep_speed.net_score > rep_tank_spd.net_score,
        "Speed preset ({:.2}) must value +30% MS more than Tank ({:.2})",
        rep_speed.net_score,
        rep_tank_spd.net_score
    );

    // 3e. Incompatible weapon (new_dps == 0.0) -> BLOCKED / ✕ UNUSABLE
    let mut d_incompat = mk_base_stat_deltas();
    d_incompat.new_dps = 0.0;
    d_incompat.dps_pct = -100.0;
    let rep_incompat = evaluate_upgrade_tier(
        &ch,
        &meta,
        "Weapon 1",
        &d_incompat,
        &[],
        &["!Disables Sunder (0 DPS)".to_string()],
        None,
        "balanced",
        Some(&bench),
        &leverage,
    );
    assert_eq!(rep_incompat.tier_code, UpgradeTierCode::Blocked);
    assert_eq!(rep_incompat.label, "✕ UNUSABLE");

    // 3f. Level requirement blocker -> BLOCKED with Req Lv note
    let mut hi_req_meta = meta.clone();
    hi_req_meta.req_level = 92;
    let rep_lvl_blk = evaluate_upgrade_tier(
        &ch,
        &hi_req_meta,
        "Weapon 1",
        &d_up,
        &[],
        &[],
        None,
        "balanced",
        Some(&bench),
        &leverage,
    );
    assert_eq!(rep_lvl_blk.tier_code, UpgradeTierCode::Blocked);
    assert!(rep_lvl_blk.label.contains("Req Lv 92"));

    // 4. compute_potential_tier_label promotes when Q20+Runes lifts tier, refuses on incompatible base
    let mut base_side = rep_speed.clone();
    base_side.tier_code = UpgradeTierCode::Side;
    base_side.net_score = 1.0;
    let mut pot_u3 = rep_speed.clone();
    pot_u3.tier_code = UpgradeTierCode::U3;
    pot_u3.net_score = 14.0;
    let promoted = compute_potential_tier_label(&base_side, &pot_u3, "Q20 + 2× Iron Rune")
        .expect("SIDE -> U3 must emit promotion label");
    assert!(promoted.contains("MAJOR") && promoted.contains("Q20+Runes"));
    assert!(
        compute_potential_tier_label(&rep_incompat, &pot_u3, "Q20 + 2× Iron Rune").is_none(),
        "Incompatible ✕ UNUSABLE base must never be promoted by Q20+Runes"
    );

    // 5. render_markdown produces structured output for slot evaluations
    let cmp = ComparisonResult {
        ok: true,
        elapsed_ms: 1.5,
        build_name: "Titan Sunder".into(),
        preset_name: "balanced".into(),
        character: ch,
        item_header: parse_item_header(
            "Item Class: Two Hand Axes\nRarity: Rare\nTest Axe\nExecutioner Greataxe\n",
        ),
        item_meta: meta,
        best_slot_index: 0,
        slots: vec![SlotEvaluation {
            slot: "Weapon 1".into(),
            equipped_name: "Old Axe".into(),
            score: 25.0,
            verdict: SlotVerdict::Upgrade,
            badge: "▲ UPGRADE".into(),
            decision: SlotDecision::Good,
            deltas: d_up,
            potential: Some(PotentialSummary {
                label: "Q20+Runes".into(),
                dps_pct: 45.0,
                ehp_pct: 30.0,
                ..Default::default()
            }),
            tier_report: Some(pot_u3),
            ..Default::default()
        }],
        ..Default::default()
    };
    let md = render_markdown(&cmp);
    assert!(md.contains("Test Axe") && md.contains("Mapping") && md.contains("Bossing"));
}

#[test]
fn pob_waystone_safe_caution_brick_and_defense_profile_adaptation() {
    // 1. Safe Waystone
    let safe_raw = "\
Item Class: Waystones
Rarity: Rare
Calm Path
Waystone (Tier 15)
--------
Waystone Tier: 15
Area Level: 79
Item Rarity: +45% (augmented)
Monster Pack Size: +22% (augmented)
Waystone Drop Chance: +110% (augmented)
--------
Item Level: 79
--------
25% more Monster Life
Area contains 4 additional packs of Monsters
";
    let safe_hdr = parse_item_header(safe_raw);
    let balanced_stats = HashMap::from([
        ("Life".to_string(), 3000.0),
        ("FireResist".to_string(), 75.0),
        ("ColdResist".to_string(), 75.0),
        ("LightningResist".to_string(), 75.0),
        ("ChaosResist".to_string(), 40.0),
        ("FireResistOverCap".to_string(), 25.0),
        ("ColdResistOverCap".to_string(), 25.0),
        ("LightningResistOverCap".to_string(), 25.0),
    ]);
    let safe_rep = evaluate_waystone(safe_raw, &safe_hdr, &balanced_stats, &[]);
    assert_eq!(safe_rep.tier, 15);
    assert_eq!(safe_rep.area_level, 79);
    assert_eq!(safe_rep.item_rarity_pct, 45);
    assert_eq!(safe_rep.pack_size_pct, 22);
    assert_eq!(safe_rep.waystone_drop_pct, 110);
    assert_eq!(safe_rep.verdict, WaystoneVerdict::SafeToRun);
    assert_eq!(safe_rep.decision, SlotDecision::Good);
    assert!(
        safe_rep
            .mods
            .iter()
            .all(|m| m.severity == WaystoneSeverity::Safe)
    );

    // 2. Caution Waystone (extra elemental damage + burning ground)
    let caution_raw = "\
Item Class: Waystones
Rarity: Rare
Scorched Crossing
Waystone (Tier 15)
--------
Waystone Tier: 15
--------
Monsters gain 28% of Damage as Extra Fire Damage
Area has patches of Burning Ground
";
    let caution_hdr = parse_item_header(caution_raw);
    let caution_rep = evaluate_waystone(caution_raw, &caution_hdr, &balanced_stats, &[]);
    assert_eq!(caution_rep.verdict, WaystoneVerdict::Caution);
    assert_eq!(caution_rep.decision, SlotDecision::Analyze);
    assert!(
        caution_rep
            .mods
            .iter()
            .all(|m| m.severity == WaystoneSeverity::Warn)
    );

    // 3. Universal Brick Waystone + severity ordering (brick sorted first)
    let brick_raw = "\
Item Class: Waystones
Rarity: Rare
Doomed Sanctum
Waystone (Tier 15)
--------
Waystone Tier: 15
--------
20% more Monster Life
Area has patches of Burning Ground
Monsters penetrate 25% Elemental Resistances
";
    let brick_hdr = parse_item_header(brick_raw);
    let brick_rep = evaluate_waystone(brick_raw, &brick_hdr, &balanced_stats, &[]);
    assert_eq!(brick_rep.verdict, WaystoneVerdict::BrickReroll);
    assert_eq!(brick_rep.decision, SlotDecision::Unusable);
    assert_eq!(
        brick_rep.mods[0].severity,
        WaystoneSeverity::Brick,
        "Brick mods must sort first"
    );

    // 4. Custom user danger_mods rule forces a safe mod into brick
    let custom_brick = evaluate_waystone(
        safe_raw,
        &safe_hdr,
        &balanced_stats,
        &["more monster life".to_string()],
    );
    assert_eq!(custom_brick.verdict, WaystoneVerdict::BrickReroll);
    assert_eq!(custom_brick.decision, SlotDecision::Unusable);

    // 5. Defense-profile adaptation: Armour vs ES vs Evasion + CI
    let armour_profile = HashMap::from([
        ("Life".to_string(), 3200.0),
        ("Armour".to_string(), 14_000.0),
        ("PhysicalDamageReduction".to_string(), 45.0),
        ("Evasion".to_string(), 0.0),
        ("EnergyShield".to_string(), 0.0),
        ("ChaosResist".to_string(), -20.0),
    ]);
    let evasion_profile = HashMap::from([
        ("Life".to_string(), 2400.0),
        ("Armour".to_string(), 0.0),
        ("Evasion".to_string(), 16_000.0),
        ("EnergyShield".to_string(), 0.0),
        ("ChaosResist".to_string(), 35.0),
    ]);
    let es_ci_profile = HashMap::from([
        ("Life".to_string(), 1.0),
        ("Armour".to_string(), 0.0),
        ("Evasion".to_string(), 0.0),
        ("EnergyShield".to_string(), 7500.0),
        ("ChaosInoculation".to_string(), 1.0),
        ("ChaosResist".to_string(), 100.0),
    ]);

    let less_armour_raw = "Item Class: Waystones\nRarity: Magic\nWaystone (Tier 15)\n--------\nPlayers have 30% less Armour\n";
    let less_ev_raw = "Item Class: Waystones\nRarity: Magic\nWaystone (Tier 15)\n--------\nPlayers have 40% less Evasion\n";
    let less_es_raw = "Item Class: Waystones\nRarity: Magic\nWaystone (Tier 15)\n--------\nPlayers have 40% less Energy Shield\n";
    let desec_ground_raw = "Item Class: Waystones\nRarity: Magic\nWaystone (Tier 15)\n--------\nArea has patches of Desecrated Ground\n";

    // Less Armour: brick on Armour build, safe on pure ES build
    assert_eq!(
        evaluate_waystone(
            less_armour_raw,
            &parse_item_header(less_armour_raw),
            &armour_profile,
            &[]
        )
        .verdict,
        WaystoneVerdict::BrickReroll
    );
    assert_eq!(
        evaluate_waystone(
            less_armour_raw,
            &parse_item_header(less_armour_raw),
            &es_ci_profile,
            &[]
        )
        .verdict,
        WaystoneVerdict::SafeToRun
    );

    // Less Evasion: brick on Evasion build, safe on pure Armour build
    assert_eq!(
        evaluate_waystone(
            less_ev_raw,
            &parse_item_header(less_ev_raw),
            &evasion_profile,
            &[]
        )
        .verdict,
        WaystoneVerdict::BrickReroll
    );
    assert_eq!(
        evaluate_waystone(
            less_ev_raw,
            &parse_item_header(less_ev_raw),
            &armour_profile,
            &[]
        )
        .verdict,
        WaystoneVerdict::SafeToRun
    );

    // Less Energy Shield: brick on ES build, safe on pure Armour/Life build
    assert_eq!(
        evaluate_waystone(
            less_es_raw,
            &parse_item_header(less_es_raw),
            &es_ci_profile,
            &[]
        )
        .verdict,
        WaystoneVerdict::BrickReroll
    );
    assert_eq!(
        evaluate_waystone(
            less_es_raw,
            &parse_item_header(less_es_raw),
            &armour_profile,
            &[]
        )
        .verdict,
        WaystoneVerdict::SafeToRun
    );

    // Desecrated Ground: brick on negative Chaos Res Life build, safe on CI build
    assert_eq!(
        evaluate_waystone(
            desec_ground_raw,
            &parse_item_header(desec_ground_raw),
            &armour_profile,
            &[]
        )
        .verdict,
        WaystoneVerdict::BrickReroll
    );
    assert_eq!(
        evaluate_waystone(
            desec_ground_raw,
            &parse_item_header(desec_ground_raw),
            &es_ci_profile,
            &[]
        )
        .verdict,
        WaystoneVerdict::SafeToRun
    );

    // 6. Unidentified Waystone
    let unid_ws =
        "Item Class: Waystones\nRarity: Rare\nWaystone (Tier 15)\n--------\nUnidentified\n";
    let unid_rep = evaluate_waystone(unid_ws, &parse_item_header(unid_ws), &balanced_stats, &[]);
    assert_eq!(unid_rep.verdict, WaystoneVerdict::Unidentified);
    assert_eq!(unid_rep.decision, SlotDecision::Analyze);
}

#[test]
fn pob_build_doctor_findings_severities_categories_and_roi_ordering() {
    let pool = build_synthetic_craft_pool();
    let econ = build_synthetic_economy();
    let ch = mk_character(88, "Warrior", Some("Titan"));
    let allocated_notables: HashSet<String> = HashSet::new();

    let sensitivities = vec![
        StatSensitivity {
            key: "life".into(),
            label: "+100 Max Life".into(),
            unit: "+100 max Life".into(),
            dps_pct: 0.0,
            ehp_pct: 6.5,
            max_hit_pct: 5.5,
        },
        StatSensitivity {
            key: "phys_dmg".into(),
            label: "+40% Phys Damage".into(),
            unit: "+40% Phys Damage".into(),
            dps_pct: 12.0,
            ehp_pct: 0.0,
            max_hit_pct: 0.0,
        },
        StatSensitivity {
            key: "ele_res".into(),
            label: "+25% Ele Res".into(),
            unit: "+25% Ele Res".into(),
            dps_pct: 0.0,
            ehp_pct: 22.0,
            max_hit_pct: 18.0,
        },
    ];

    let mut slot_leverage = HashMap::new();
    slot_leverage.insert(
        "Weapon 1".to_string(),
        SlotLeverage {
            dps_share: 0.45,
            ehp_share: 0.05,
            max_hit_share: 0.05,
            sustain_share: 0.05,
        },
    );
    slot_leverage.insert(
        "Ring 1".to_string(),
        SlotLeverage {
            dps_share: 0.14,
            ehp_share: 0.16,
            max_hit_share: 0.12,
            sustain_share: 0.08,
        },
    );
    slot_leverage.insert(
        "Body Armour".to_string(),
        SlotLeverage {
            dps_share: 0.05,
            ehp_share: 0.35,
            max_hit_share: 0.32,
            sustain_share: 0.10,
        },
    );

    let equipped_items = HashMap::from([
        (
            "Weapon 1".to_string(),
            ("Rusty Mace".to_string(), "Two Hand Mace".to_string()),
        ),
        (
            "Ring 1".to_string(),
            ("Weak Band".to_string(), "Ruby Ring".to_string()),
        ),
        (
            "Body Armour".to_string(),
            ("Old Plate".to_string(), "Body Armour".to_string()),
        ),
    ]);

    let arch_input = BuildDetectionInput {
        class_name: "Warrior".into(),
        ascendancy: "Titan".into(),
        level: 88,
        ..Default::default()
    };

    // 1. Fragile / broken endgame build -> critical & warn findings + ranked UpgradeRoiItems
    let fragile_stats = HashMap::from([
        ("Life".to_string(), 1800.0),
        ("EnergyShield".to_string(), 0.0),
        ("FireResist".to_string(), 42.0),
        ("ColdResist".to_string(), 48.0),
        ("LightningResist".to_string(), 75.0),
        ("ChaosResist".to_string(), -25.0),
        ("PhysicalMaximumHitTaken".to_string(), 1900.0),
        ("FireMaximumHitTaken".to_string(), 4200.0),
        ("ColdMaximumHitTaken".to_string(), 4500.0),
        ("LightningMaximumHitTaken".to_string(), 8000.0),
        ("ChaosMaximumHitTaken".to_string(), 1440.0),
        ("StunThreshold".to_string(), 900.0),
        ("AilmentThreshold".to_string(), 900.0),
        ("Spirit".to_string(), 100.0),
        ("SpiritUnreserved".to_string(), -15.0),
        ("HitChance".to_string(), 74.0),
        ("CombinedDPS".to_string(), 85_000.0),
    ]);

    let fragile_rep = build_doctor_report(&BuildDoctorInput {
        build_name: "Fragile Titan",
        character: &ch,
        base_stats: &fragile_stats,
        sensitivities: &sensitivities,
        slot_leverage: &slot_leverage,
        equipped_items: &equipped_items,
        equipped_item_subtypes: None,
        allocated_node_count: 80,
        passive_points_used: Some(80),
        allocated_notable_names: &allocated_notables,
        equipped_amulet_anoint: None,
        archetype_input: &arch_input,
        main_gem_name: Some("Sunder"),
        main_gem_level: Some(18),
        main_gem_quality: Some(0),
        economy: Some(&econ),
        craft_pool: Some(&pool),
        league: "Conquerors of Wraeclast",
    });

    assert!(!fragile_rep.findings.is_empty());
    for f in &fragile_rep.findings {
        assert!(
            matches!(f.severity.as_str(), "critical" | "warn" | "good"),
            "Unexpected finding severity: {}",
            f.severity
        );
        assert!(
            matches!(
                f.category.as_str(),
                "defense" | "resists" | "stun_freeze" | "spirit" | "campaign" | "sockets"
            ),
            "Unexpected finding category: {}",
            f.category
        );
    }
    assert!(
        fragile_rep.findings.iter().any(
            |f| f.severity == DoctorSeverity::Critical && f.category == DoctorCategory::Resists
        ),
        "Uncapped resists must trigger a critical resists finding"
    );
    assert!(
        fragile_rep
            .findings
            .iter()
            .any(|f| f.severity == DoctorSeverity::Critical && f.category == DoctorCategory::Spirit),
        "Negative unreserved Spirit must trigger a critical spirit finding"
    );
    assert!(
        fragile_rep.findings.iter().any(
            |f| f.severity == DoctorSeverity::Critical && f.category == DoctorCategory::Defense
        ),
        "Low Phys Max Hit must trigger a critical defense finding"
    );

    // UpgradeRoiItem ordering contract: sequential 1..=N rank, descending roi_score (tie-break asc cost)
    assert!(
        !fragile_rep.upgrade_roi.is_empty(),
        "ROI advisor must produce upgrade levers"
    );
    for (idx, item) in fragile_rep.upgrade_roi.iter().enumerate() {
        assert_eq!(
            item.rank,
            idx + 1,
            "UpgradeRoiItem ranks must be 1-indexed sequential"
        );
        assert!(item.roi_score.is_finite());
        assert!(item.est_cost_ex.is_finite() && item.est_cost_ex >= 0.0);
        if item.category == RoiCategory::Slot {
            let url = item.trade_url.as_deref().unwrap_or("");
            assert!(
                url.starts_with("https://www.pathofexile.com/trade2/search/poe2/"),
                "Slot ROI item must include a Trade2 search URL, got {url}"
            );
        }
    }
    for win in fragile_rep.upgrade_roi.windows(2) {
        let ord = win[1]
            .roi_score
            .total_cmp(&win[0].roi_score)
            .then_with(|| win[0].est_cost_ex.total_cmp(&win[1].est_cost_ex));
        assert!(
            !ord.is_gt(),
            "UpgradeRoiItem must be sorted descending by roi_score (then asc est_cost_ex): {:?} before {:?}",
            win[0],
            win[1]
        );
    }

    // 2. Healthy capped build -> zero critical findings, emits "good" findings
    let healthy_stats = HashMap::from([
        ("Life".to_string(), 4800.0),
        ("EnergyShield".to_string(), 0.0),
        ("FireResist".to_string(), 75.0),
        ("ColdResist".to_string(), 75.0),
        ("LightningResist".to_string(), 75.0),
        ("FireResistOverCap".to_string(), 30.0),
        ("ColdResistOverCap".to_string(), 30.0),
        ("LightningResistOverCap".to_string(), 30.0),
        ("ChaosResist".to_string(), 65.0),
        ("PhysicalMaximumHitTaken".to_string(), 24_000.0),
        ("FireMaximumHitTaken".to_string(), 32_000.0),
        ("ColdMaximumHitTaken".to_string(), 32_000.0),
        ("LightningMaximumHitTaken".to_string(), 32_000.0),
        ("ChaosMaximumHitTaken".to_string(), 14_000.0),
        ("StunThreshold".to_string(), 4800.0),
        ("AilmentThreshold".to_string(), 4800.0),
        ("Spirit".to_string(), 160.0),
        ("SpiritUnreserved".to_string(), 10.0),
        ("HitChance".to_string(), 100.0),
        ("CombinedDPS".to_string(), 250_000.0),
    ]);
    let healthy_rep = build_doctor_report(&BuildDoctorInput {
        build_name: "Capped Titan",
        character: &ch,
        base_stats: &healthy_stats,
        sensitivities: &sensitivities,
        slot_leverage: &slot_leverage,
        equipped_items: &equipped_items,
        equipped_item_subtypes: None,
        allocated_node_count: 112,
        passive_points_used: Some(112),
        allocated_notable_names: &allocated_notables,
        equipped_amulet_anoint: Some("Thick Skin"),
        archetype_input: &arch_input,
        main_gem_name: Some("Sunder"),
        main_gem_level: Some(20),
        main_gem_quality: Some(20),
        economy: Some(&econ),
        craft_pool: Some(&pool),
        league: "Conquerors of Wraeclast",
    });
    assert!(
        healthy_rep
            .findings
            .iter()
            .all(|f| f.severity != DoctorSeverity::Critical),
        "Healthy capped build must have zero critical findings, got {:?}",
        healthy_rep.findings
    );
    assert!(
        healthy_rep
            .findings
            .iter()
            .any(|f| f.severity == DoctorSeverity::Good)
    );
}

#[test]
fn pob_archetypes_embedded_atlas_matching_and_meta_demand() {
    let atlas = BuildArchetypeAtlas::embedded();
    assert!(
        !atlas.archetypes.is_empty(),
        "Embedded atlas must contain ladder archetypes"
    );
    assert!(
        atlas.total_ladder_chars > 0,
        "Embedded atlas must record ladder population"
    );
    for a in &atlas.archetypes {
        assert!(!a.id.is_empty() && !a.name.is_empty() && !a.ascendancy.is_empty());
        assert!(
            a.meta_share_pct.is_finite() && (0.0..=100.0).contains(&a.meta_share_pct),
            "Archetype {} meta_share_pct out of [0,100]: {}",
            a.id,
            a.meta_share_pct
        );
    }

    // 1. Static atlas archetype matching for Eviscerate Master at Arms
    let eviscerate_input = BuildDetectionInput {
        class_name: "Duelist".into(),
        ascendancy: "Master at Arms".into(),
        level: 92,
        skill_groups: vec![
            EquippedSkillGroup {
                active_skill: "Eviscerate".into(),
                supports: vec![
                    "Brutality".into(),
                    "Close Combat".into(),
                    "Rapid Attacks".into(),
                ],
                enabled: true,
                weapon_set: Some(1),
                is_main: true,
                socket_group_index: 1,
            },
            EquippedSkillGroup {
                active_skill: "Engage".into(),
                supports: Vec::new(),
                enabled: true,
                weapon_set: Some(2),
                is_main: false,
                socket_group_index: 2,
            },
            EquippedSkillGroup {
                active_skill: "Herald of Blood".into(),
                supports: Vec::new(),
                enabled: true,
                weapon_set: None,
                is_main: false,
                socket_group_index: 3,
            },
        ],
        allocated_keystones: vec!["Giant's Blood".into()],
        weapon_set1_types: vec!["Two Hand Sword".into()],
        weapon_set2_types: vec!["One Hand Sword".into()],
        ..Default::default()
    };
    let match_rep = atlas.detect_build_archetype(&eviscerate_input);
    let prim = match_rep
        .primary
        .as_ref()
        .expect("Eviscerate Master at Arms must match a primary archetype");
    assert_eq!(prim.id, "eviscerate_master_at_arms");
    assert!(prim.confidence > 50.0 && prim.confidence <= 100.0);
    assert!(prim.matched_skills.iter().any(|s| s == "Eviscerate"));

    // 2. Live PoB build analysis on homebrew skill synthesizes live_build + discovers combos from skill tags
    let live_input = BuildDetectionInput {
        class_name: "Warrior".into(),
        ascendancy: "Warbringer".into(),
        level: 85,
        live_skills: vec![
            LiveSkill {
                name: "Rolling Slam".into(),
                socket_group_index: 1,
                weapon_set: 1,
                is_main: true,
                include_in_full_dps: true,
                skill_types: vec![
                    "Slam".into(),
                    "Attack".into(),
                    "Area".into(),
                    "Melee".into(),
                    "Physical".into(),
                ],
                dps: 110_000.0,
                average_damage: 75_000.0,
                damage_shares: DamageShares {
                    phys: 1.0,
                    ..Default::default()
                },
                ..Default::default()
            },
            LiveSkill {
                name: "Seismic Cry".into(),
                socket_group_index: 2,
                weapon_set: 1,
                skill_types: vec!["Warcry".into(), "EmpowersOtherSkill".into(), "Area".into()],
                ..Default::default()
            },
        ],
        stat_sensitivities: vec![StatSensitivity {
            key: "phys_dmg".into(),
            label: "+40% Phys Damage".into(),
            unit: "+40% Phys Damage".into(),
            dps_pct: 14.0,
            ehp_pct: 0.0,
            max_hit_pct: 0.0,
        }],
        ..Default::default()
    };
    let live_rep = atlas.analyze_live_build(&live_input);
    assert_eq!(
        live_rep.primary.as_ref().map(|p| p.id.as_str()),
        Some("live_build")
    );
    assert!(
        !live_rep.combos.is_empty(),
        "Live analyzer must discover Warcry empower combo from skill tags"
    );

    // 3. Cross-build item meta demand: strong melee gloves vs blank low item
    let meta_gloves = "\
Item Class: Gloves
Rarity: Rare
Victory Grip
Titan Mitts
--------
Item Level: 82
--------
+2 to Level of all Melee Skills
16% increased Attack Speed
Adds 12 to 24 Physical Damage to Attacks
+95 to maximum Life
+42% to Fire Resistance
";
    let demand = atlas.match_clipboard_item(meta_gloves);
    assert!(
        !demand.matches.is_empty(),
        "Meta melee gloves must match ladder archetypes"
    );
    for m in &demand.matches {
        assert!(m.fit_score.is_finite() && (0.0..=1.0).contains(&m.fit_score));
        assert!(m.meta_share_pct.is_finite() && (0.0..=100.0).contains(&m.meta_share_pct));
    }
    assert!((0.0..=1.0).contains(&demand.features.meta_demand_share));
    assert!((0.0..=1.0).contains(&demand.features.top_archetype_fit));
    let v06 = demand.features.v06_feature_array();
    assert!(v06.iter().all(|v| v.is_finite() && *v >= 0.0));

    let blank_gloves = "\
Item Class: Gloves
Rarity: Normal
Rawhide Gloves
--------
Item Level: 12
";
    let blank_demand = atlas.match_clipboard_item(blank_gloves);
    assert!(
        demand.features.meta_demand_share > blank_demand.features.meta_demand_share,
        "High-synergy meta gloves must have higher meta demand than blank low-iLvl gloves"
    );
}

#[test]
fn pob_breakage_attr_resist_spirit_skill_severities_and_ignore_attrs() {
    let econ = build_synthetic_economy();
    let base_stats = HashMap::from([
        ("Str".to_string(), 160.0),
        ("Dex".to_string(), 140.0),
        ("Int".to_string(), 120.0),
        ("ReqStr".to_string(), 150.0),
        ("ReqDex".to_string(), 130.0),
        ("ReqInt".to_string(), 100.0),
        ("FireResist".to_string(), 78.0),
        ("FireResistMax".to_string(), 75.0),
        ("ColdResist".to_string(), 78.0),
        ("ColdResistMax".to_string(), 75.0),
        ("LightningResist".to_string(), 78.0),
        ("LightningResistMax".to_string(), 75.0),
        ("SpiritUnreserved".to_string(), 15.0),
    ]);

    // 1. Clean upgrade -> None (zero breakages)
    let clean_eval = SlotEvaluation {
        slot: "Body Armour".into(),
        deltas: mk_base_stat_deltas(),
        new_stats: base_stats.clone(),
        skills: vec![SkillDelta {
            name: "Sunder".into(),
            is_main: true,
            base_dps: 100_000.0,
            new_dps: 115_000.0,
            ..Default::default()
        }],
        ..Default::default()
    };
    let clean_meta = ItemMeta {
        req_str: 150,
        ..Default::default()
    };
    assert!(
        analyze_slot_breakage_with_meta(&clean_eval, &clean_meta, &base_stats, Some(&econ))
            .is_none(),
        "Clean upgrade must produce no breakage report"
    );

    // 2. Resist-only uncap -> kind == "resist", severity == "soft", has_hard_break == false, has fixes
    let mut res_new_stats = base_stats.clone();
    res_new_stats.insert("FireResist".into(), 58.0);
    let mut res_deltas = mk_base_stat_deltas();
    res_deltas.new_fire_res = 58.0;
    let res_eval = SlotEvaluation {
        slot: "Ring 1".into(),
        deltas: res_deltas,
        new_stats: res_new_stats,
        ..Default::default()
    };
    let res_report = analyze_slot_breakage(&res_eval, &base_stats, Some(&econ))
        .expect("Uncapping Fire Resist must emit a breakage report");
    assert!(
        !res_report.has_hard_break,
        "Resist uncap alone is a soft breakage"
    );
    assert!(
        res_report
            .issues
            .iter()
            .any(|i| i.kind == BreakageKind::Resist && i.severity == BreakageSeverity::Soft)
    );
    assert!(
        !res_report.fixes.is_empty(),
        "Resist breakage should suggest live-priced Rune/Soul Core fixes"
    );

    // 3. Combined hard + soft breakages: attr (hard), resist (soft), spirit (hard), skill (hard)
    let mut combo_new_stats = base_stats.clone();
    combo_new_stats.insert("Str".into(), 145.0);
    combo_new_stats.insert("Dex".into(), 115.0);
    combo_new_stats.insert("FireResist".into(), 60.0);
    combo_new_stats.insert("SpiritUnreserved".into(), -20.0);
    let mut combo_deltas = mk_base_stat_deltas();
    combo_deltas.new_str = 145.0;
    combo_deltas.new_dex = 115.0;
    combo_deltas.new_fire_res = 60.0;
    combo_deltas.new_spirit_unreserved = -20.0;
    combo_deltas.new_dps = 0.0;
    let combo_eval = SlotEvaluation {
        slot: "Weapon 1".into(),
        deltas: combo_deltas,
        new_stats: combo_new_stats.clone(),
        skills: vec![SkillDelta {
            name: "Eviscerate".into(),
            is_main: true,
            base_dps: 120_000.0,
            new_dps: 0.0,
            ..Default::default()
        }],
        ..Default::default()
    };
    let heavy_meta = ItemMeta {
        req_str: 180,
        ..Default::default()
    };
    let combo_rep =
        analyze_slot_breakage_with_meta(&combo_eval, &heavy_meta, &base_stats, Some(&econ))
            .expect("Combined breakage must be reported");
    assert!(combo_rep.has_hard_break);
    for (kind, sev) in [
        (BreakageKind::Attr, BreakageSeverity::Hard),
        (BreakageKind::Resist, BreakageSeverity::Soft),
        (BreakageKind::Spirit, BreakageSeverity::Hard),
        (BreakageKind::Skill, BreakageSeverity::Hard),
    ] {
        assert!(
            combo_rep
                .issues
                .iter()
                .any(|i| i.kind == kind && i.severity == sev),
            "Expected breakage issue ({kind}, {sev}), got {:?}",
            combo_rep.issues
        );
    }

    // 4. IgnoreAttributeRequirements suppresses attr breakage cleanly
    let mut ignore_new = base_stats.clone();
    ignore_new.insert("Str".into(), 80.0);
    ignore_new.insert("IgnoreAttributeRequirements".into(), 1.0);
    let ignore_eval = SlotEvaluation {
        slot: "Weapon 1".into(),
        deltas: mk_base_stat_deltas(),
        new_stats: ignore_new,
        ..Default::default()
    };
    assert!(
        analyze_slot_breakage_with_meta(&ignore_eval, &heavy_meta, &base_stats, Some(&econ))
            .is_none(),
        "IgnoreAttributeRequirements must suppress attr breakage"
    );
}

#[test]
fn pob_trade_gen_category_routing_and_weighted_sum_url() {
    assert_eq!(slot_to_trade2_category("Ring 1"), "accessory.ring");
    assert_eq!(slot_to_trade2_category("Quiver"), "armour.quiver");
    assert_eq!(
        slot_to_trade2_category_with_subtype("Staff", Some("Warstaff")),
        "weapon.warstaff"
    );
    assert_eq!(
        slot_to_trade2_category_with_subtype("Shield", Some("Evasion")),
        "armour.buckler"
    );
    assert_eq!(
        slot_to_trade2_category_with_subtype("Shield", Some("Armour/Evasion")),
        "armour.shield"
    );

    let pool = build_synthetic_craft_pool();
    let sens = vec![
        StatSensitivity {
            key: "life".into(),
            label: "+100 Max Life".into(),
            unit: "+100 max Life".into(),
            dps_pct: 0.0,
            ehp_pct: 8.0,
            max_hit_pct: 7.0,
        },
        StatSensitivity {
            key: "ele_res".into(),
            label: "+25% Ele Res".into(),
            unit: "+25% Ele Res".into(),
            dps_pct: 0.0,
            ehp_pct: 15.0,
            max_hit_pct: 12.0,
        },
    ];
    let stats = HashMap::from([
        ("Life".to_string(), 3000.0),
        ("FireResist".to_string(), 50.0),
        ("ColdResist".to_string(), 75.0),
        ("LightningResist".to_string(), 75.0),
    ]);
    let link = build_weighted_sum_trade_url_with_context(
        "Ring 1",
        "Conquerors of Wraeclast",
        &sens,
        &stats,
        40.0,
        120.0,
        Some(&pool),
        &TradeUrlContext::default(),
    );
    assert!(
        link.trade_url
            .starts_with("https://www.pathofexile.com/trade2/search/poe2/"),
        "Unexpected Trade2 URL prefix: {}",
        link.trade_url
    );
    assert!(link.trade_url.contains("securable"));
    assert!(link.trade_url.contains("weight"));
}
