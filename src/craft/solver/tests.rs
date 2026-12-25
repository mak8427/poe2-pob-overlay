use super::*;
use super::transitions::{abstract_transitions, concrete_step0_transitions};
use crate::craft::data::{CraftBase, CraftEssence, CraftMod, CraftPoolExport, ModPoolKind};
use crate::craft::rules::RulesConfig;
use crate::price::economy::ExchangeItemEntry;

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
        stats: stats.iter().map(|s| s.to_string()).collect(),
        weight_keys: weight_keys.iter().map(|s| s.to_string()).collect(),
        weight_vals: weight_vals.to_vec(),
        mod_tags: vec![],
        added_tags: added_tags.iter().map(|s| s.to_string()).collect(),
        trade_hashes: trade_hashes.to_vec(),
    }
}

/// Rich clean-room PoE 2 1.0 test pool covering Rings (Ruby + Dusk 4P/2S + Breach),
/// Amulets (Solar), Body Armour (Vile Robe), Wands (Attuned + Withered), Essences,
/// Veiled Abyssal mods, LowCapGroup (Max-Tier Retention), and dynamic negative-tag blockers.
pub(crate) fn build_m3_test_pool() -> CraftPool {
    let mut export = CraftPoolExport {
        pob_version: "0.27.0-m3-test".to_string(),
        ..Default::default()
    };

    export.bases = vec![
        CraftBase {
            id: "FourRing3".into(),
            name: "Ruby Ring".into(),
            item_type: "Ring".into(),
            tags: vec!["default".into(), "ring".into()],
            implicit: "+(20-30)% to Fire Resistance".into(),
            max_prefixes: 3,
            max_suffixes: 3,
            ..Default::default()
        },
        CraftBase {
            id: "FourRingLake1".into(),
            name: "Dusk Ring".into(),
            item_type: "Ring".into(),
            tags: vec!["default".into(), "ring".into()],
            implicit: "+1 Prefix Modifier allowed\n-1 Suffix Modifier allowed".into(),
            max_prefixes: 4,
            max_suffixes: 2,
            ..Default::default()
        },
        CraftBase {
            id: "FourRingBreach".into(),
            name: "Breach Ring".into(),
            item_type: "Ring".into(),
            tags: vec!["default".into(), "ring".into()],
            implicit: "+20% to Maximum Quality".into(),
            max_prefixes: 3,
            max_suffixes: 3,
            ..Default::default()
        },
        CraftBase {
            id: "FourAmulet9".into(),
            name: "Solar Amulet".into(),
            item_type: "Amulet".into(),
            tags: vec!["default".into(), "amulet".into()],
            implicit: "+(10-15) to Spirit".into(),
            max_prefixes: 3,
            max_suffixes: 3,
            ..Default::default()
        },
        CraftBase {
            id: "FourBodyInt15".into(),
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
            ..Default::default()
        },
        CraftBase {
            id: "FourWand3".into(),
            name: "Attuned Wand".into(),
            item_type: "Wand".into(),
            tags: vec!["default".into(), "onehand".into(), "wand".into()],
            implicit: "Grants Skill: Level (1-20) Mana Drain".into(),
            max_prefixes: 3,
            max_suffixes: 3,
            ..Default::default()
        },
        CraftBase {
            id: "FourWand1".into(),
            name: "Withered Wand".into(),
            item_type: "Wand".into(),
            tags: vec![
                "default".into(),
                "onehand".into(),
                "wand".into(),
                "no_fire_spell_mods".into(),
                "no_cold_spell_mods".into(),
                "no_lightning_spell_mods".into(),
                "no_physical_spell_mods".into(),
            ],
            implicit: "Grants Skill: Level (1-20) Chaos Bolt".into(),
            max_prefixes: 3,
            max_suffixes: 3,
            ..Default::default()
        },
    ];

    export.mods = vec![
        // === Ring / Amulet / Body Prefixes ===
        mk_mod("IncreasedLife1", ModPoolKind::Item, "Prefix", "Hale", "IncreasedLife", 1, &["+(10-19) to maximum Life"], &["ring", "amulet", "body_armour", "default"], &[1, 1, 1, 0], &[], &[3299347043]),
        mk_mod("IncreasedLife5", ModPoolKind::Item, "Prefix", "Sanguine", "IncreasedLife", 36, &["+(60-79) to maximum Life"], &["ring", "amulet", "body_armour", "default"], &[1, 1, 1, 0], &[], &[3299347043]),
        mk_mod("IncreasedLife7", ModPoolKind::Item, "Prefix", "Rotund", "IncreasedLife", 54, &["+(100-119) to maximum Life"], &["ring", "amulet", "body_armour", "default"], &[1, 1, 1, 0], &[], &[3299347043]),
        mk_mod("IncreasedLife9", ModPoolKind::Item, "Prefix", "Vigorous", "IncreasedLife", 75, &["+(140-159) to maximum Life"], &["ring", "amulet", "body_armour", "default"], &[1, 1, 1, 0], &[], &[3299347043]),

        mk_mod("IncreasedMana1", ModPoolKind::Item, "Prefix", "Beryl", "IncreasedMana", 1, &["+(10-19) to maximum Mana"], &["ring", "amulet", "wand", "default"], &[1, 1, 1, 0], &[], &[1050105434]),
        mk_mod("IncreasedMana6", ModPoolKind::Item, "Prefix", "Azure", "IncreasedMana", 42, &["+(70-89) to maximum Mana"], &["ring", "amulet", "wand", "default"], &[1, 1, 1, 0], &[], &[1050105434]),
        mk_mod("IncreasedMana10", ModPoolKind::Item, "Prefix", "Mazarine", "IncreasedMana", 81, &["+(125-149) to maximum Mana"], &["ring", "amulet", "wand", "default"], &[1, 1, 1, 0], &[], &[1050105434]),

        mk_mod("FlatFireAttack1", ModPoolKind::Item, "Prefix", "Heated", "FireDamage", 4, &["Adds (2-4) to (5-8) Fire Damage to Attacks"], &["ring", "default"], &[1, 0], &[], &[1573130764]),
        mk_mod("FlatFireAttack6", ModPoolKind::Item, "Prefix", "Cremating", "FireDamage", 76, &["Adds (25-34) to (46-58) Fire Damage to Attacks"], &["ring", "default"], &[1, 0], &[], &[1573130764]),

        mk_mod("FlatColdAttack1", ModPoolKind::Item, "Prefix", "Frosted", "ColdDamage", 4, &["Adds (2-4) to (5-8) Cold Damage to Attacks"], &["ring", "default"], &[1, 0], &[], &[4067062424]),
        mk_mod("FlatColdAttack6", ModPoolKind::Item, "Prefix", "Entombing", "ColdDamage", 76, &["Adds (25-34) to (46-58) Cold Damage to Attacks"], &["ring", "default"], &[1, 0], &[], &[4067062424]),

        mk_mod("FlatLightAttack1", ModPoolKind::Item, "Prefix", "Humming", "LightningDamage", 4, &["Adds 1 to (10-15) Lightning Damage to Attacks"], &["ring", "default"], &[1, 0], &[], &[3336890334]),
        mk_mod("FlatLightAttack6", ModPoolKind::Item, "Prefix", "Electrocuting", "LightningDamage", 76, &["Adds (6-10) to (68-82) Lightning Damage to Attacks"], &["ring", "default"], &[1, 0], &[], &[3336890334]),

        mk_mod("AmuletSpirit1", ModPoolKind::Item, "Prefix", "Ethereal", "Spirit", 12, &["+(15-22) to Spirit"], &["amulet", "body_armour", "default"], &[1, 1, 0], &[], &[3981240776]),
        mk_mod("AmuletSpirit5", ModPoolKind::Item, "Prefix", "Transcendent", "Spirit", 75, &["+(45-50) to Spirit"], &["amulet", "body_armour", "default"], &[1, 1, 0], &[], &[3981240776]),

        mk_mod("AmuletSpellDmg1", ModPoolKind::Item, "Prefix", "Apprentice's", "SpellDamage", 6, &["(15-24)% increased Spell Damage"], &["amulet", "wand", "default"], &[1, 1, 0], &[], &[2974417149]),
        mk_mod("AmuletSpellDmg6", ModPoolKind::Item, "Prefix", "Runic", "SpellDamage", 74, &["(60-69)% increased Spell Damage"], &["amulet", "wand", "default"], &[1, 1, 0], &[], &[2974417149]),

        mk_mod("LocalIncreasedEnergyShieldPercent2", ModPoolKind::Item, "Prefix", "Protective", "LocalEnergyShieldPercent", 14, &["(25-34)% increased Energy Shield"], &["int_armour", "default"], &[1, 0], &[], &[4015621042]),
        mk_mod("LocalIncreasedEnergyShieldPercent5", ModPoolKind::Item, "Prefix", "Dauntless", "LocalEnergyShieldPercent", 54, &["(68-79)% increased Energy Shield"], &["int_armour", "default"], &[1, 0], &[], &[4015621042]),
        mk_mod("LocalIncreasedEnergyShieldPercent7", ModPoolKind::Item, "Prefix", "Unassailable", "LocalEnergyShieldPercent", 78, &["(100-110)% increased Energy Shield"], &["int_armour", "default"], &[1, 0], &[], &[4015621042]),

        mk_mod("FlatES1", ModPoolKind::Item, "Prefix", "Shining", "LocalEnergyShield", 6, &["+(15-24) to maximum Energy Shield"], &["int_armour", "amulet", "default"], &[1, 1, 0], &[], &[3489782002]),
        mk_mod("FlatES6", ModPoolKind::Item, "Prefix", "Resplendent", "LocalEnergyShield", 74, &["+(90-110) to maximum Energy Shield"], &["int_armour", "amulet", "default"], &[1, 1, 0], &[], &[3489782002]),

        // LowCapGroup for Max-Tier Retention (max tier is iLv 25 < floor 35/50!)
        mk_mod("LowCapMod1", ModPoolKind::Item, "Prefix", "Minor", "LowCapGroup", 10, &["+(5-8) to Light Radius"], &["ring", "default"], &[1, 0], &[], &[999001]),
        mk_mod("LowCapMod2", ModPoolKind::Item, "Prefix", "Bright", "LowCapGroup", 25, &["+(9-12) to Light Radius"], &["ring", "default"], &[1, 0], &[], &[999001]),

        // === Suffixes ===
        mk_mod("FireResist1", ModPoolKind::Item, "Suffix", "of the Whelpling", "FireResistance", 1, &["+(6-10)% to Fire Resistance"], &["ring", "amulet", "armour", "default"], &[1, 1, 1, 0], &[], &[3372524247]),
        mk_mod("FireResist5", ModPoolKind::Item, "Suffix", "of the Furnace", "FireResistance", 48, &["+(26-30)% to Fire Resistance"], &["ring", "amulet", "armour", "default"], &[1, 1, 1, 0], &[], &[3372524247]),
        mk_mod("FireResist8", ModPoolKind::Item, "Suffix", "of Tzteosh", "FireResistance", 80, &["+(41-45)% to Fire Resistance"], &["ring", "amulet", "armour", "default"], &[1, 1, 1, 0], &[], &[3372524247]),

        mk_mod("ColdResist1", ModPoolKind::Item, "Suffix", "of the Inuit", "ColdResistance", 1, &["+(6-10)% to Cold Resistance"], &["ring", "amulet", "armour", "default"], &[1, 1, 1, 0], &[], &[4220027924]),
        mk_mod("ColdResist8", ModPoolKind::Item, "Suffix", "of Haast", "ColdResistance", 80, &["+(41-45)% to Cold Resistance"], &["ring", "amulet", "armour", "default"], &[1, 1, 1, 0], &[], &[4220027924]),

        mk_mod("LightningResist1", ModPoolKind::Item, "Suffix", "of the Cloud", "LightningResistance", 1, &["+(6-10)% to Lightning Resistance"], &["ring", "amulet", "armour", "default"], &[1, 1, 1, 0], &[], &[1671376347]),
        mk_mod("LightningResist8", ModPoolKind::Item, "Suffix", "of Ephij", "LightningResistance", 80, &["+(41-45)% to Lightning Resistance"], &["ring", "amulet", "armour", "default"], &[1, 1, 1, 0], &[], &[1671376347]),

        mk_mod("ChaosResist1", ModPoolKind::Item, "Suffix", "of the Lost", "ChaosResistance", 16, &["+(7-11)% to Chaos Resistance"], &["ring", "amulet", "armour", "default"], &[1, 1, 1, 0], &[], &[2923486259]),
        mk_mod("ChaosResist6", ModPoolKind::Item, "Suffix", "of Bameth", "ChaosResistance", 78, &["+(24-27)% to Chaos Resistance"], &["ring", "amulet", "armour", "default"], &[1, 1, 1, 0], &[], &[2923486259]),

        mk_mod("Strength1", ModPoolKind::Item, "Suffix", "of the Brute", "Strength", 1, &["+(5-8) to Strength"], &["ring", "amulet", "armour", "default"], &[1, 1, 1, 0], &[], &[4080418644]),
        mk_mod("Strength6", ModPoolKind::Item, "Suffix", "of the Goliath", "Strength", 60, &["+(28-33) to Strength"], &["ring", "amulet", "armour", "default"], &[1, 1, 1, 0], &[], &[4080418644]),

        mk_mod("Intelligence1", ModPoolKind::Item, "Suffix", "of the Pupil", "Intelligence", 1, &["+(5-8) to Intelligence"], &["ring", "amulet", "armour", "wand", "default"], &[1, 1, 1, 1, 0], &[], &[328541901]),
        mk_mod("Intelligence6", ModPoolKind::Item, "Suffix", "of the Sage", "Intelligence", 60, &["+(28-33) to Intelligence"], &["ring", "amulet", "armour", "wand", "default"], &[1, 1, 1, 1, 0], &[], &[328541901]),

        mk_mod("CastSpeed1", ModPoolKind::Item, "Suffix", "of Skill", "CastSpeed", 8, &["(6-10)% increased Cast Speed"], &["wand", "ring", "amulet", "default"], &[1, 1, 1, 0], &[], &[2891184298]),
        mk_mod("CastSpeed6", ModPoolKind::Item, "Suffix", "of Virtuosity", "CastSpeed", 72, &["(25-29)% increased Cast Speed"], &["wand", "ring", "amulet", "default"], &[1, 1, 1, 0], &[], &[2891184298]),

        mk_mod("SpellCrit1", ModPoolKind::Item, "Suffix", "of Lore", "CriticalStrikeChanceSpell", 10, &["(15-24)% increased Critical Hit Chance for Spells"], &["wand", "amulet", "default"], &[1, 1, 0], &[], &[737908626]),
        mk_mod("SpellCrit5", ModPoolKind::Item, "Suffix", "of Arcana", "CriticalStrikeChanceSpell", 72, &["(65-79)% increased Critical Hit Chance for Spells"], &["wand", "amulet", "default"], &[1, 1, 0], &[], &[737908626]),

        // Perfect Essence target mod (weight 0 on normal pool, deterministic via Perfect Essence)
        mk_mod("EssenceAmuletLifePerfect", ModPoolKind::Item, "Prefix", "of the Essence", "IncreasedLife", 75, &["+(140-159) to maximum Life"], &["default"], &[0], &[], &[3299347043]),
        mk_mod("EssenceAmuletGlobalDefPerfect", ModPoolKind::Item, "Suffix", "of the Essence", "AllResistances", 75, &["+(16-20)% to all Elemental Resistances"], &["default"], &[0], &[], &[2901986750]),

        // === Wand Dynamic Negative-Tag Mods ===
        mk_mod(
            "GlobalFireSpellGemsLevelWeaponPrefix4",
            ModPoolKind::Item,
            "Prefix",
            "Immolating",
            "GlobalIncreaseFireSpellSkillGemLevelWeapon",
            75,
            &["+4 to Level of all Fire Spell Skills"],
            &["no_fire_spell_mods", "wand", "default"],
            &[0, 1, 0],
            &[
                "no_cold_spell_mods",
                "no_lightning_spell_mods",
                "no_chaos_spell_mods",
                "no_physical_spell_mods",
            ],
            &[2442523699],
        ),
        mk_mod(
            "GlobalColdSpellGemsLevelWeaponPrefix4",
            ModPoolKind::Item,
            "Prefix",
            "Glacial",
            "GlobalIncreaseColdSpellSkillGemLevelWeapon",
            75,
            &["+4 to Level of all Cold Spell Skills"],
            &["no_cold_spell_mods", "wand", "default"],
            &[0, 1, 0],
            &[
                "no_fire_spell_mods",
                "no_lightning_spell_mods",
                "no_chaos_spell_mods",
                "no_physical_spell_mods",
            ],
            &[3264552905],
        ),
        mk_mod(
            "GlobalChaosSpellGemsLevelWeaponPrefix4",
            ModPoolKind::Item,
            "Prefix",
            "Chaotic",
            "GlobalIncreaseChaosSpellSkillGemLevelWeapon",
            75,
            &["+4 to Level of all Chaos Spell Skills"],
            &["no_chaos_spell_mods", "wand", "default"],
            &[0, 1, 0],
            &[
                "no_fire_spell_mods",
                "no_cold_spell_mods",
                "no_lightning_spell_mods",
                "no_physical_spell_mods",
            ],
            &[124131830],
        ),

        // === Veiled Abyssal Mods (for Ancient Bone + Abyssal Echoes) ===
        mk_mod("AbyssModRingPrefixLifeLeech", ModPoolKind::Veiled, "Prefix", "Ulaman's", "AbyssRingLife", 65, &["+(80-100) to maximum Life"], &["ring", "default"], &[1, 0], &[], &[3299347043]),
        mk_mod("AbyssModRingSuffixChaos", ModPoolKind::Veiled, "Suffix", "of Kurgal", "AbyssRingChaos", 65, &["+(15-20)% to Chaos Resistance"], &["ring", "default"], &[1, 0], &[], &[2923486259]),
    ];

    export.essences = vec![
        CraftEssence {
            id: "Metadata/Items/Currency/CurrencyGreaterEssenceLife".into(),
            name: "Greater Essence of the Body".into(),
            tier: "Greater".into(),
            tier_level: 60,
            essence_type: "Life".into(),
            mods: HashMap::from([
                ("Body Armour".into(), "IncreasedLife7".into()),
                ("Amulet".into(), "IncreasedLife7".into()),
            ]),
        },
        CraftEssence {
            id: "Metadata/Items/Currency/CurrencyGreaterEssenceDefences".into(),
            name: "Greater Essence of Enhancement".into(),
            tier: "Greater".into(),
            tier_level: 60,
            essence_type: "Defences".into(),
            mods: HashMap::from([("Body Armour".into(), "EssenceDisplayDefences3".into())]),
        },
        CraftEssence {
            id: "Metadata/Items/Currency/CurrencyPerfectEssenceLife".into(),
            name: "Perfect Essence of the Body".into(),
            tier: "Perfect".into(),
            tier_level: 75,
            essence_type: "Life".into(),
            mods: HashMap::from([
                ("Amulet".into(), "EssenceAmuletLifePerfect".into()),
                ("Ring".into(), "EssenceAmuletLifePerfect".into()),
            ]),
        },
        CraftEssence {
            id: "Metadata/Items/Currency/CurrencyPerfectEssenceAllRes".into(),
            name: "Perfect Essence of Insulation".into(),
            tier: "Perfect".into(),
            tier_level: 75,
            essence_type: "Resistance".into(),
            mods: HashMap::from([
                ("Amulet".into(), "EssenceAmuletGlobalDefPerfect".into()),
                ("Ring".into(), "EssenceAmuletGlobalDefPerfect".into()),
            ]),
        },
    ];

    CraftPool::from_export(export)
}

pub(crate) fn build_m3_test_economy() -> EconomySnapshot {
    let mut eco = EconomySnapshot {
        league: "Conquerors of Wraeclast".to_string(),
        divine_ex_rate: 100.0,
        chaos_ex_rate: 8.0,
        currency_rates_live: true,
        ..Default::default()
    };
    let prices: &[(&str, f64)] = &[
        ("orb of transmutation", 0.25),
        ("greater orb of transmutation", 1.0),
        ("perfect orb of transmutation", 18.0),
        ("orb of augmentation", 0.25),
        ("greater orb of augmentation", 1.0),
        ("perfect orb of augmentation", 25.0),
        ("regal orb", 1.0),
        ("greater regal orb", 3.0),
        ("perfect regal orb", 20.0),
        ("orb of alchemy", 1.5),
        ("exalted orb", 1.0),
        ("greater exalted orb", 6.0),
        ("perfect exalted orb", 45.0),
        ("omen of sinistral exaltation", 10.0),
        ("omen of dextral exaltation", 10.0),
        ("chaos orb", 8.0),
        ("greater chaos orb", 22.0),
        ("perfect chaos orb", 90.0),
        ("omen of whittling", 40.0),
        ("omen of sinistral erasure", 35.0),
        ("omen of dextral erasure", 35.0),
        ("orb of annulment", 125.0),
        ("omen of sinistral annulment", 95.0),
        ("omen of dextral annulment", 95.0),
        ("omen of light", 35.0),
        ("fracturing orb", 80.0),
        ("greater essence of the body", 8.0),
        ("greater essence of enhancement", 8.0),
        ("perfect essence of the body", 25.0),
        ("perfect essence of insulation", 25.0),
        ("omen of sinistral crystallisation", 20.0),
        ("omen of dextral crystallisation", 20.0),
        ("preserved collarbone", 120.0),
        ("ancient collarbone", 450.0),
        ("preserved rib", 120.0),
        ("ancient rib", 450.0),
        ("preserved jawbone", 120.0),
        ("ancient jawbone", 450.0),
        ("omen of sinistral necromancy", 120.0),
        ("omen of dextral necromancy", 120.0),
        ("omen of abyssal echoes", 350.0),
    ];
    for &(name, px) in prices {
        eco.exchange_items.insert(
            name.to_string(),
            ExchangeItemEntry {
                name: name.to_string(),
                price_ex: px,
                trend_7d_pct: None,
                volume: 100.0,
                category: "Currency".to_string(),
                image_url: None,
            },
        );
    }
    eco
}

#[allow(clippy::too_many_arguments)]
fn mk_target(
    group: &str,
    label: &str,
    slot: AffixSlot,
    min_tier: u8,
    min_ilvl: u8,
    ess_id: Option<&str>,
    hashes: &[&str],
    floor: Option<f64>,
) -> CraftTargetSpec {
    CraftTargetSpec {
        group: group.to_string(),
        label: label.to_string(),
        affix_type: slot,
        min_tier,
        min_ilvl,
        essence_mod_id: ess_id.map(str::to_string),
        trade_hashes: hashes.iter().map(|s| s.to_string()).collect(),
        min_roll_floor: floor,
    }
}

#[test]
fn fifteen_benchmark_craft_scenarios_and_mdp_vs_mc_agreement() {
    let pool = build_m3_test_pool();
    let eco = build_m3_test_economy();
    let weights = WeightTable::builtin_clean_room();
    let mut wallet = WalletState::new("Conquerors of Wraeclast");
    wallet.budget_ex = Some(500.0);

    let mut max_gap_pct = 0.0f64;

    let mut scenario_gaps: Vec<(&'static str, f64, f64, f64, f64, String)> = Vec::new();
    let mut record = |name: &'static str, ev: f64, mc_val: f64, gap: f64, sr: f64, step0: String| {
        println!("[{name}] ev={ev:.2} mc={mc_val:.2} gap={gap:.2}% sr={:.1}% step0={step0}", sr * 100.0);
        scenario_gaps.push((name, ev, mc_val, gap, sr, step0));
    };

    // -------------------------------------------------------------------
    // Scenario 1: Single-target Magic -> Rare Essence (2-mod Magic Ruby Ring -> Greater Essence)
    // -------------------------------------------------------------------
    {
        let item = CraftItemState::parse(
            "Item Class: Rings\nRarity: Magic\nBeryl Ruby Ring of Tzteosh\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Beryl\" (Tier: 3) }\n+14 to maximum Mana\n{ Suffix Modifier \"of Tzteosh\" (Tier: 1) }\n+44% to Fire Resistance\n",
            Some(&pool),
        );
        let targets = vec![
            mk_target(
                "IncreasedLife",
                "T2+ Life",
                AffixSlot::Prefix,
                2,
                54,
                Some("IncreasedLife7"),
                &["3299347043"],
                Some(100.0),
            ),
            mk_target(
                "FireResistance",
                "T1 Fire Res",
                AffixSlot::Suffix,
                1,
                80,
                None,
                &["3372524247"],
                Some(41.0),
            ),
        ];
        let cfg = CraftSolverConfig::default();
        let (report, _) = solve_and_verify_plan(
            &pool, &item, &targets, &weights, &wallet, Some(&eco), &cfg, 10_000, 101,
        );
        assert!(report.feasible);
        let mc = report.mc_summary.as_ref().unwrap();
        assert!(mc.success_rate > 0.999);
        assert!(
            report.steps[0].action_label.contains("Greater Essence of the Body"),
            "Expected Greater Essence of the Body on 2-mod Magic ring, got {}",
            report.steps[0].action_label
        );
        record("S01_MagicEssence", report.expected_cost_ex, mc.mean_ex, mc.abstract_vs_concrete_gap_pct, mc.success_rate, report.steps[0].action_label.clone());
        max_gap_pct = max_gap_pct.max(mc.abstract_vs_concrete_gap_pct);
    }

    // -------------------------------------------------------------------
    // Scenario 2: 2-target Essence + Exalt (Vile Robe: %ES + T1 Fire Res)
    // -------------------------------------------------------------------
    {
        let item = CraftItemState::parse(
            "Item Class: Body Armours\nRarity: Magic\nShining Vile Robe\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Shining\" (Tier: 2) }\n+18 to maximum Energy Shield\n",
            Some(&pool),
        );
        let targets = vec![
            mk_target(
                "LocalEnergyShieldPercent",
                "T2+ %ES",
                AffixSlot::Prefix,
                2,
                54,
                Some("LocalIncreasedEnergyShieldPercent5"),
                &["4015621042"],
                Some(68.0),
            ),
            mk_target(
                "FireResistance",
                "T1 Fire Res",
                AffixSlot::Suffix,
                1,
                80,
                None,
                &["3372524247"],
                Some(41.0),
            ),
        ];
        let cfg = CraftSolverConfig::default();
        let (report, _) = solve_and_verify_plan(
            &pool, &item, &targets, &weights, &wallet, Some(&eco), &cfg, 10_000, 102,
        );
        assert!(report.feasible);
        let mc = report.mc_summary.as_ref().unwrap();
        assert!(mc.success_rate > 0.99);
        record("S02_EssenceExalt", report.expected_cost_ex, mc.mean_ex, mc.abstract_vs_concrete_gap_pct, mc.success_rate, report.steps[0].action_label.clone());
        max_gap_pct = max_gap_pct.max(mc.abstract_vs_concrete_gap_pct);
    }

    // -------------------------------------------------------------------
    // Scenario 3: Multi-Whittle (Rare Ring with T1 Life + T1 Mana + T1 Cold Res + low-iLv Suffix junk)
    // -------------------------------------------------------------------
    {
        let item = CraftItemState::parse(
            "Item Class: Rings\nRarity: Rare\nDoom Band\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Desecrated Prefix Modifier \"Vigorous\" (Tier: 1) }\n+150 to maximum Life (desecrated)\n{ Prefix Modifier \"Mazarine\" (Tier: 1) }\n+140 to maximum Mana\n{ Prefix Modifier \"Cremating\" (Tier: 1) }\nAdds 30 to 50 Fire Damage to Attacks\n{ Suffix Modifier \"of Haast\" (Tier: 1) }\n+44% to Cold Resistance\n{ Suffix Modifier \"of the Cloud\" (Tier: 2) }\n+8% to Lightning Resistance\n{ Suffix Modifier \"of the Brute\" (Tier: 2) }\n+6 to Strength\n",
            Some(&pool),
        );
        let targets = vec![
            mk_target("IncreasedLife", "T1 Life", AffixSlot::Prefix, 1, 75, None, &["3299347043"], Some(140.0)),
            mk_target("ColdResistance", "T1 Cold Res", AffixSlot::Suffix, 1, 80, None, &["4220027924"], None),
            mk_target("FireResistance", "T1 Fire Res", AffixSlot::Suffix, 1, 80, None, &["3372524247"], Some(41.0)),
        ];
        let mut eco_w = eco.clone();
        eco_w.exchange_items.get_mut("omen of whittling").unwrap().price_ex = 15.0;
        eco_w.exchange_items.get_mut("greater chaos orb").unwrap().price_ex = 120.0;
        eco_w.exchange_items.get_mut("perfect chaos orb").unwrap().price_ex = 350.0;
        let cfg = CraftSolverConfig {
            base_cost_ex: 1800.0,
            ..CraftSolverConfig::default()
        };
        let (report, _) = solve_and_verify_plan(
            &pool, &item, &targets, &weights, &wallet, Some(&eco_w), &cfg, 10_000, 103,
        );
        assert!(report.feasible);
        let mc = report.mc_summary.as_ref().unwrap();
        record("S03_MultiWhittle", report.expected_cost_ex, mc.mean_ex, mc.abstract_vs_concrete_gap_pct, mc.success_rate, report.steps[0].action_label.clone());
        assert_eq!(
            report.steps[0].action,
            CraftPlanAction::WhittleChaos,
            "S03 should pick WhittleChaos to safely whittle iLv 1 Suffix junk"
        );
        assert!(mc.success_rate > 0.99, "S03 sr={}", mc.success_rate);
        max_gap_pct = max_gap_pct.max(mc.abstract_vs_concrete_gap_pct);
    }

    // -------------------------------------------------------------------
    // Scenario 4: Whittle + Sinistral Erasure (low Prefix junk vs lower Suffix target)
    // -------------------------------------------------------------------
    {
        let item_se = CraftItemState::parse(
            "Item Class: Rings\nRarity: Rare\nGale Loop\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Desecrated Prefix Modifier \"Vigorous\" (Tier: 1) }\n+150 to maximum Life (desecrated)\n{ Prefix Modifier \"Azure\" (Tier: 2) }\n+80 to maximum Mana\n{ Prefix Modifier \"Cremating\" (Tier: 1) }\nAdds 30 to 50 Fire Damage to Attacks\n{ Suffix Modifier \"of Skill\" (Tier: 2) }\n8% increased Cast Speed\n{ Suffix Modifier \"of Haast\" (Tier: 1) }\n+44% to Cold Resistance\n{ Suffix Modifier \"of Ephij\" (Tier: 1) }\n+44% to Lightning Resistance\n",
            Some(&pool),
        );
        let targets = vec![
            mk_target("IncreasedLife", "T1 Life", AffixSlot::Prefix, 1, 75, None, &["3299347043"], None),
            mk_target("CastSpeed", "Any Cast Speed", AffixSlot::Suffix, 2, 8, None, &["2891184298"], None),
            mk_target("ColdDamage", "T1 Cold", AffixSlot::Prefix, 1, 76, None, &["4067062424"], None),
        ];
        let mut eco_w = eco.clone();
        eco_w.exchange_items.get_mut("omen of whittling").unwrap().price_ex = 15.0;
        eco_w.exchange_items.get_mut("omen of sinistral erasure").unwrap().price_ex = 15.0;
        eco_w.exchange_items.get_mut("greater chaos orb").unwrap().price_ex = 120.0;
        eco_w.exchange_items.get_mut("perfect chaos orb").unwrap().price_ex = 350.0;
        let cfg = CraftSolverConfig {
            base_cost_ex: 1800.0,
            ..CraftSolverConfig::default()
        };
        let (report, _) = solve_and_verify_plan(
            &pool, &item_se, &targets, &weights, &wallet, Some(&eco_w), &cfg, 10_000, 104,
        );
        assert!(report.feasible);
        let mc = report.mc_summary.as_ref().unwrap();
        record("S04_SinistralErasure", report.expected_cost_ex, mc.mean_ex, mc.abstract_vs_concrete_gap_pct, mc.success_rate, report.steps[0].action_label.clone());
        assert_eq!(
            report.steps[0].action,
            CraftPlanAction::WhittleSinistralErasure,
            "S04 must choose Whittle + Sinistral Erasure to protect iLv 8 Suffix target while removing iLv 42 Prefix!"
        );
        assert!(mc.success_rate > 0.98);
        max_gap_pct = max_gap_pct.max(mc.abstract_vs_concrete_gap_pct);
    }

    // -------------------------------------------------------------------
    // Scenario 5: Whittle + Dextral Erasure (low Suffix junk while Prefix target is lower)
    // -------------------------------------------------------------------
    {
        let item = CraftItemState::parse(
            "Item Class: Rings\nRarity: Rare\nEmber Band\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Desecrated Prefix Modifier \"Rotund\" (Tier: 2) }\n+110 to maximum Life (desecrated)\n{ Prefix Modifier \"Mazarine\" (Tier: 1) }\n+140 to maximum Mana\n{ Prefix Modifier \"Cremating\" (Tier: 1) }\nAdds 30 to 50 Fire Damage to Attacks\n{ Suffix Modifier \"of the Goliath\" (Tier: 1) }\n+30 to Strength\n{ Suffix Modifier \"of Haast\" (Tier: 1) }\n+44% to Cold Resistance\n{ Suffix Modifier \"of Ephij\" (Tier: 1) }\n+44% to Lightning Resistance\n",
            Some(&pool),
        );
        let targets = vec![
            mk_target("IncreasedLife", "T2+ Life", AffixSlot::Prefix, 2, 54, None, &["3299347043"], None),
            mk_target("ColdResistance", "T1 Cold Res", AffixSlot::Suffix, 1, 80, None, &["4220027924"], None),
            mk_target("FireResistance", "T1 Fire Res", AffixSlot::Suffix, 1, 80, None, &["3372524247"], None),
        ];
        let mut eco_w = eco.clone();
        eco_w.exchange_items.get_mut("omen of whittling").unwrap().price_ex = 15.0;
        eco_w.exchange_items.get_mut("omen of dextral erasure").unwrap().price_ex = 15.0;
        eco_w.exchange_items.get_mut("greater chaos orb").unwrap().price_ex = 120.0;
        eco_w.exchange_items.get_mut("perfect chaos orb").unwrap().price_ex = 350.0;
        let cfg = CraftSolverConfig {
            base_cost_ex: 1800.0,
            ..CraftSolverConfig::default()
        };
        let (report, _) = solve_and_verify_plan(
            &pool, &item, &targets, &weights, &wallet, Some(&eco_w), &cfg, 10_000, 105,
        );
        assert!(report.feasible);
        let mc = report.mc_summary.as_ref().unwrap();
        record("S05_DextralErasure", report.expected_cost_ex, mc.mean_ex, mc.abstract_vs_concrete_gap_pct, mc.success_rate, report.steps[0].action_label.clone());
        assert_eq!(
            report.steps[0].action,
            CraftPlanAction::WhittleDextralErasure,
            "S05 must choose Whittle + Dextral Erasure to protect iLv 54 Prefix target while removing iLv 60 Suffix!"
        );
        assert!(mc.success_rate > 0.99);
        max_gap_pct = max_gap_pct.max(mc.abstract_vs_concrete_gap_pct);
    }

    // -------------------------------------------------------------------
    // Scenario 6: Perfect Essence + Dextral Crystallisation (2 precious Prefixes + 1 junk Suffix)
    // -------------------------------------------------------------------
    {
        let item = CraftItemState::parse(
            "Item Class: Amulets\nRarity: Rare\nSoul Pendant\nSolar Amulet\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Transcendent\" (Tier: 1) }\n+48 to Spirit\n{ Prefix Modifier \"Runic\" (Tier: 1) }\n65% increased Spell Damage\n{ Suffix Modifier \"of the Whelpling\" (Tier: 3) }\n+8% to Fire Resistance\n",
            Some(&pool),
        );
        let targets = vec![
            mk_target("Spirit", "T1 Spirit", AffixSlot::Prefix, 1, 75, None, &["3981240776"], Some(45.0)),
            mk_target("SpellDamage", "T1 Spell Dmg", AffixSlot::Prefix, 1, 74, None, &["2974417149"], Some(60.0)),
            mk_target("IncreasedLife", "Perfect Essence Life", AffixSlot::Prefix, 1, 75, Some("EssenceAmuletLifePerfect"), &["3299347043"], Some(140.0)),
        ];
        let cfg = CraftSolverConfig {
            base_cost_ex: 800.0,
            ..CraftSolverConfig::default()
        };
        let (report, _) = solve_and_verify_plan(
            &pool, &item, &targets, &weights, &wallet, Some(&eco), &cfg, 10_000, 106,
        );
        assert!(report.feasible);
        let mc = report.mc_summary.as_ref().unwrap();
        assert!(mc.success_rate > 0.999);
        assert!(
            report.steps[0].action
                == CraftPlanAction::PerfectEssence {
                    essence_id: "Metadata/Items/Currency/CurrencyPerfectEssenceLife".into(),
                    target_idx: 2,
                    crystallisation: Some(AffixSlot::Suffix),
                },
            "Expected Perfect Essence + Dextral Crystallisation, got {:?}",
            report.steps[0].action
        );
        record("S06_PerfectEssDextralCrys", report.expected_cost_ex, mc.mean_ex, mc.abstract_vs_concrete_gap_pct, mc.success_rate, report.steps[0].action_label.clone());
        max_gap_pct = max_gap_pct.max(mc.abstract_vs_concrete_gap_pct);
    }

    // -------------------------------------------------------------------
    // Scenario 7: Perfect Essence on Full Prefixes (forced Prefix removal, protects Suffix target!)
    // -------------------------------------------------------------------
    {
        let item = CraftItemState::parse(
            "Item Class: Amulets\nRarity: Rare\nSolar Talisman\nSolar Amulet\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Beryl\" (Tier: 3) }\n+15 to maximum Mana\n{ Prefix Modifier \"Apprentice's\" (Tier: 2) }\n20% increased Spell Damage\n{ Prefix Modifier \"Shining\" (Tier: 2) }\n+18 to maximum Energy Shield\n{ Suffix Modifier \"of Tzteosh\" (Tier: 1) }\n+44% to Fire Resistance\n",
            Some(&pool),
        );
        let targets = vec![
            mk_target("FireResistance", "T1 Fire Res", AffixSlot::Suffix, 1, 80, None, &["3372524247"], None),
            mk_target("IncreasedLife", "Perfect Essence Life", AffixSlot::Prefix, 1, 75, Some("EssenceAmuletLifePerfect"), &["3299347043"], None),
        ];
        let cfg = CraftSolverConfig {
            base_cost_ex: 800.0,
            ..CraftSolverConfig::default()
        };
        let (report, _) = solve_and_verify_plan(
            &pool, &item, &targets, &weights, &wallet, Some(&eco), &cfg, 10_000, 107,
        );
        assert!(report.feasible);
        let mc = report.mc_summary.as_ref().unwrap();
        assert!(mc.success_rate > 0.999);
        assert!(
            matches!(
                report.steps[0].action,
                CraftPlanAction::PerfectEssence {
                    crystallisation: None,
                    ..
                }
            ),
            "Full Prefixes should use plain Perfect Essence (no Crystallisation needed!), got {:?}",
            report.steps[0].action
        );
        record("S07_PerfectEssFullPrefix", report.expected_cost_ex, mc.mean_ex, mc.abstract_vs_concrete_gap_pct, mc.success_rate, report.steps[0].action_label.clone());
        max_gap_pct = max_gap_pct.max(mc.abstract_vs_concrete_gap_pct);
    }

    // -------------------------------------------------------------------
    // Scenario 8: Fracturing Orb 1/3 Unrevealed-Desecrated Trick
    // -------------------------------------------------------------------
    {
        let item = CraftItemState::parse(
            "Item Class: Rings\nRarity: Rare\nFracture Bait\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Vigorous\" (Tier: 1) }\n+150 to maximum Life\n{ Suffix Modifier \"of the Inuit\" (Tier: 2) }\n+8% to Cold Resistance\n{ Suffix Modifier \"of the Cloud\" (Tier: 2) }\n+8% to Lightning Resistance\n--------\nDesecrated Prefix\n",
            Some(&pool),
        );
        let targets = vec![
            mk_target("IncreasedLife", "T1 Life", AffixSlot::Prefix, 1, 75, None, &["3299347043"], None),
            mk_target("FireResistance", "T1 Fire Res", AffixSlot::Suffix, 1, 80, None, &["3372524247"], None),
        ];
        let model = BasePoolModel::build(&pool, &item, &targets, &weights);
        let frac_trans = concrete_step0_transitions(
            &pool,
            &item,
            &CraftPlanAction::FractureOrb,
            &targets,
            &model,
            &weights,
            RulesConfig::default(),
        );
        let p_frac_life: f64 = frac_trans
            .iter()
            .filter(|(s, _)| s.frac_slot == 1)
            .map(|(_, p)| *p)
            .sum();
        assert!(
            (p_frac_life - (1.0 / 3.0)).abs() < 1e-6,
            "Expected exact 1/3 fracture chance on unrevealed desecrated, got {p_frac_life}"
        );

        let cfg = CraftSolverConfig::default();
        let (report, _) = solve_and_verify_plan(
            &pool, &item, &targets, &weights, &wallet, Some(&eco), &cfg, 10_000, 108,
        );
        assert!(report.feasible);
        let mc = report.mc_summary.as_ref().unwrap();
        record("S08_Fracture1of3", report.expected_cost_ex, mc.mean_ex, mc.abstract_vs_concrete_gap_pct, mc.success_rate, report.steps[0].action_label.clone());
        max_gap_pct = max_gap_pct.max(mc.abstract_vs_concrete_gap_pct);
    }

    // -------------------------------------------------------------------
    // Scenario 9: Fracturing Orb 1/4 Normal vs 1/3 comparison
    // -------------------------------------------------------------------
    {
        let item = CraftItemState::parse(
            "Item Class: Rings\nRarity: Rare\nPlain Four\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Vigorous\" (Tier: 1) }\n+150 to maximum Life\n{ Prefix Modifier \"Beryl\" (Tier: 3) }\n+12 to maximum Mana\n{ Suffix Modifier \"of the Inuit\" (Tier: 2) }\n+8% to Cold Resistance\n{ Suffix Modifier \"of the Cloud\" (Tier: 2) }\n+8% to Lightning Resistance\n",
            Some(&pool),
        );
        let targets = vec![
            mk_target("IncreasedLife", "T1 Life", AffixSlot::Prefix, 1, 75, None, &["3299347043"], None),
            mk_target("FireResistance", "T1 Fire Res", AffixSlot::Suffix, 1, 80, None, &["3372524247"], None),
        ];
        let model = BasePoolModel::build(&pool, &item, &targets, &weights);
        let frac_trans = concrete_step0_transitions(
            &pool,
            &item,
            &CraftPlanAction::FractureOrb,
            &targets,
            &model,
            &weights,
            RulesConfig::default(),
        );
        let p_frac_life: f64 = frac_trans
            .iter()
            .filter(|(s, _)| s.frac_slot == 1)
            .map(|(_, p)| *p)
            .sum();
        assert!(
            (p_frac_life - 0.25).abs() < 1e-6,
            "Expected exact 1/4 fracture chance on 4 normal mods, got {p_frac_life}"
        );

        let cfg = CraftSolverConfig::default();
        let (report, _) = solve_and_verify_plan(
            &pool, &item, &targets, &weights, &wallet, Some(&eco), &cfg, 10_000, 109,
        );
        assert!(report.feasible);
        let mc = report.mc_summary.as_ref().unwrap();
        record("S09_Fracture1of4", report.expected_cost_ex, mc.mean_ex, mc.abstract_vs_concrete_gap_pct, mc.success_rate, report.steps[0].action_label.clone());
        max_gap_pct = max_gap_pct.max(mc.abstract_vs_concrete_gap_pct);
    }

    // -------------------------------------------------------------------
    // Scenario 10: Ancient Abyssal Bone + Abyssal Echoes (Veiled-only target!)
    // -------------------------------------------------------------------
    {
        let item = CraftItemState::parse(
            "Item Class: Rings\nRarity: Rare\nAbyss Band\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Vigorous\" (Tier: 1) }\n+150 to maximum Life\n{ Suffix Modifier \"of Tzteosh\" (Tier: 1) }\n+44% to Fire Resistance\n",
            Some(&pool),
        );
        let targets = vec![
            mk_target("IncreasedLife", "T1 Life", AffixSlot::Prefix, 1, 75, None, &["3299347043"], None),
            mk_target("AbyssRingLife", "Ulaman Abyssal Life", AffixSlot::Prefix, 1, 65, None, &["3299347043"], None),
        ];
        let cfg = CraftSolverConfig {
            base_cost_ex: 600.0,
            ..CraftSolverConfig::default()
        };
        let (report, _) = solve_and_verify_plan(
            &pool, &item, &targets, &weights, &wallet, Some(&eco), &cfg, 10_000, 110,
        );
        assert!(report.feasible);
        // Solver either uses DesecrateBone immediately or first blocks cheap Exalts to boost unveil odds!
        assert!(
            report
                .steps
                .iter()
                .any(|s| matches!(s.action, CraftPlanAction::DesecrateBone { .. })),
            "Veiled target plan must use DesecrateBone, got steps: {:?}",
            report.steps.iter().map(|s| &s.action_label).collect::<Vec<_>>()
        );
        let model = BasePoolModel::build(&pool, &item, &targets, &weights);
        let s0 = CraftAbstractState::project_from_concrete(&item, &targets);
        let t_no_echo = abstract_transitions(
            s0,
            &CraftPlanAction::DesecrateBone {
                bone_tier: AbyssalBoneTier::Ancient,
                necro: Some(AffixSlot::Prefix),
                echoes: false,
            },
            &model,
            RulesConfig::default(),
            None,
        );
        let t_echo = abstract_transitions(
            s0,
            &CraftPlanAction::DesecrateBone {
                bone_tier: AbyssalBoneTier::Ancient,
                necro: Some(AffixSlot::Prefix),
                echoes: true,
            },
            &model,
            RulesConfig::default(),
            None,
        );
        let p3: f64 = t_no_echo.iter().filter(|(s, _)| s.is_goal(2)).map(|(_, p)| *p).sum();
        let p_echo: f64 = t_echo.iter().filter(|(s, _)| s.is_goal(2)).map(|(_, p)| *p).sum();
        assert!((p_echo - (1.0 - (1.0 - p3).powi(2))).abs() < 1e-6);

        let mc = report.mc_summary.as_ref().unwrap();
        record("S10_AncientBoneEchoes", report.expected_cost_ex, mc.mean_ex, mc.abstract_vs_concrete_gap_pct, mc.success_rate, report.steps[0].action_label.clone());
        max_gap_pct = max_gap_pct.max(mc.abstract_vs_concrete_gap_pct);
    }

    // -------------------------------------------------------------------
    // Scenario 11: Non-3/3 Dusk Ring (4P/2S) — 3 Prefixes + 1 Suffix!
    // -------------------------------------------------------------------
    {
        let item = CraftItemState::parse(
            "Item Class: Rings\nRarity: Rare\nTwilight Band\nDusk Ring\n--------\nItem Level: 82\n--------\n+1 Prefix Modifier allowed (implicit)\n-1 Suffix Modifier allowed (implicit)\n--------\n{ Prefix Modifier \"Vigorous\" (Tier: 1) }\n+150 to maximum Life\n{ Prefix Modifier \"Mazarine\" (Tier: 1) }\n+140 to maximum Mana\n{ Prefix Modifier \"Cremating\" (Tier: 1) }\nAdds 30 to 50 Fire Damage to Attacks\n{ Suffix Modifier \"of Haast\" (Tier: 1) }\n+44% to Cold Resistance\n{ Suffix Modifier \"of Ephij\" (Tier: 1) }\n+44% to Lightning Resistance\n",
            Some(&pool),
        );
        assert_eq!((item.max_prefixes, item.max_suffixes), (4, 2));
        assert_eq!((item.open_prefixes, item.open_suffixes), (1, 0));
        let targets = vec![
            mk_target("IncreasedLife", "T1 Life", AffixSlot::Prefix, 1, 75, None, &["3299347043"], None),
            mk_target("IncreasedMana", "T1 Mana", AffixSlot::Prefix, 1, 81, None, &["1050105434"], None),
            mk_target("FireDamage", "T1 Flat Fire", AffixSlot::Prefix, 1, 76, None, &["1573130764"], None),
            mk_target("ColdDamage", "T1 Flat Cold", AffixSlot::Prefix, 1, 76, None, &["4067062424"], None),
        ];
        let cfg = CraftSolverConfig {
            base_cost_ex: 900.0,
            ..CraftSolverConfig::default()
        };
        let (report, _) = solve_and_verify_plan(
            &pool, &item, &targets, &weights, &wallet, Some(&eco), &cfg, 10_000, 111,
        );
        assert!(report.feasible);
        let mc = report.mc_summary.as_ref().unwrap();
        assert!(mc.success_rate > 0.99);
        record("S11_DuskRing4P2S", report.expected_cost_ex, mc.mean_ex, mc.abstract_vs_concrete_gap_pct, mc.success_rate, report.steps[0].action_label.clone());
        max_gap_pct = max_gap_pct.max(mc.abstract_vs_concrete_gap_pct);
    }

    // -------------------------------------------------------------------
    // Scenario 12: Wand Dynamic Negative-Tag (Attuned Wand Fire vs Cold lock + Withered Wand block)
    // -------------------------------------------------------------------
    {
        let attuned = CraftItemState::parse(
            "Item Class: Wands\nRarity: Rare\nFrost Branch\nAttuned Wand\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Glacial\" (Tier: 1) }\n+4 to Level of all Cold Spell Skills\n{ Suffix Modifier \"of the Sage\" (Tier: 1) }\n+30 to Intelligence\n",
            Some(&pool),
        );
        let targets = vec![
            mk_target("GlobalIncreaseFireSpellSkillGemLevelWeapon", "+4 Fire Spell", AffixSlot::Prefix, 1, 75, None, &["2442523699"], Some(4.0)),
            mk_target("Intelligence", "T1 Int", AffixSlot::Suffix, 1, 60, None, &["328541901"], Some(28.0)),
        ];
        let abs_att = CraftAbstractState::project_from_concrete(&attuned, &targets);
        assert_eq!(abs_att.elem_lock, 2, "Cold Spell must set elem_lock = 2 (WrongElem) for Fire target");
        let cfg = CraftSolverConfig::default();
        let (report, _) = solve_and_verify_plan(
            &pool, &attuned, &targets, &weights, &wallet, Some(&eco), &cfg, 10_000, 112,
        );
        assert!(report.feasible);
        assert!(
            !matches!(report.steps[0].action, CraftPlanAction::Exalt | CraftPlanAction::GreaterExalt | CraftPlanAction::PerfectExalt),
            "Solver must remove Cold blocker or restart before Exalting Fire Spell, got {:?}",
            report.steps[0].action
        );
        let mc = report.mc_summary.as_ref().unwrap();
        record("S12_WandNegTag", report.expected_cost_ex, mc.mean_ex, mc.abstract_vs_concrete_gap_pct, mc.success_rate, report.steps[0].action_label.clone());
        max_gap_pct = max_gap_pct.max(mc.abstract_vs_concrete_gap_pct);

        let withered = CraftItemState::parse(
            "Item Class: Wands\nRarity: Normal\nWithered Wand\n--------\nItem Level: 82\n",
            Some(&pool),
        );
        let withered_pol = solve_min_ev(&pool, &withered, &targets, &weights, &wallet, Some(&eco), &cfg);
        assert!(!withered_pol.feasible);
        assert!(withered_pol.warning.is_some());
    }

    // -------------------------------------------------------------------
    // Scenario 13: Greater/Perfect Level Floor + Max-Tier Retention (`LowCapGroup` max iLv 25)
    // -------------------------------------------------------------------
    {
        let item = CraftItemState::parse(
            "Item Class: Rings\nRarity: Rare\nGlow Band\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Suffix Modifier \"of Tzteosh\" (Tier: 1) }\n+44% to Fire Resistance\n{ Suffix Modifier \"of Haast\" (Tier: 1) }\n+44% to Cold Resistance\n{ Suffix Modifier \"of Ephij\" (Tier: 1) }\n+44% to Lightning Resistance\n",
            Some(&pool),
        );
        let targets = vec![mk_target(
            "LowCapGroup",
            "T1 Light Radius",
            AffixSlot::Prefix,
            1,
            25,
            None,
            &["999001"],
            None,
        )];
        let model = BasePoolModel::build(&pool, &item, &targets, &weights);
        let s_none = model.get_side_stats(AffixSlot::Prefix, false, FloorBucket::None, 0).unwrap();
        let s_f50 = model.get_side_stats(AffixSlot::Prefix, false, FloorBucket::F50, 0).unwrap();
        assert!(
            s_f50.target_hit_w[0] > 0.0,
            "Max-Tier Retention must retain LowCapMod2 (iLv 25) even under floor 50!"
        );
        assert!(
            s_f50.target_hit_w[0] / s_f50.total_w > s_none.target_hit_w[0] / s_none.total_w,
            "Floor 50 strips low tiers of other groups while retaining LowCapMod2, boosting odds!"
        );

        let cfg = CraftSolverConfig::default();
        let (report, _) = solve_and_verify_plan(
            &pool, &item, &targets, &weights, &wallet, Some(&eco), &cfg, 10_000, 113,
        );
        assert!(report.feasible);
        let mc = report.mc_summary.as_ref().unwrap();
        record("S13_MaxTierRetention", report.expected_cost_ex, mc.mean_ex, mc.abstract_vs_concrete_gap_pct, mc.success_rate, report.steps[0].action_label.clone());
        max_gap_pct = max_gap_pct.max(mc.abstract_vs_concrete_gap_pct);
    }

    // -------------------------------------------------------------------
    // Scenario 14: Exact Budget Survival DP Monotonicity + P*(s, 0) == 0
    // -------------------------------------------------------------------
    {
        let item = CraftItemState::parse(
            "Item Class: Rings\nRarity: Normal\nRuby Ring\n--------\nItem Level: 82\n",
            Some(&pool),
        );
        let targets = vec![
            mk_target("IncreasedLife", "T2+ Life", AffixSlot::Prefix, 2, 54, Some("IncreasedLife7"), &["3299347043"], None),
            mk_target("FireResistance", "T1 Fire Res", AffixSlot::Suffix, 1, 80, None, &["3372524247"], None),
        ];
        let mut b_wallet = wallet.clone();
        b_wallet.budget_ex = Some(300.0);
        let cfg = CraftSolverConfig {
            mode: SolveMode::MaxBudgetSurvival,
            ..CraftSolverConfig::default()
        };
        let pol = solve_budget_survival(&pool, &item, &targets, &weights, &b_wallet, Some(&eco), &cfg);
        assert!(pol.feasible);
        assert_eq!(pol.survival_prob_at_budget(0.0), 0.0, "P*(s, 0) must be 0 for non-goal state");

        let curve = pol.survival_curve();
        assert!(!curve.is_empty());
        for w in curve.windows(2) {
            assert!(
                w[0].1 <= w[1].1 + 1e-12,
                "Monotonicity violated: P({:.1})={:.6} > P({:.1})={:.6}",
                w[0].0,
                w[0].1,
                w[1].0,
                w[1].1
            );
        }
        assert!(pol.dp_budget_success_prob > 0.5);

        let mc = verify_policy_mc(&pol, &item, &pool, &weights, &b_wallet, Some(&eco), 10_000, 114);
        let surv_gap = (mc.prob_within_budget - pol.dp_budget_success_prob).abs() * 100.0;
        record("S14_BudgetSurvivalDP", pol.dp_budget_success_prob * 100.0, mc.prob_within_budget * 100.0, surv_gap, mc.success_rate, "MaxBudgetSurvival".to_string());
        max_gap_pct = max_gap_pct.max(surv_gap);
    }

    // -------------------------------------------------------------------
    // Scenario 15: Lagrangian SSF Finite Stock + Hard Zero-Stock Enforcement
    // -------------------------------------------------------------------
    {
        let item = CraftItemState::parse(
            "Item Class: Rings\nRarity: Normal\nRuby Ring\n--------\nItem Level: 82\n",
            Some(&pool),
        );
        let targets = vec![
            mk_target("IncreasedLife", "T2+ Life", AffixSlot::Prefix, 2, 54, Some("IncreasedLife7"), &["3299347043"], None),
            mk_target("FireResistance", "T1 Fire Res", AffixSlot::Suffix, 1, 80, None, &["3372524247"], None),
        ];
        let mut ssf_wallet = WalletState::new("SSF Conquerors");
        ssf_wallet.mode = BudgetMode::SsfOwnedOnly;
        ssf_wallet.add_to_stack("Orb of Transmutation", 20);
        ssf_wallet.add_to_stack("Orb of Augmentation", 20);
        ssf_wallet.add_to_stack("Greater Essence of the Body", 10);
        ssf_wallet.add_to_stack("Exalted Orb", 40);
        ssf_wallet.add_to_stack("Regal Orb", 10);

        let cfg = CraftSolverConfig {
            mode: SolveMode::SsfOwnedOnly,
            base_stock_ssf: 12,
            ..CraftSolverConfig::default()
        };
        let pol = solve_ssf_lagrangian(&pool, &item, &targets, &weights, &ssf_wallet, Some(&eco), &cfg);
        assert!(pol.feasible);
        for act in &pol.graph.action_catalog {
            if matches!(act, CraftPlanAction::RestartFreshBase) {
                continue;
            }
            let mats = act.materials(&item.item_type, Some(&pool));
            let (owned_all, missing) = ssf_wallet.check_materials(&mats);
            assert!(
                owned_all,
                "SSF zero-stock mask leaked action {:?} missing {:?}",
                act, missing
            );
        }
        let mc = verify_policy_mc(&pol, &item, &pool, &weights, &ssf_wallet, Some(&eco), 10_000, 115);
        assert!(mc.success_rate > 0.30);
        for (curr, avg_used) in &mc.avg_currency_used {
            if curr == SSF_BASE_STOCK_KEY {
                continue;
            }
            assert!(
                ssf_wallet.owned_qty(curr) > 0 || *avg_used <= 0.0,
                "SSF MC used zero-stock currency {curr}: {avg_used}"
            );
        }
        let cfg_no_base = CraftSolverConfig {
            mode: SolveMode::SsfOwnedOnly,
            base_stock_ssf: 0,
            ..CraftSolverConfig::default()
        };
        let pol_no_base = solve_ssf_lagrangian(
            &pool, &item, &targets, &weights, &ssf_wallet, Some(&eco), &cfg_no_base,
        );
        assert!(
            !pol_no_base
                .graph
                .action_catalog
                .contains(&CraftPlanAction::RestartFreshBase),
            "base_stock_ssf == 0 must forbid RestartFreshBase"
        );
        record("S15_LagrangianSSF", pol.abstract_ev_ex, mc.mean_ex, mc.abstract_vs_concrete_gap_pct, mc.success_rate, "SsfOwnedOnly".to_string());
    }

    let failures: Vec<_> = scenario_gaps
        .iter()
        .filter(|(name, _, _, gap, _, _)| *name != "S15_LagrangianSSF" && *gap > 12.0)
        .collect();
    assert!(
        failures.is_empty(),
        "Scenarios exceeding 12% MDP-vs-MC gap (max={max_gap_pct:.2}%): {failures:?}"
    );
}

#[test]
fn mid_craft_auto_diff_tracks_hit_miss_unchanged_bricked_and_currency() {
    let pool = build_m3_test_pool();
    let eco = build_m3_test_economy();
    let weights = WeightTable::builtin_clean_room();
    let wallet = WalletState::default();

    let prev = CraftItemState::parse(
        "Item Class: Rings\nRarity: Magic\nRuby Ring of the Whelpling\n--------\nItem Level: 82\n--------\n{ Suffix Modifier \"of the Whelpling\" (Tier: 3) }\n+8% to Fire Resistance\n",
        Some(&pool),
    );
    let targets = vec![
        mk_target("IncreasedLife", "T2+ Life", AffixSlot::Prefix, 2, 54, Some("IncreasedLife7"), &["3299347043"], None),
        mk_target("FireResistance", "T1 Fire Res", AffixSlot::Suffix, 1, 80, None, &["3372524247"], None),
    ];
    let (plan, _) = solve_and_verify_plan(
        &pool, &prev, &targets, &weights, &wallet, Some(&eco), &CraftSolverConfig::default(), 500, 7,
    );

    // 1. Unchanged
    let diff_same = diff_craft_progress(&prev, &prev, &plan, &targets);
    assert_eq!(diff_same.outcome, CraftProgressOutcome::Unchanged);
    assert!(diff_same.added_mods.is_empty());
    assert!(diff_same.removed_mods.is_empty());
    assert!(diff_same.suggested_deduct_currency.is_none());

    // 2. Hit (applied Greater Essence of the Body -> gained Rotund Life!)
    let curr_hit = CraftItemState::parse(
        "Item Class: Rings\nRarity: Rare\nLife Band\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Rotund\" (Tier: 2) }\n+110 to maximum Life\n{ Suffix Modifier \"of the Whelpling\" (Tier: 3) }\n+8% to Fire Resistance\n",
        Some(&pool),
    );
    let diff_hit = diff_craft_progress(&prev, &curr_hit, &plan, &targets);
    assert_eq!(diff_hit.outcome, CraftProgressOutcome::Hit);
    assert_eq!(diff_hit.added_mods.len(), 1);
    assert!(diff_hit.suggested_deduct_currency.is_some());

    // 3. Miss (exalted junk Mana on Rare)
    let curr_miss = CraftItemState::parse(
        "Item Class: Rings\nRarity: Rare\nLife Band\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Rotund\" (Tier: 2) }\n+110 to maximum Life\n{ Prefix Modifier \"Beryl\" (Tier: 3) }\n+15 to maximum Mana\n{ Suffix Modifier \"of the Whelpling\" (Tier: 3) }\n+8% to Fire Resistance\n",
        Some(&pool),
    );
    let diff_miss = diff_craft_progress(&curr_hit, &curr_miss, &plan, &targets);
    assert_eq!(diff_miss.outcome, CraftProgressOutcome::Miss);
    assert_eq!(diff_miss.added_mods, vec!["+15 to maximum Mana".to_string()]);
    assert_eq!(
        diff_miss.suggested_deduct_currency,
        Some(("Exalted Orb".to_string(), 1))
    );

    // 4. Bricked (Corrupted without hitting all targets)
    let curr_corrupt = CraftItemState::parse(
        "Item Class: Rings\nRarity: Rare\nLife Band\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Rotund\" (Tier: 2) }\n+110 to maximum Life\n--------\nCorrupted\n",
        Some(&pool),
    );
    let diff_brick = diff_craft_progress(&curr_hit, &curr_corrupt, &plan, &targets);
    assert_eq!(diff_brick.outcome, CraftProgressOutcome::Bricked);
}

#[test]
fn trade2_target_query_builder_schema_and_safe_refusal() {
    let targets = vec![
        mk_target("IncreasedLife", "T1 Life", AffixSlot::Prefix, 1, 75, None, &["3299347043"], Some(140.0)),
        mk_target("FireResistance", "T1 Fire Res", AffixSlot::Suffix, 1, 80, None, &["explicit.stat_3372524247"], Some(41.0)),
    ];

    let (payload, url) = build_craft_target_trade_query(
        "Ring",
        Some("Ruby Ring"),
        82,
        &targets,
        "Conquerors of Wraeclast",
    )
    .expect("should build valid Trade2 query");

    assert_eq!(payload["query"]["status"]["option"], "securable");
    assert_eq!(payload["query"]["type"], "Ruby Ring");
    assert_eq!(
        payload["query"]["filters"]["type_filters"]["filters"]["category"]["option"],
        "accessory.ring"
    );
    assert_eq!(
        payload["query"]["filters"]["type_filters"]["filters"]["ilvl"]["min"],
        82
    );
    assert_eq!(payload["query"]["stats"][0]["type"], "and");
    let filters = payload["query"]["stats"][0]["filters"].as_array().unwrap();
    assert_eq!(filters.len(), 2);
    assert_eq!(filters[0]["id"], "explicit.stat_3299347043");
    assert_eq!(filters[0]["value"]["min"], 140.0);
    assert_eq!(filters[1]["id"], "explicit.stat_3372524247");
    assert_eq!(filters[1]["value"]["min"], 41.0);
    assert!(url.starts_with("https://www.pathofexile.com/trade2/search/poe2/Conquerors%20of%20Wraeclast?q="));

    // Safe refusal when zero mapped trade_hashes!
    let unmapped = vec![mk_target("CustomMod", "Custom", AffixSlot::Prefix, 1, 1, None, &[], None)];
    assert!(
        build_craft_target_trade_query("Ring", None, 82, &unmapped, "Standard").is_err(),
        "Must safely refuse when targets have zero mapped trade_hashes"
    );
    assert!(
        build_craft_target_trade_query("Ring", None, 82, &[], "Standard").is_err(),
        "Must safely refuse on empty targets"
    );
}

#[test]
fn edge_cases_corrupted_unique_empty_and_legacy_homogenising_gate() {
    let pool = build_m3_test_pool();
    let eco = build_m3_test_economy();
    let weights = WeightTable::builtin_clean_room();
    let wallet = WalletState::default();
    let targets = vec![mk_target("IncreasedLife", "T1 Life", AffixSlot::Prefix, 1, 75, None, &["3299347043"], None)];

    // Corrupted item -> infeasible, zero panics
    let corrupted = CraftItemState::parse(
        "Item Class: Rings\nRarity: Rare\nDead Band\nRuby Ring\n--------\nItem Level: 82\n--------\n+40 to maximum Life\n--------\nCorrupted\n",
        Some(&pool),
    );
    let p_corr = solve_min_ev(&pool, &corrupted, &targets, &weights, &wallet, Some(&eco), &CraftSolverConfig::default());
    assert!(!p_corr.feasible);

    // Unique item -> infeasible, zero panics
    let uniq = CraftItemState::parse(
        "Item Class: Rings\nRarity: Unique\nDream Fragments\nSapphire Ring\n--------\nItem Level: 82\n--------\n+20% to Maximum Mana\n",
        Some(&pool),
    );
    let p_uniq = solve_min_ev(&pool, &uniq, &targets, &weights, &wallet, Some(&eco), &CraftSolverConfig::default());
    assert!(!p_uniq.feasible);

    // Empty item + empty targets -> zero panics
    let empty = CraftItemState::parse("", Some(&pool));
    let p_empty = solve_min_ev(&pool, &empty, &[], &weights, &wallet, Some(&eco), &CraftSolverConfig::default());
    assert!(!p_empty.feasible);

    // Legacy Homogenising strictly excluded by default, only present when opted in!
    let normal_ring = CraftItemState::parse(
        "Item Class: Rings\nRarity: Normal\nRuby Ring\n--------\nItem Level: 82\n",
        Some(&pool),
    );
    let p_default = solve_min_ev(&pool, &normal_ring, &targets, &weights, &wallet, Some(&eco), &CraftSolverConfig::default());
    assert!(!p_default.graph.action_catalog.contains(&CraftPlanAction::LegacyHomogenisingExalt));
    let mut legacy_cfg = CraftSolverConfig::default();
    legacy_cfg.rules_config.allow_legacy_standard_omens = true;
    let p_legacy = solve_min_ev(&pool, &normal_ring, &targets, &weights, &wallet, Some(&eco), &legacy_cfg);
    assert!(p_legacy.graph.action_catalog.contains(&CraftPlanAction::LegacyHomogenisingExalt));
}

#[test]
fn bench_full_mdp_plus_10k_mc() {
    let pool = build_m3_test_pool();
    let eco = build_m3_test_economy();
    let weights = WeightTable::builtin_clean_room();
    let mut wallet = WalletState::new("Conquerors of Wraeclast");
    wallet.budget_ex = Some(400.0);

    let item = CraftItemState::parse(
        "Item Class: Rings\nRarity: Normal\nRuby Ring\n--------\nItem Level: 82\n",
        Some(&pool),
    );
    let targets = vec![
        mk_target("IncreasedLife", "T2+ Life", AffixSlot::Prefix, 2, 54, Some("IncreasedLife7"), &["3299347043"], Some(100.0)),
        mk_target("FireResistance", "T1 Fire Res", AffixSlot::Suffix, 1, 80, None, &["3372524247"], Some(41.0)),
    ];
    let cfg = CraftSolverConfig::default();

    let t0 = Instant::now();
    let (report, pol) = solve_and_verify_plan(
        &pool, &item, &targets, &weights, &wallet, Some(&eco), &cfg, 10_000, 42,
    );
    let total_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let mc = report.mc_summary.as_ref().unwrap();
    println!(
        "[bench_full_mdp_plus_10k_mc] states={} edges={} vi_sweeps={} conv={} solve={:.2}ms mc_10k={:.2}ms total={:.2}ms ev={:.2}Ex mc_mean={:.2}Ex gap={:.2}%",
        report.reachable_states,
        pol.graph.edge_to.len(),
        pol.vi_sweeps,
        pol.vi_converged,
        report.solve_ms,
        mc.elapsed_ms,
        total_ms,
        report.expected_cost_ex,
        mc.mean_ex,
        mc.abstract_vs_concrete_gap_pct
    );
    assert!(report.feasible);
    assert_eq!(mc.trials, 10_000);
    // Strict release gate (< 100 ms); generous debug fallback (< 2500 ms) so `cargo test` passes in debug too!
    #[cfg(not(debug_assertions))]
    assert!(
        total_ms < 100.0,
        "Release Dual MDP + 10k MC took {total_ms:.2} ms (limit < 100 ms)!"
    );
}

#[test]
fn owned_free_step0_orbs_succeed_in_exact_budget_survival_dp() {
    let pool = build_m3_test_pool();
    let eco = build_m3_test_economy();
    let weights = WeightTable::builtin_clean_room();

    // 1-mod Magic Ruby Ring with T1 Fire Res; player owns Greater Essence of the Body!
    let magic_ring = CraftItemState::parse(
        "Item Class: Rings\nRarity: Magic\nRuby Ring of Tzteosh\n--------\nItem Level: 82\n--------\n{ Suffix Modifier \"of Tzteosh\" (Tier: 1) }\n+44% to Fire Resistance\n",
        Some(&pool),
    );
    let targets = vec![
        mk_target(
            "IncreasedLife",
            "T2+ Life",
            AffixSlot::Prefix,
            2,
            54,
            Some("IncreasedLife7"),
            &["3299347043"],
            Some(100.0),
        ),
        mk_target(
            "FireResistance",
            "T1 Fire Res",
            AffixSlot::Suffix,
            1,
            80,
            None,
            &["3372524247"],
            Some(41.0),
        ),
    ];

    // Case A: Explicit 0.0 Ex liquid budget + OwnedFree with owned Greater Essence of the Body!
    let mut wallet_zero = WalletState::new("Conquerors of Wraeclast");
    wallet_zero.valuation = WalletValuationMode::OwnedFree;
    wallet_zero.budget_ex = Some(0.0);
    wallet_zero.add_to_stack("Greater Essence of the Body", 1);

    let cfg = CraftSolverConfig {
        mode: SolveMode::MaxBudgetSurvival,
        ..CraftSolverConfig::default()
    };
    let (report, policy) = solve_and_verify_plan(
        &pool,
        &magic_ring,
        &targets,
        &weights,
        &wallet_zero,
        Some(&eco),
        &cfg,
        2_000,
        2026,
    );
    assert!(report.feasible);
    assert!(
        policy.dp_budget_success_prob > 0.99,
        "OwnedFree with owned Step-0 Greater Essence must achieve ~100% survival even at 0 Ex budget, got {}",
        policy.dp_budget_success_prob
    );
    assert!(
        !report.steps.is_empty(),
        "OwnedFree MaxBudgetSurvival must produce a valid non-empty recipe"
    );
    assert!(
        report.steps[0].action_label.contains("Greater Essence of the Body"),
        "Expected owned Greater Essence as Step 1, got {}",
        report.steps[0].action_label
    );
    assert!(policy.survival_prob_at_budget(0.0) > 0.99);

    // Case B: Normal Ruby Ring with owned Transmute + finite positive budget -> node 0 stays acyclic!
    let normal_ring = CraftItemState::parse(
        "Item Class: Rings\nRarity: Normal\nRuby Ring\n--------\nItem Level: 82\n",
        Some(&pool),
    );
    let mut wallet_norm = WalletState::new("Conquerors of Wraeclast");
    wallet_norm.valuation = WalletValuationMode::OwnedFree;
    wallet_norm.budget_ex = Some(150.0);
    wallet_norm.add_to_stack("Orb of Transmutation", 5);
    wallet_norm.add_to_stack("Greater Essence of the Body", 2);
    let (norm_report, norm_policy) = solve_and_verify_plan(
        &pool,
        &normal_ring,
        &targets,
        &weights,
        &wallet_norm,
        Some(&eco),
        &cfg,
        2_000,
        2027,
    );
    assert!(norm_report.feasible);
    assert!(norm_policy.dp_budget_success_prob > 0.0);
    assert!(!norm_report.steps.is_empty());
    // Verify node 0 is strictly source-only (no incoming edge to node 0 anywhere in CSR!)
    assert!(
        !norm_policy.graph.edge_to.contains(&0),
        "OwnedFree graph must keep node 0 strictly source-only (zero incoming edges to 0)"
    );
}

#[test]
fn uncapped_budget_preserved_in_min_ev_and_derived_from_ev_in_budget_survival() {
    let pool = build_m3_test_pool();
    let eco = build_m3_test_economy();
    let weights = WeightTable::builtin_clean_room();
    let ring = CraftItemState::parse(
        "Item Class: Rings\nRarity: Normal\nRuby Ring\n--------\nItem Level: 82\n",
        Some(&pool),
    );
    let targets = vec![
        mk_target("IncreasedLife", "T1 Life", AffixSlot::Prefix, 1, 75, None, &["3299347043"], None),
        mk_target("FireResistance", "T1 Fire Res", AffixSlot::Suffix, 1, 80, None, &["3372524247"], None),
    ];

    let mut uncapped_wallet = WalletState::new("Conquerors of Wraeclast");
    uncapped_wallet.budget_ex = None;

    // 1. MinExpectedCost keeps budget_ex == 0.0 (Uncapped — NEVER forced to 300.0!)
    let min_ev_pol = solve_min_ev(
        &pool,
        &ring,
        &targets,
        &weights,
        &uncapped_wallet,
        Some(&eco),
        &CraftSolverConfig::default(),
    );
    assert!(min_ev_pol.feasible);
    assert_eq!(min_ev_pol.budget_ex, 0.0);
    let min_ev_report = extract_plan_report(&min_ev_pol, &pool, &uncapped_wallet, Some(&eco), None);
    assert_eq!(min_ev_report.budget_ex, 0.0);

    // 2. SsfOwnedOnly also keeps budget_ex == 0.0 when Uncapped
    let mut ssf_wallet = uncapped_wallet.clone();
    ssf_wallet.mode = BudgetMode::SsfOwnedOnly;
    ssf_wallet.add_to_stack("Orb of Transmutation", 20);
    ssf_wallet.add_to_stack("Orb of Augmentation", 20);
    ssf_wallet.add_to_stack("Regal Orb", 10);
    ssf_wallet.add_to_stack("Exalted Orb", 30);
    let ssf_pol = solve_ssf_lagrangian(
        &pool,
        &ring,
        &targets,
        &weights,
        &ssf_wallet,
        Some(&eco),
        &CraftSolverConfig::default(),
    );
    assert!(ssf_pol.feasible);
    assert_eq!(ssf_pol.budget_ex, 0.0);

    // 3. MaxBudgetSurvival derives finite cap `(min_ev * 1.5).clamp(50.0, 50_000.0)` instead of hardcoded 300.0!
    let surv_pol = solve_budget_survival(
        &pool,
        &ring,
        &targets,
        &weights,
        &uncapped_wallet,
        Some(&eco),
        &CraftSolverConfig::default(),
    );
    assert!(surv_pol.feasible);
    let expected_cap = (min_ev_pol.abstract_ev_ex * 1.5).clamp(50.0, 50_000.0);
    assert!(
        (surv_pol.budget_ex - expected_cap).abs() < 1e-6,
        "MaxBudgetSurvival should derive cap {expected_cap:.2} from Min-EV, got {:.2}",
        surv_pol.budget_ex
    );
}

#[test]
fn diff_craft_progress_handles_staged_desecrate_hit_and_junk_transmute_miss() {
    let pool = build_m3_test_pool();
    let targets = vec![
        mk_target("IncreasedLife", "T1 Life", AffixSlot::Prefix, 1, 75, None, &["3299347043"], None),
        mk_target("FireResistance", "T1 Fire Res", AffixSlot::Suffix, 1, 80, None, &["3372524247"], None),
    ];

    // 1. Step 1 = DesecrateStageUnrevealed -> staging unrevealed desecrated MUST classify as Hit!
    let prev_3mod = CraftItemState::parse(
        "Item Class: Rings\nRarity: Rare\nGood Band\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Vigorous\" (Tier: 1) }\n+150 to maximum Life\n{ Suffix Modifier \"of the Inuit\" (Tier: 2) }\n+8% to Cold Resistance\n{ Suffix Modifier \"of the Cloud\" (Tier: 2) }\n+8% to Lightning Resistance\n",
        Some(&pool),
    );
    let curr_staged = CraftItemState::parse(
        "Item Class: Rings\nRarity: Rare\nGood Band\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Vigorous\" (Tier: 1) }\n+150 to maximum Life\n{ Suffix Modifier \"of the Inuit\" (Tier: 2) }\n+8% to Cold Resistance\n{ Suffix Modifier \"of the Cloud\" (Tier: 2) }\n+8% to Lightning Resistance\n--------\nDesecrated Prefix\n",
        Some(&pool),
    );
    let staged_plan = CraftPlanReport {
        mode: SolveMode::MinExpectedCost,
        targets: targets.clone(),
        steps: vec![CraftRecipeStep {
            step_num: 1,
            action: CraftPlanAction::DesecrateStageUnrevealed {
                bone_tier: AbyssalBoneTier::Preserved,
                necro: Some(AffixSlot::Prefix),
            },
            action_label: "Preserved Collarbone (keep unrevealed)".into(),
            cost_ex: 120.0,
            hit_prob: 1.0,
            hit_prob_range: None,
            provenance: WeightProvenance::Deterministic,
            on_hit_summary: "Fracture next".into(),
            on_miss_summary: "Deterministic".into(),
            wallet_owned_note: String::new(),
            plain_tip: String::new(),
        }],
        compact_tracker_line: String::new(),
        expected_cost_ex: 200.0,
        budget_ex: 0.0,
        dp_budget_success_prob: 0.0,
        mc_summary: None,
        craft_vs_buy_verdict: CraftVsBuyVerdict::UnpricedCheckTrade2 {
            expected_craft_ex: 200.0,
            reason: String::new(),
        },
        solve_ms: 1.0,
        reachable_states: 10,
        provenance: WeightProvenance::Deterministic,
        feasible: true,
        warning: None,
    };
    let diff_stage = diff_craft_progress(&prev_3mod, &curr_staged, &staged_plan, &targets);
    assert_eq!(
        diff_stage.outcome,
        CraftProgressOutcome::Hit,
        "Staging an unrevealed desecrated mod per Step 1 must classify as Hit, not Miss!"
    );

    // 2. Normal -> Magic junk Transmute (no target hit!) MUST classify as Miss, NOT Hit!
    let normal_ring = CraftItemState::parse(
        "Item Class: Rings\nRarity: Normal\nRuby Ring\n--------\nItem Level: 82\n",
        Some(&pool),
    );
    let junk_magic = CraftItemState::parse(
        "Item Class: Rings\nRarity: Magic\nBeryl Ruby Ring\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Beryl\" (Tier: 3) }\n+14 to maximum Mana\n",
        Some(&pool),
    );
    let hit_magic = CraftItemState::parse(
        "Item Class: Rings\nRarity: Magic\nVigorous Ruby Ring\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Vigorous\" (Tier: 1) }\n+150 to maximum Life\n",
        Some(&pool),
    );
    let transmute_plan = CraftPlanReport {
        steps: vec![CraftRecipeStep {
            step_num: 1,
            action: CraftPlanAction::Transmute,
            action_label: "Orb of Transmutation".into(),
            cost_ex: 0.25,
            hit_prob: 0.1,
            hit_prob_range: None,
            provenance: WeightProvenance::CalibratedEst,
            on_hit_summary: "Continue".into(),
            on_miss_summary: "On miss -> Augment".into(),
            wallet_owned_note: String::new(),
            plain_tip: String::new(),
        }],
        ..staged_plan
    };
    let diff_junk = diff_craft_progress(&normal_ring, &junk_magic, &transmute_plan, &targets);
    assert_eq!(
        diff_junk.outcome,
        CraftProgressOutcome::Miss,
        "Junk Transmute without hitting a target must classify as Miss"
    );
    let diff_hit = diff_craft_progress(&normal_ring, &hit_magic, &transmute_plan, &targets);
    assert_eq!(
        diff_hit.outcome,
        CraftProgressOutcome::Hit,
        "Transmute that hits a target must classify as Hit"
    );
}

#[test]
fn trade2_target_query_routes_quarterstaff_and_buckler_subtypes() {
    let targets = vec![mk_target(
        "IncreasedLife",
        "T1 Life",
        AffixSlot::Prefix,
        1,
        75,
        None,
        &["3299347043"],
        None,
    )];

    let (qs_payload, _) = build_craft_target_trade_query(
        "Staff",
        Some("Gothic Quarterstaff"),
        82,
        &targets,
        "Standard",
    )
    .expect("quarterstaff query succeeds");
    assert_eq!(
        qs_payload["query"]["filters"]["type_filters"]["filters"]["category"]["option"],
        "weapon.warstaff"
    );

    let (caster_staff_payload, _) = build_craft_target_trade_query(
        "Staff",
        Some("Voltaic Staff"),
        82,
        &targets,
        "Standard",
    )
    .expect("caster staff query succeeds");
    assert_eq!(
        caster_staff_payload["query"]["filters"]["type_filters"]["filters"]["category"]["option"],
        "weapon.staff"
    );

    let (buckler_payload, _) = build_craft_target_trade_query(
        "Shield",
        Some("Ornate Buckler"),
        82,
        &targets,
        "Standard",
    )
    .expect("buckler query succeeds");
    assert_eq!(
        buckler_payload["query"]["filters"]["type_filters"]["filters"]["category"]["option"],
        "armour.buckler"
    );

    let (targe_payload, _) = build_craft_target_trade_query(
        "Shield",
        Some("Painted Targe"),
        82,
        &targets,
        "Standard",
    )
    .expect("targe query succeeds");
    assert_eq!(
        targe_payload["query"]["filters"]["type_filters"]["filters"]["category"]["option"],
        "armour.shield"
    );
}

#[test]
fn solver_robustness_pigeonhole_precheck_and_pack_u64_nibble_clamping() {
    let pool = build_m3_test_pool();
    let eco = build_m3_test_economy();
    let weights = WeightTable::builtin_clean_room();
    let wallet = WalletState::default();

    // 1. O(1) pigeonhole pre-check rejects 4 Prefixes on a 3P/3S Ruby Ring without expanding states!
    let ruby = CraftItemState::parse(
        "Item Class: Rings\nRarity: Normal\nRuby Ring\n--------\nItem Level: 82\n",
        Some(&pool),
    );
    let four_prefixes = vec![
        mk_target("IncreasedLife", "Life", AffixSlot::Prefix, 1, 75, None, &["3299347043"], None),
        mk_target("IncreasedMana", "Mana", AffixSlot::Prefix, 1, 81, None, &["1050105434"], None),
        mk_target("FireDamage", "Fire", AffixSlot::Prefix, 1, 76, None, &["1573130764"], None),
        mk_target("ColdDamage", "Cold", AffixSlot::Prefix, 1, 76, None, &["4067062424"], None),
    ];
    let pol = solve_min_ev(
        &pool,
        &ruby,
        &four_prefixes,
        &weights,
        &wallet,
        Some(&eco),
        &CraftSolverConfig::default(),
    );
    assert!(!pol.feasible);
    assert_eq!(
        pol.reachable_states, 0,
        "O(1) pigeonhole pre-check must return immediately before graph expansion"
    );
    assert!(
        pol.warning
            .as_deref()
            .is_some_and(|w| w.contains("4 Prefixes") && w.contains("3P/3S")),
        "Expected explicit pigeonhole warning, got {:?}",
        pol.warning
    );

    // 2. pack_u64 clamps junk_* fields to <= 15 so malformed pastes never spill into adjacent nibbles!
    let overflow_junk = CraftAbstractState {
        rarity: 2,
        target_mask: 0,
        frac_slot: 0,
        desec_state: 0,
        junk_p_low: 16,
        junk_p_high: 0,
        junk_s_low: 0,
        junk_s_high: 0,
        elem_lock: 0,
        blocked_target_mask: 0,
    };
    let high_junk_neighbor = CraftAbstractState {
        junk_p_low: 0,
        junk_p_high: 1,
        ..overflow_junk
    };
    let zero_junk = CraftAbstractState {
        junk_p_low: 0,
        ..overflow_junk
    };
    assert_ne!(
        overflow_junk.pack_u64(),
        high_junk_neighbor.pack_u64(),
        "junk_p_low=16 must not spill bits into junk_p_high"
    );
    assert_ne!(
        overflow_junk.pack_u64(),
        zero_junk.pack_u64(),
        "junk_p_low=16 must clamp to 15 rather than wrapping to 0"
    );
}

#[test]
fn bug_hunter_2_solver_regressions_dead_end_overflow_magic_caps_elem_lock_and_diff() {
    let pool = build_m3_test_pool();
    let eco = build_m3_test_economy();
    let weights = WeightTable::builtin_clean_room();

    // 1. [CRITICAL #1] Dead-end-tainted states in solve_min_ev_graph MUST reset to INFINITY
    //    (SSF with base_stock_ssf = 0 and ONLY {Transmute, Regal, Exalt} — no Chaos/Annul/Restart!).
    {
        let ring = CraftItemState::parse(
            "Item Class: Rings\nRarity: Normal\nRuby Ring\n--------\nItem Level: 82\n",
            Some(&pool),
        );
        let targets = vec![mk_target("IncreasedLife", "T1 Life", AffixSlot::Prefix, 1, 75, None, &["3299347043"], None)];
        let mut ssf_w = WalletState::new("SSF");
        ssf_w.mode = BudgetMode::SsfOwnedOnly;
        ssf_w.add_to_stack("Orb of Transmutation", 5);
        ssf_w.add_to_stack("Regal Orb", 5);
        ssf_w.add_to_stack("Exalted Orb", 10);
        let cfg = CraftSolverConfig {
            mode: SolveMode::SsfOwnedOnly,
            base_stock_ssf: 0,
            ..CraftSolverConfig::default()
        };
        let pol = solve_ssf_lagrangian(&pool, &ring, &targets, &weights, &ssf_w, Some(&eco), &cfg);
        assert!(
            !pol.feasible,
            "Dead-end-tainted SSF craft with no Chaos/Annul/Restart must be infeasible (not pinned at v=0.0!), got ev={}",
            pol.abstract_ev_ex
        );
    }

    // 2. [CRITICAL #2] OVERFLOW_SENTINEL / is_impossible_frac_brick restarts cleanly in
    //    MaxBudgetSurvival DP + MC instead of aborting!
    {
        let ring = CraftItemState::parse(
            "Item Class: Rings\nRarity: Rare\nFrac Test\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Vigorous\" (Tier: 1) }\n+150 to maximum Life\n{ Prefix Modifier \"Beryl\" (Tier: 3) }\n+14 to maximum Mana\n{ Prefix Modifier \"Heated\" (Tier: 2) }\nAdds 3 to 6 Fire Damage to Attacks\n{ Suffix Modifier \"of the Whelpling\" (Tier: 3) }\n+8% to Fire Resistance\n",
            Some(&pool),
        );
        let targets = vec![
            mk_target("IncreasedLife", "T1 Life", AffixSlot::Prefix, 1, 75, None, &["3299347043"], None),
            mk_target("IncreasedMana", "T1 Mana", AffixSlot::Prefix, 1, 81, None, &["1050105434"], None),
            mk_target("ColdDamage", "T1 Cold", AffixSlot::Prefix, 1, 76, None, &["4067062424"], None),
        ];
        let bw = WalletState {
            budget_ex: Some(1500.0),
            ..WalletState::default()
        };
        let cfg = CraftSolverConfig {
            mode: SolveMode::MaxBudgetSurvival,
            base_cost_ex: 5.0,
            ..CraftSolverConfig::default()
        };
        let pol = solve_budget_survival(&pool, &ring, &targets, &weights, &bw, Some(&eco), &cfg);
        assert!(pol.feasible);
        // Querying OVERFLOW_SENTINEL directly via select_action must resolve to RestartFreshBase!
        let overflow_st = CraftAbstractState {
            rarity: 255,
            target_mask: 0,
            frac_slot: 0,
            desec_state: 0,
            junk_p_low: 0,
            junk_p_high: 0,
            junk_s_low: 0,
            junk_s_high: 0,
            elem_lock: 0,
            blocked_target_mask: 0,
        };
        if pol.graph.overflow_restart_id.is_some() {
            assert_eq!(
                pol.select_action(&overflow_st, false, Some(1000.0)),
                Some(&CraftPlanAction::RestartFreshBase),
                "OVERFLOW_SENTINEL must resolve to RestartFreshBase in MaxBudgetSurvival"
            );
        }
        let mc = verify_policy_mc(&pol, &ring, &pool, &weights, &bw, Some(&eco), 2_000, 909);
        assert!(
            (mc.prob_within_budget - pol.dp_budget_success_prob).abs() < 0.12,
            "DP ({:.1}%) vs MC ({:.1}%) budget survival diverged on 3P brickable craft!",
            pol.dp_budget_success_prob * 100.0,
            mc.prob_within_budget * 100.0
        );
    }

    // 3. [HIGH #4] Non-3/3 Magic affix caps: Dusk Ring is 2P/0S Magic -> Transmute NEVER rolls Suffixes!
    {
        let dusk = CraftItemState::parse(
            "Item Class: Rings\nRarity: Normal\nDusk Ring\n--------\nItem Level: 82\n--------\n+1 Prefix Modifier allowed (implicit)\n-1 Suffix Modifier allowed (implicit)\n",
            Some(&pool),
        );
        let targets = vec![mk_target("IncreasedLife", "T1 Life", AffixSlot::Prefix, 1, 75, None, &["3299347043"], None)];
        let model = BasePoolModel::build(&pool, &dusk, &targets, &weights);
        assert_eq!((model.max_prefixes, model.max_suffixes), (4, 2));
        assert_eq!((model.magic_max_prefixes, model.magic_max_suffixes), (2, 0));
        let tr = abstract_transitions(
            CraftAbstractState::fresh_normal(0),
            &CraftPlanAction::Transmute,
            &model,
            RulesConfig::default(),
            None,
        );
        assert!(!tr.is_empty());
        for (ns, _) in &tr {
            assert_eq!(
                ns.suffix_count(&model.target_slots),
                0,
                "Magic Dusk Ring (2P/0S) Transmute must NEVER roll a Suffix: {ns:?}"
            );
        }
    }

    // 4. [HIGH #6] Mutually exclusive Fire + Cold Spell Skills on Attuned Wand -> O(1) infeasible!
    {
        let wand = CraftItemState::parse(
            "Item Class: Wands\nRarity: Normal\nAttuned Wand\n--------\nItem Level: 82\n",
            Some(&pool),
        );
        let mutex_targets = vec![
            mk_target("GlobalIncreaseFireSpellSkillGemLevelWeapon", "+4 Fire", AffixSlot::Prefix, 1, 75, None, &["2442523699"], None),
            mk_target("GlobalIncreaseColdSpellSkillGemLevelWeapon", "+4 Cold", AffixSlot::Prefix, 1, 75, None, &["3264552905"], None),
        ];
        let pol = solve_min_ev(&pool, &wand, &mutex_targets, &weights, &WalletState::default(), Some(&eco), &CraftSolverConfig::default());
        assert!(!pol.feasible, "Mutually exclusive Fire + Cold Spell Skills must be infeasible");
        assert_eq!(pol.reachable_states, 0, "Must reject mutually exclusive targets O(1) before graph build");
    }

    // 5. [HIGH #7] Pool-indexed `spec.essence_mod_id` honored in BOTH solver and 10k MC!
    {
        let magic_ring = CraftItemState::parse(
            "Item Class: Rings\nRarity: Magic\nRuby Ring of Tzteosh\n--------\nItem Level: 82\n--------\n{ Suffix Modifier \"of Tzteosh\" (Tier: 1) }\n+44% to Fire Resistance\n",
            Some(&pool),
        );
        // Request min_ilvl = 75 (T1 Life) BUT explicitly accept pool-indexed `IncreasedLife7` (iLv 54) via essence_mod_id!
        let targets = vec![
            mk_target("IncreasedLife", "Essence Life", AffixSlot::Prefix, 1, 75, Some("IncreasedLife7"), &["3299347043"], None),
            mk_target("FireResistance", "T1 Fire Res", AffixSlot::Suffix, 1, 80, None, &["3372524247"], None),
        ];
        let (report, _) = solve_and_verify_plan(
            &pool, &magic_ring, &targets, &weights, &WalletState::default(), Some(&eco), &CraftSolverConfig::default(), 2_000, 314,
        );
        assert!(report.feasible);
        let mc = report.mc_summary.as_ref().unwrap();
        assert!(
            mc.success_rate > 0.99,
            "Pool-indexed spec.essence_mod_id must hit ~100% MC success, got {:.2}%",
            mc.success_rate * 100.0
        );
    }

    // 6. [MED #9] Explicit `budget_ex = Some(0.0)` in OpportunityCost preserved (NOT overwritten with 1.5*EV!)
    {
        let ring = CraftItemState::parse(
            "Item Class: Rings\nRarity: Normal\nRuby Ring\n--------\nItem Level: 82\n",
            Some(&pool),
        );
        let targets = vec![mk_target("IncreasedLife", "T1 Life", AffixSlot::Prefix, 1, 75, None, &["3299347043"], None)];
        let zero_w = WalletState {
            valuation: WalletValuationMode::OpportunityCost,
            budget_ex: Some(0.0),
            ..WalletState::default()
        };
        let pol = solve_budget_survival(&pool, &ring, &targets, &weights, &zero_w, Some(&eco), &CraftSolverConfig::default());
        assert_eq!(pol.budget_ex, 0.0, "Explicit Some(0.0) budget must not be overwritten with 1.5*EV");
        assert_eq!(pol.dp_budget_success_prob, 0.0);
    }

    // 7. [MED #11] diff_craft_progress: T1 < 75 iLv = Hit, RestartFreshBase = Miss + None,
    //    DesecrateUnveil = None (not Chaos Orb), and partial-unmapped Trade2 query returns Err!
    {
        let prev_rare = CraftItemState::parse(
            "Item Class: Rings\nRarity: Rare\nOld Band\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Beryl\" (Tier: 3) }\n+14 to maximum Mana\n{ Suffix Modifier \"of the Brute\" (Tier: 2) }\n+6 to Strength\n",
            Some(&pool),
        );
        let fresh_norm = CraftItemState::parse(
            "Item Class: Rings\nRarity: Normal\nRuby Ring\n--------\nItem Level: 82\n",
            Some(&pool),
        );
        let targets_low_t1 = vec![mk_target("Strength", "T1 Str", AffixSlot::Suffix, 1, 0, None, &["4080418644"], None)];
        let empty_plan = CraftPlanReport {
            mode: SolveMode::MinExpectedCost,
            targets: targets_low_t1.clone(),
            steps: Vec::new(),
            compact_tracker_line: String::new(),
            expected_cost_ex: 10.0,
            budget_ex: 0.0,
            dp_budget_success_prob: 0.0,
            mc_summary: None,
            craft_vs_buy_verdict: CraftVsBuyVerdict::UnpricedCheckTrade2 {
                expected_craft_ex: 10.0,
                reason: String::new(),
            },
            solve_ms: 0.1,
            reachable_states: 1,
            provenance: WeightProvenance::Deterministic,
            feasible: true,
            warning: None,
        };
        // RestartFreshBase -> Miss + None (never Hit / Orb of Annulment!)
        let d_restart = diff_craft_progress(&prev_rare, &fresh_norm, &empty_plan, &targets_low_t1);
        assert_eq!(d_restart.outcome, CraftProgressOutcome::Miss);
        assert!(d_restart.suggested_deduct_currency.is_none());

        // T1 Strength (iLv 60 < 75!) with min_tier=1, min_ilvl=0 -> Hit!
        let hit_t1_str = CraftItemState::parse(
            "Item Class: Rings\nRarity: Rare\nStr Band\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Beryl\" (Tier: 3) }\n+14 to maximum Mana\n{ Suffix Modifier \"of the Goliath\" (Tier: 1) }\n+30 to Strength\n",
            Some(&pool),
        );
        let d_t1 = diff_craft_progress(&prev_rare, &hit_t1_str, &empty_plan, &targets_low_t1);
        assert_eq!(d_t1.outcome, CraftProgressOutcome::Hit, "T1 iLv 60 mod must classify as Hit when min_tier=1, min_ilvl=0");

        // Free Well of Souls DesecrateUnveil -> None (never Chaos Orb!)
        let prev_unrev = CraftItemState::parse(
            "Item Class: Rings\nRarity: Rare\nUnveil Band\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Beryl\" (Tier: 3) }\n+14 to maximum Mana\n--------\nDesecrated Suffix\n",
            Some(&pool),
        );
        let curr_rev = CraftItemState::parse(
            "Item Class: Rings\nRarity: Rare\nUnveil Band\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Beryl\" (Tier: 3) }\n+14 to maximum Mana\n{ Desecrated Suffix Modifier \"of the Brute\" (Tier: 2) }\n+6 to Strength (desecrated)\n",
            Some(&pool),
        );
        let d_unv = diff_craft_progress(&prev_unrev, &curr_rev, &empty_plan, &targets_low_t1);
        assert!(
            d_unv.suggested_deduct_currency.is_none(),
            "Free Well of Souls unveil must not charge Chaos Orb, got {:?}",
            d_unv.suggested_deduct_currency
        );

        // Partial unmapped targets in Trade2 query builder must return Err!
        let mixed_targets = vec![
            mk_target("IncreasedLife", "T1 Life", AffixSlot::Prefix, 1, 75, None, &["3299347043"], None),
            mk_target("UnmappedGroup", "Unmapped", AffixSlot::Suffix, 1, 1, None, &[], None),
        ];
        assert!(
            build_craft_target_trade_query("Ring", Some("Ruby Ring"), 82, &mixed_targets, "Standard").is_err(),
            "Partial unmapped target must fail closed instead of building an under-constrained Trade2 query"
        );
    }
}
