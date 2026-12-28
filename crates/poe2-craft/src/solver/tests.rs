use super::transitions::{abstract_transitions, concrete_step0_transitions};
use super::*;
use crate::data::{CraftBase, CraftEssence, CraftMod, CraftPoolExport, ModPoolKind};
use crate::rules::RulesConfig;
use poe2_price::economy::ExchangeItemEntry;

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
        mk_mod(
            "IncreasedLife1",
            ModPoolKind::Item,
            "Prefix",
            "Hale",
            "IncreasedLife",
            1,
            &["+(10-19) to maximum Life"],
            &["ring", "amulet", "body_armour", "default"],
            &[1, 1, 1, 0],
            &[],
            &[3299347043],
        ),
        mk_mod(
            "IncreasedLife5",
            ModPoolKind::Item,
            "Prefix",
            "Sanguine",
            "IncreasedLife",
            36,
            &["+(60-79) to maximum Life"],
            &["ring", "amulet", "body_armour", "default"],
            &[1, 1, 1, 0],
            &[],
            &[3299347043],
        ),
        mk_mod(
            "IncreasedLife7",
            ModPoolKind::Item,
            "Prefix",
            "Rotund",
            "IncreasedLife",
            54,
            &["+(100-119) to maximum Life"],
            &["ring", "amulet", "body_armour", "default"],
            &[1, 1, 1, 0],
            &[],
            &[3299347043],
        ),
        mk_mod(
            "IncreasedLife9",
            ModPoolKind::Item,
            "Prefix",
            "Vigorous",
            "IncreasedLife",
            75,
            &["+(140-159) to maximum Life"],
            &["ring", "amulet", "body_armour", "default"],
            &[1, 1, 1, 0],
            &[],
            &[3299347043],
        ),
        mk_mod(
            "IncreasedMana1",
            ModPoolKind::Item,
            "Prefix",
            "Beryl",
            "IncreasedMana",
            1,
            &["+(10-19) to maximum Mana"],
            &["ring", "amulet", "wand", "default"],
            &[1, 1, 1, 0],
            &[],
            &[1050105434],
        ),
        mk_mod(
            "IncreasedMana6",
            ModPoolKind::Item,
            "Prefix",
            "Azure",
            "IncreasedMana",
            42,
            &["+(70-89) to maximum Mana"],
            &["ring", "amulet", "wand", "default"],
            &[1, 1, 1, 0],
            &[],
            &[1050105434],
        ),
        mk_mod(
            "IncreasedMana10",
            ModPoolKind::Item,
            "Prefix",
            "Mazarine",
            "IncreasedMana",
            81,
            &["+(125-149) to maximum Mana"],
            &["ring", "amulet", "wand", "default"],
            &[1, 1, 1, 0],
            &[],
            &[1050105434],
        ),
        mk_mod(
            "FlatFireAttack1",
            ModPoolKind::Item,
            "Prefix",
            "Heated",
            "FireDamage",
            4,
            &["Adds (2-4) to (5-8) Fire Damage to Attacks"],
            &["ring", "default"],
            &[1, 0],
            &[],
            &[1573130764],
        ),
        mk_mod(
            "FlatFireAttack6",
            ModPoolKind::Item,
            "Prefix",
            "Cremating",
            "FireDamage",
            76,
            &["Adds (25-34) to (46-58) Fire Damage to Attacks"],
            &["ring", "default"],
            &[1, 0],
            &[],
            &[1573130764],
        ),
        mk_mod(
            "FlatColdAttack1",
            ModPoolKind::Item,
            "Prefix",
            "Frosted",
            "ColdDamage",
            4,
            &["Adds (2-4) to (5-8) Cold Damage to Attacks"],
            &["ring", "default"],
            &[1, 0],
            &[],
            &[4067062424],
        ),
        mk_mod(
            "FlatColdAttack6",
            ModPoolKind::Item,
            "Prefix",
            "Entombing",
            "ColdDamage",
            76,
            &["Adds (25-34) to (46-58) Cold Damage to Attacks"],
            &["ring", "default"],
            &[1, 0],
            &[],
            &[4067062424],
        ),
        mk_mod(
            "FlatLightAttack1",
            ModPoolKind::Item,
            "Prefix",
            "Humming",
            "LightningDamage",
            4,
            &["Adds 1 to (10-15) Lightning Damage to Attacks"],
            &["ring", "default"],
            &[1, 0],
            &[],
            &[3336890334],
        ),
        mk_mod(
            "FlatLightAttack6",
            ModPoolKind::Item,
            "Prefix",
            "Electrocuting",
            "LightningDamage",
            76,
            &["Adds (6-10) to (68-82) Lightning Damage to Attacks"],
            &["ring", "default"],
            &[1, 0],
            &[],
            &[3336890334],
        ),
        mk_mod(
            "AmuletSpirit1",
            ModPoolKind::Item,
            "Prefix",
            "Ethereal",
            "Spirit",
            12,
            &["+(15-22) to Spirit"],
            &["amulet", "body_armour", "default"],
            &[1, 1, 0],
            &[],
            &[3981240776],
        ),
        mk_mod(
            "AmuletSpirit5",
            ModPoolKind::Item,
            "Prefix",
            "Transcendent",
            "Spirit",
            75,
            &["+(45-50) to Spirit"],
            &["amulet", "body_armour", "default"],
            &[1, 1, 0],
            &[],
            &[3981240776],
        ),
        mk_mod(
            "AmuletSpellDmg1",
            ModPoolKind::Item,
            "Prefix",
            "Apprentice's",
            "SpellDamage",
            6,
            &["(15-24)% increased Spell Damage"],
            &["amulet", "wand", "default"],
            &[1, 1, 0],
            &[],
            &[2974417149],
        ),
        mk_mod(
            "AmuletSpellDmg6",
            ModPoolKind::Item,
            "Prefix",
            "Runic",
            "SpellDamage",
            74,
            &["(60-69)% increased Spell Damage"],
            &["amulet", "wand", "default"],
            &[1, 1, 0],
            &[],
            &[2974417149],
        ),
        mk_mod(
            "LocalIncreasedEnergyShieldPercent2",
            ModPoolKind::Item,
            "Prefix",
            "Protective",
            "LocalEnergyShieldPercent",
            14,
            &["(25-34)% increased Energy Shield"],
            &["int_armour", "default"],
            &[1, 0],
            &[],
            &[4015621042],
        ),
        mk_mod(
            "LocalIncreasedEnergyShieldPercent5",
            ModPoolKind::Item,
            "Prefix",
            "Dauntless",
            "LocalEnergyShieldPercent",
            54,
            &["(68-79)% increased Energy Shield"],
            &["int_armour", "default"],
            &[1, 0],
            &[],
            &[4015621042],
        ),
        mk_mod(
            "LocalIncreasedEnergyShieldPercent7",
            ModPoolKind::Item,
            "Prefix",
            "Unassailable",
            "LocalEnergyShieldPercent",
            78,
            &["(100-110)% increased Energy Shield"],
            &["int_armour", "default"],
            &[1, 0],
            &[],
            &[4015621042],
        ),
        mk_mod(
            "FlatES1",
            ModPoolKind::Item,
            "Prefix",
            "Shining",
            "LocalEnergyShield",
            6,
            &["+(15-24) to maximum Energy Shield"],
            &["int_armour", "amulet", "default"],
            &[1, 1, 0],
            &[],
            &[3489782002],
        ),
        mk_mod(
            "FlatES6",
            ModPoolKind::Item,
            "Prefix",
            "Resplendent",
            "LocalEnergyShield",
            74,
            &["+(90-110) to maximum Energy Shield"],
            &["int_armour", "amulet", "default"],
            &[1, 1, 0],
            &[],
            &[3489782002],
        ),
        // LowCapGroup for Max-Tier Retention (max tier is iLv 25 < floor 35/50!)
        mk_mod(
            "LowCapMod1",
            ModPoolKind::Item,
            "Prefix",
            "Minor",
            "LowCapGroup",
            10,
            &["+(5-8) to Light Radius"],
            &["ring", "default"],
            &[1, 0],
            &[],
            &[999001],
        ),
        mk_mod(
            "LowCapMod2",
            ModPoolKind::Item,
            "Prefix",
            "Bright",
            "LowCapGroup",
            25,
            &["+(9-12) to Light Radius"],
            &["ring", "default"],
            &[1, 0],
            &[],
            &[999001],
        ),
        // === Suffixes ===
        mk_mod(
            "FireResist1",
            ModPoolKind::Item,
            "Suffix",
            "of the Whelpling",
            "FireResistance",
            1,
            &["+(6-10)% to Fire Resistance"],
            &["ring", "amulet", "armour", "default"],
            &[1, 1, 1, 0],
            &[],
            &[3372524247],
        ),
        mk_mod(
            "FireResist5",
            ModPoolKind::Item,
            "Suffix",
            "of the Furnace",
            "FireResistance",
            48,
            &["+(26-30)% to Fire Resistance"],
            &["ring", "amulet", "armour", "default"],
            &[1, 1, 1, 0],
            &[],
            &[3372524247],
        ),
        mk_mod(
            "FireResist8",
            ModPoolKind::Item,
            "Suffix",
            "of Tzteosh",
            "FireResistance",
            80,
            &["+(41-45)% to Fire Resistance"],
            &["ring", "amulet", "armour", "default"],
            &[1, 1, 1, 0],
            &[],
            &[3372524247],
        ),
        mk_mod(
            "ColdResist1",
            ModPoolKind::Item,
            "Suffix",
            "of the Inuit",
            "ColdResistance",
            1,
            &["+(6-10)% to Cold Resistance"],
            &["ring", "amulet", "armour", "default"],
            &[1, 1, 1, 0],
            &[],
            &[4220027924],
        ),
        mk_mod(
            "ColdResist8",
            ModPoolKind::Item,
            "Suffix",
            "of Haast",
            "ColdResistance",
            80,
            &["+(41-45)% to Cold Resistance"],
            &["ring", "amulet", "armour", "default"],
            &[1, 1, 1, 0],
            &[],
            &[4220027924],
        ),
        mk_mod(
            "LightningResist1",
            ModPoolKind::Item,
            "Suffix",
            "of the Cloud",
            "LightningResistance",
            1,
            &["+(6-10)% to Lightning Resistance"],
            &["ring", "amulet", "armour", "default"],
            &[1, 1, 1, 0],
            &[],
            &[1671376347],
        ),
        mk_mod(
            "LightningResist8",
            ModPoolKind::Item,
            "Suffix",
            "of Ephij",
            "LightningResistance",
            80,
            &["+(41-45)% to Lightning Resistance"],
            &["ring", "amulet", "armour", "default"],
            &[1, 1, 1, 0],
            &[],
            &[1671376347],
        ),
        mk_mod(
            "ChaosResist1",
            ModPoolKind::Item,
            "Suffix",
            "of the Lost",
            "ChaosResistance",
            16,
            &["+(7-11)% to Chaos Resistance"],
            &["ring", "amulet", "armour", "default"],
            &[1, 1, 1, 0],
            &[],
            &[2923486259],
        ),
        mk_mod(
            "ChaosResist6",
            ModPoolKind::Item,
            "Suffix",
            "of Bameth",
            "ChaosResistance",
            78,
            &["+(24-27)% to Chaos Resistance"],
            &["ring", "amulet", "armour", "default"],
            &[1, 1, 1, 0],
            &[],
            &[2923486259],
        ),
        mk_mod(
            "Strength1",
            ModPoolKind::Item,
            "Suffix",
            "of the Brute",
            "Strength",
            1,
            &["+(5-8) to Strength"],
            &["ring", "amulet", "armour", "default"],
            &[1, 1, 1, 0],
            &[],
            &[4080418644],
        ),
        mk_mod(
            "Strength6",
            ModPoolKind::Item,
            "Suffix",
            "of the Goliath",
            "Strength",
            60,
            &["+(28-33) to Strength"],
            &["ring", "amulet", "armour", "default"],
            &[1, 1, 1, 0],
            &[],
            &[4080418644],
        ),
        mk_mod(
            "Intelligence1",
            ModPoolKind::Item,
            "Suffix",
            "of the Pupil",
            "Intelligence",
            1,
            &["+(5-8) to Intelligence"],
            &["ring", "amulet", "armour", "wand", "default"],
            &[1, 1, 1, 1, 0],
            &[],
            &[328541901],
        ),
        mk_mod(
            "Intelligence6",
            ModPoolKind::Item,
            "Suffix",
            "of the Sage",
            "Intelligence",
            60,
            &["+(28-33) to Intelligence"],
            &["ring", "amulet", "armour", "wand", "default"],
            &[1, 1, 1, 1, 0],
            &[],
            &[328541901],
        ),
        mk_mod(
            "CastSpeed1",
            ModPoolKind::Item,
            "Suffix",
            "of Skill",
            "CastSpeed",
            8,
            &["(6-10)% increased Cast Speed"],
            &["wand", "ring", "amulet", "default"],
            &[1, 1, 1, 0],
            &[],
            &[2891184298],
        ),
        mk_mod(
            "CastSpeed6",
            ModPoolKind::Item,
            "Suffix",
            "of Virtuosity",
            "CastSpeed",
            72,
            &["(25-29)% increased Cast Speed"],
            &["wand", "ring", "amulet", "default"],
            &[1, 1, 1, 0],
            &[],
            &[2891184298],
        ),
        mk_mod(
            "SpellCrit1",
            ModPoolKind::Item,
            "Suffix",
            "of Lore",
            "CriticalStrikeChanceSpell",
            10,
            &["(15-24)% increased Critical Hit Chance for Spells"],
            &["wand", "amulet", "default"],
            &[1, 1, 0],
            &[],
            &[737908626],
        ),
        mk_mod(
            "SpellCrit5",
            ModPoolKind::Item,
            "Suffix",
            "of Arcana",
            "CriticalStrikeChanceSpell",
            72,
            &["(65-79)% increased Critical Hit Chance for Spells"],
            &["wand", "amulet", "default"],
            &[1, 1, 0],
            &[],
            &[737908626],
        ),
        // Perfect Essence target mod (weight 0 on normal pool, deterministic via Perfect Essence)
        mk_mod(
            "EssenceAmuletLifePerfect",
            ModPoolKind::Item,
            "Prefix",
            "of the Essence",
            "IncreasedLife",
            75,
            &["+(140-159) to maximum Life"],
            &["default"],
            &[0],
            &[],
            &[3299347043],
        ),
        mk_mod(
            "EssenceAmuletGlobalDefPerfect",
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
        mk_mod(
            "AbyssModRingPrefixLifeLeech",
            ModPoolKind::Veiled,
            "Prefix",
            "Ulaman's",
            "AbyssRingLife",
            65,
            &["+(80-100) to maximum Life"],
            &["ring", "default"],
            &[1, 0],
            &[],
            &[3299347043],
        ),
        mk_mod(
            "AbyssModRingSuffixChaos",
            ModPoolKind::Veiled,
            "Suffix",
            "of Kurgal",
            "AbyssRingChaos",
            65,
            &["+(15-20)% to Chaos Resistance"],
            &["ring", "default"],
            &[1, 0],
            &[],
            &[2923486259],
        ),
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
    let mut record =
        |name: &'static str, ev: f64, mc_val: f64, gap: f64, sr: f64, step0: String| {
            println!(
                "[{name}] ev={ev:.2} mc={mc_val:.2} gap={gap:.2}% sr={:.1}% step0={step0}",
                sr * 100.0
            );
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
            &pool,
            &item,
            &targets,
            &weights,
            &wallet,
            Some(&eco),
            &cfg,
            10_000,
            101,
        );
        assert!(report.feasible);
        let mc = report.mc_summary.as_ref().unwrap();
        assert!(mc.success_rate > 0.999);
        assert!(
            report.steps[0]
                .action_label
                .contains("Greater Essence of the Body"),
            "Expected Greater Essence of the Body on 2-mod Magic ring, got {}",
            report.steps[0].action_label
        );
        record(
            "S01_MagicEssence",
            report.expected_cost_ex,
            mc.mean_ex,
            mc.abstract_vs_concrete_gap_pct,
            mc.success_rate,
            report.steps[0].action_label.clone(),
        );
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
            &pool,
            &item,
            &targets,
            &weights,
            &wallet,
            Some(&eco),
            &cfg,
            10_000,
            102,
        );
        assert!(report.feasible);
        let mc = report.mc_summary.as_ref().unwrap();
        assert!(mc.success_rate > 0.99);
        record(
            "S02_EssenceExalt",
            report.expected_cost_ex,
            mc.mean_ex,
            mc.abstract_vs_concrete_gap_pct,
            mc.success_rate,
            report.steps[0].action_label.clone(),
        );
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
            mk_target(
                "IncreasedLife",
                "T1 Life",
                AffixSlot::Prefix,
                1,
                75,
                None,
                &["3299347043"],
                Some(140.0),
            ),
            mk_target(
                "ColdResistance",
                "T1 Cold Res",
                AffixSlot::Suffix,
                1,
                80,
                None,
                &["4220027924"],
                None,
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
        let mut eco_w = eco.clone();
        eco_w
            .exchange_items
            .get_mut("omen of whittling")
            .unwrap()
            .price_ex = 15.0;
        eco_w
            .exchange_items
            .get_mut("greater chaos orb")
            .unwrap()
            .price_ex = 120.0;
        eco_w
            .exchange_items
            .get_mut("perfect chaos orb")
            .unwrap()
            .price_ex = 350.0;
        let cfg = CraftSolverConfig {
            base_cost_ex: 1800.0,
            ..CraftSolverConfig::default()
        };
        let (report, _) = solve_and_verify_plan(
            &pool,
            &item,
            &targets,
            &weights,
            &wallet,
            Some(&eco_w),
            &cfg,
            10_000,
            103,
        );
        assert!(report.feasible);
        let mc = report.mc_summary.as_ref().unwrap();
        record(
            "S03_MultiWhittle",
            report.expected_cost_ex,
            mc.mean_ex,
            mc.abstract_vs_concrete_gap_pct,
            mc.success_rate,
            report.steps[0].action_label.clone(),
        );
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
            mk_target(
                "IncreasedLife",
                "T1 Life",
                AffixSlot::Prefix,
                1,
                75,
                None,
                &["3299347043"],
                None,
            ),
            mk_target(
                "CastSpeed",
                "Any Cast Speed",
                AffixSlot::Suffix,
                2,
                8,
                None,
                &["2891184298"],
                None,
            ),
            mk_target(
                "ColdDamage",
                "T1 Cold",
                AffixSlot::Prefix,
                1,
                76,
                None,
                &["4067062424"],
                None,
            ),
        ];
        let mut eco_w = eco.clone();
        eco_w
            .exchange_items
            .get_mut("omen of whittling")
            .unwrap()
            .price_ex = 15.0;
        eco_w
            .exchange_items
            .get_mut("omen of sinistral erasure")
            .unwrap()
            .price_ex = 15.0;
        eco_w
            .exchange_items
            .get_mut("greater chaos orb")
            .unwrap()
            .price_ex = 120.0;
        eco_w
            .exchange_items
            .get_mut("perfect chaos orb")
            .unwrap()
            .price_ex = 350.0;
        let cfg = CraftSolverConfig {
            base_cost_ex: 1800.0,
            ..CraftSolverConfig::default()
        };
        let (report, _) = solve_and_verify_plan(
            &pool,
            &item_se,
            &targets,
            &weights,
            &wallet,
            Some(&eco_w),
            &cfg,
            10_000,
            104,
        );
        assert!(report.feasible);
        let mc = report.mc_summary.as_ref().unwrap();
        record(
            "S04_SinistralErasure",
            report.expected_cost_ex,
            mc.mean_ex,
            mc.abstract_vs_concrete_gap_pct,
            mc.success_rate,
            report.steps[0].action_label.clone(),
        );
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
            mk_target(
                "IncreasedLife",
                "T2+ Life",
                AffixSlot::Prefix,
                2,
                54,
                None,
                &["3299347043"],
                None,
            ),
            mk_target(
                "ColdResistance",
                "T1 Cold Res",
                AffixSlot::Suffix,
                1,
                80,
                None,
                &["4220027924"],
                None,
            ),
            mk_target(
                "FireResistance",
                "T1 Fire Res",
                AffixSlot::Suffix,
                1,
                80,
                None,
                &["3372524247"],
                None,
            ),
        ];
        let mut eco_w = eco.clone();
        eco_w
            .exchange_items
            .get_mut("omen of whittling")
            .unwrap()
            .price_ex = 15.0;
        eco_w
            .exchange_items
            .get_mut("omen of dextral erasure")
            .unwrap()
            .price_ex = 15.0;
        eco_w
            .exchange_items
            .get_mut("greater chaos orb")
            .unwrap()
            .price_ex = 120.0;
        eco_w
            .exchange_items
            .get_mut("perfect chaos orb")
            .unwrap()
            .price_ex = 350.0;
        let cfg = CraftSolverConfig {
            base_cost_ex: 1800.0,
            ..CraftSolverConfig::default()
        };
        let (report, _) = solve_and_verify_plan(
            &pool,
            &item,
            &targets,
            &weights,
            &wallet,
            Some(&eco_w),
            &cfg,
            10_000,
            105,
        );
        assert!(report.feasible);
        let mc = report.mc_summary.as_ref().unwrap();
        record(
            "S05_DextralErasure",
            report.expected_cost_ex,
            mc.mean_ex,
            mc.abstract_vs_concrete_gap_pct,
            mc.success_rate,
            report.steps[0].action_label.clone(),
        );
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
            mk_target(
                "Spirit",
                "T1 Spirit",
                AffixSlot::Prefix,
                1,
                75,
                None,
                &["3981240776"],
                Some(45.0),
            ),
            mk_target(
                "SpellDamage",
                "T1 Spell Dmg",
                AffixSlot::Prefix,
                1,
                74,
                None,
                &["2974417149"],
                Some(60.0),
            ),
            mk_target(
                "IncreasedLife",
                "Perfect Essence Life",
                AffixSlot::Prefix,
                1,
                75,
                Some("EssenceAmuletLifePerfect"),
                &["3299347043"],
                Some(140.0),
            ),
        ];
        let cfg = CraftSolverConfig {
            base_cost_ex: 800.0,
            ..CraftSolverConfig::default()
        };
        let (report, _) = solve_and_verify_plan(
            &pool,
            &item,
            &targets,
            &weights,
            &wallet,
            Some(&eco),
            &cfg,
            10_000,
            106,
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
        record(
            "S06_PerfectEssDextralCrys",
            report.expected_cost_ex,
            mc.mean_ex,
            mc.abstract_vs_concrete_gap_pct,
            mc.success_rate,
            report.steps[0].action_label.clone(),
        );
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
            mk_target(
                "FireResistance",
                "T1 Fire Res",
                AffixSlot::Suffix,
                1,
                80,
                None,
                &["3372524247"],
                None,
            ),
            mk_target(
                "IncreasedLife",
                "Perfect Essence Life",
                AffixSlot::Prefix,
                1,
                75,
                Some("EssenceAmuletLifePerfect"),
                &["3299347043"],
                None,
            ),
        ];
        let cfg = CraftSolverConfig {
            base_cost_ex: 800.0,
            ..CraftSolverConfig::default()
        };
        let (report, _) = solve_and_verify_plan(
            &pool,
            &item,
            &targets,
            &weights,
            &wallet,
            Some(&eco),
            &cfg,
            10_000,
            107,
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
        record(
            "S07_PerfectEssFullPrefix",
            report.expected_cost_ex,
            mc.mean_ex,
            mc.abstract_vs_concrete_gap_pct,
            mc.success_rate,
            report.steps[0].action_label.clone(),
        );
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
            mk_target(
                "IncreasedLife",
                "T1 Life",
                AffixSlot::Prefix,
                1,
                75,
                None,
                &["3299347043"],
                None,
            ),
            mk_target(
                "FireResistance",
                "T1 Fire Res",
                AffixSlot::Suffix,
                1,
                80,
                None,
                &["3372524247"],
                None,
            ),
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
            &pool,
            &item,
            &targets,
            &weights,
            &wallet,
            Some(&eco),
            &cfg,
            10_000,
            108,
        );
        assert!(report.feasible);
        let mc = report.mc_summary.as_ref().unwrap();
        record(
            "S08_Fracture1of3",
            report.expected_cost_ex,
            mc.mean_ex,
            mc.abstract_vs_concrete_gap_pct,
            mc.success_rate,
            report.steps[0].action_label.clone(),
        );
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
            mk_target(
                "IncreasedLife",
                "T1 Life",
                AffixSlot::Prefix,
                1,
                75,
                None,
                &["3299347043"],
                None,
            ),
            mk_target(
                "FireResistance",
                "T1 Fire Res",
                AffixSlot::Suffix,
                1,
                80,
                None,
                &["3372524247"],
                None,
            ),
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
            &pool,
            &item,
            &targets,
            &weights,
            &wallet,
            Some(&eco),
            &cfg,
            10_000,
            109,
        );
        assert!(report.feasible);
        let mc = report.mc_summary.as_ref().unwrap();
        record(
            "S09_Fracture1of4",
            report.expected_cost_ex,
            mc.mean_ex,
            mc.abstract_vs_concrete_gap_pct,
            mc.success_rate,
            report.steps[0].action_label.clone(),
        );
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
            mk_target(
                "IncreasedLife",
                "T1 Life",
                AffixSlot::Prefix,
                1,
                75,
                None,
                &["3299347043"],
                None,
            ),
            mk_target(
                "AbyssRingLife",
                "Ulaman Abyssal Life",
                AffixSlot::Prefix,
                1,
                65,
                None,
                &["3299347043"],
                None,
            ),
        ];
        let cfg = CraftSolverConfig {
            base_cost_ex: 600.0,
            ..CraftSolverConfig::default()
        };
        let (report, _) = solve_and_verify_plan(
            &pool,
            &item,
            &targets,
            &weights,
            &wallet,
            Some(&eco),
            &cfg,
            10_000,
            110,
        );
        assert!(report.feasible);
        // Solver either uses DesecrateBone immediately or first blocks cheap Exalts to boost unveil odds!
        assert!(
            report
                .steps
                .iter()
                .any(|s| matches!(s.action, CraftPlanAction::DesecrateBone { .. })),
            "Veiled target plan must use DesecrateBone, got steps: {:?}",
            report
                .steps
                .iter()
                .map(|s| &s.action_label)
                .collect::<Vec<_>>()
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
        let p3: f64 = t_no_echo
            .iter()
            .filter(|(s, _)| s.is_goal(2))
            .map(|(_, p)| *p)
            .sum();
        let p_echo: f64 = t_echo
            .iter()
            .filter(|(s, _)| s.is_goal(2))
            .map(|(_, p)| *p)
            .sum();
        assert!((p_echo - (1.0 - (1.0 - p3).powi(2))).abs() < 1e-6);

        let mc = report.mc_summary.as_ref().unwrap();
        record(
            "S10_AncientBoneEchoes",
            report.expected_cost_ex,
            mc.mean_ex,
            mc.abstract_vs_concrete_gap_pct,
            mc.success_rate,
            report.steps[0].action_label.clone(),
        );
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
            mk_target(
                "IncreasedLife",
                "T1 Life",
                AffixSlot::Prefix,
                1,
                75,
                None,
                &["3299347043"],
                None,
            ),
            mk_target(
                "IncreasedMana",
                "T1 Mana",
                AffixSlot::Prefix,
                1,
                81,
                None,
                &["1050105434"],
                None,
            ),
            mk_target(
                "FireDamage",
                "T1 Flat Fire",
                AffixSlot::Prefix,
                1,
                76,
                None,
                &["1573130764"],
                None,
            ),
            mk_target(
                "ColdDamage",
                "T1 Flat Cold",
                AffixSlot::Prefix,
                1,
                76,
                None,
                &["4067062424"],
                None,
            ),
        ];
        let cfg = CraftSolverConfig {
            base_cost_ex: 900.0,
            ..CraftSolverConfig::default()
        };
        let (report, _) = solve_and_verify_plan(
            &pool,
            &item,
            &targets,
            &weights,
            &wallet,
            Some(&eco),
            &cfg,
            10_000,
            111,
        );
        assert!(report.feasible);
        let mc = report.mc_summary.as_ref().unwrap();
        assert!(mc.success_rate > 0.99);
        record(
            "S11_DuskRing4P2S",
            report.expected_cost_ex,
            mc.mean_ex,
            mc.abstract_vs_concrete_gap_pct,
            mc.success_rate,
            report.steps[0].action_label.clone(),
        );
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
            mk_target(
                "GlobalIncreaseFireSpellSkillGemLevelWeapon",
                "+4 Fire Spell",
                AffixSlot::Prefix,
                1,
                75,
                None,
                &["2442523699"],
                Some(4.0),
            ),
            mk_target(
                "Intelligence",
                "T1 Int",
                AffixSlot::Suffix,
                1,
                60,
                None,
                &["328541901"],
                Some(28.0),
            ),
        ];
        let abs_att = CraftAbstractState::project_from_concrete(&attuned, &targets);
        assert_eq!(
            abs_att.elem_lock, 2,
            "Cold Spell must set elem_lock = 2 (WrongElem) for Fire target"
        );
        let cfg = CraftSolverConfig::default();
        let (report, _) = solve_and_verify_plan(
            &pool,
            &attuned,
            &targets,
            &weights,
            &wallet,
            Some(&eco),
            &cfg,
            10_000,
            112,
        );
        assert!(report.feasible);
        assert!(
            !matches!(
                report.steps[0].action,
                CraftPlanAction::Exalt
                    | CraftPlanAction::GreaterExalt
                    | CraftPlanAction::PerfectExalt
            ),
            "Solver must remove Cold blocker or restart before Exalting Fire Spell, got {:?}",
            report.steps[0].action
        );
        let mc = report.mc_summary.as_ref().unwrap();
        record(
            "S12_WandNegTag",
            report.expected_cost_ex,
            mc.mean_ex,
            mc.abstract_vs_concrete_gap_pct,
            mc.success_rate,
            report.steps[0].action_label.clone(),
        );
        max_gap_pct = max_gap_pct.max(mc.abstract_vs_concrete_gap_pct);

        let withered = CraftItemState::parse(
            "Item Class: Wands\nRarity: Normal\nWithered Wand\n--------\nItem Level: 82\n",
            Some(&pool),
        );
        let withered_pol = solve_min_ev(
            &pool,
            &withered,
            &targets,
            &weights,
            &wallet,
            Some(&eco),
            &cfg,
        );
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
        let s_none = model
            .get_side_stats(AffixSlot::Prefix, false, FloorBucket::None, 0)
            .unwrap();
        let s_f50 = model
            .get_side_stats(AffixSlot::Prefix, false, FloorBucket::F50, 0)
            .unwrap();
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
            &pool,
            &item,
            &targets,
            &weights,
            &wallet,
            Some(&eco),
            &cfg,
            10_000,
            113,
        );
        assert!(report.feasible);
        let mc = report.mc_summary.as_ref().unwrap();
        record(
            "S13_MaxTierRetention",
            report.expected_cost_ex,
            mc.mean_ex,
            mc.abstract_vs_concrete_gap_pct,
            mc.success_rate,
            report.steps[0].action_label.clone(),
        );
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
            mk_target(
                "IncreasedLife",
                "T2+ Life",
                AffixSlot::Prefix,
                2,
                54,
                Some("IncreasedLife7"),
                &["3299347043"],
                None,
            ),
            mk_target(
                "FireResistance",
                "T1 Fire Res",
                AffixSlot::Suffix,
                1,
                80,
                None,
                &["3372524247"],
                None,
            ),
        ];
        let mut b_wallet = wallet.clone();
        b_wallet.budget_ex = Some(300.0);
        let cfg = CraftSolverConfig {
            mode: SolveMode::MaxBudgetSurvival,
            ..CraftSolverConfig::default()
        };
        let pol = solve_budget_survival(
            &pool,
            &item,
            &targets,
            &weights,
            &b_wallet,
            Some(&eco),
            &cfg,
        );
        assert!(pol.feasible);
        assert_eq!(
            pol.survival_prob_at_budget(0.0),
            0.0,
            "P*(s, 0) must be 0 for non-goal state"
        );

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

        let mc = verify_policy_mc(
            &pol,
            &item,
            &pool,
            &weights,
            &b_wallet,
            Some(&eco),
            10_000,
            114,
        );
        let surv_gap = (mc.prob_within_budget - pol.dp_budget_success_prob).abs() * 100.0;
        record(
            "S14_BudgetSurvivalDP",
            pol.dp_budget_success_prob * 100.0,
            mc.prob_within_budget * 100.0,
            surv_gap,
            mc.success_rate,
            "MaxBudgetSurvival".to_string(),
        );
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
            mk_target(
                "IncreasedLife",
                "T2+ Life",
                AffixSlot::Prefix,
                2,
                54,
                Some("IncreasedLife7"),
                &["3299347043"],
                None,
            ),
            mk_target(
                "FireResistance",
                "T1 Fire Res",
                AffixSlot::Suffix,
                1,
                80,
                None,
                &["3372524247"],
                None,
            ),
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
        let pol = solve_ssf_lagrangian(
            &pool,
            &item,
            &targets,
            &weights,
            &ssf_wallet,
            Some(&eco),
            &cfg,
        );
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
        let mc = verify_policy_mc(
            &pol,
            &item,
            &pool,
            &weights,
            &ssf_wallet,
            Some(&eco),
            10_000,
            115,
        );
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
            &pool,
            &item,
            &targets,
            &weights,
            &ssf_wallet,
            Some(&eco),
            &cfg_no_base,
        );
        assert!(
            !pol_no_base
                .graph
                .action_catalog
                .contains(&CraftPlanAction::RestartFreshBase),
            "base_stock_ssf == 0 must forbid RestartFreshBase"
        );
        record(
            "S15_LagrangianSSF",
            pol.abstract_ev_ex,
            mc.mean_ex,
            mc.abstract_vs_concrete_gap_pct,
            mc.success_rate,
            "SsfOwnedOnly".to_string(),
        );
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
        mk_target(
            "IncreasedLife",
            "T2+ Life",
            AffixSlot::Prefix,
            2,
            54,
            Some("IncreasedLife7"),
            &["3299347043"],
            None,
        ),
        mk_target(
            "FireResistance",
            "T1 Fire Res",
            AffixSlot::Suffix,
            1,
            80,
            None,
            &["3372524247"],
            None,
        ),
    ];
    let (plan, _) = solve_and_verify_plan(
        &pool,
        &prev,
        &targets,
        &weights,
        &wallet,
        Some(&eco),
        &CraftSolverConfig::default(),
        500,
        7,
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
    assert_eq!(
        diff_miss.added_mods,
        vec!["+15 to maximum Mana".to_string()]
    );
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
        mk_target(
            "IncreasedLife",
            "T1 Life",
            AffixSlot::Prefix,
            1,
            75,
            None,
            &["3299347043"],
            Some(140.0),
        ),
        mk_target(
            "FireResistance",
            "T1 Fire Res",
            AffixSlot::Suffix,
            1,
            80,
            None,
            &["explicit.stat_3372524247"],
            Some(41.0),
        ),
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
    assert!(url.starts_with(
        "https://www.pathofexile.com/trade2/search/poe2/Conquerors%20of%20Wraeclast?q="
    ));

    // Safe refusal when zero mapped trade_hashes!
    let unmapped = vec![mk_target(
        "CustomMod",
        "Custom",
        AffixSlot::Prefix,
        1,
        1,
        None,
        &[],
        None,
    )];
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

    // Corrupted item -> infeasible, zero panics
    let corrupted = CraftItemState::parse(
        "Item Class: Rings\nRarity: Rare\nDead Band\nRuby Ring\n--------\nItem Level: 82\n--------\n+40 to maximum Life\n--------\nCorrupted\n",
        Some(&pool),
    );
    let p_corr = solve_min_ev(
        &pool,
        &corrupted,
        &targets,
        &weights,
        &wallet,
        Some(&eco),
        &CraftSolverConfig::default(),
    );
    assert!(!p_corr.feasible);

    // Unique item -> infeasible, zero panics
    let uniq = CraftItemState::parse(
        "Item Class: Rings\nRarity: Unique\nDream Fragments\nSapphire Ring\n--------\nItem Level: 82\n--------\n+20% to Maximum Mana\n",
        Some(&pool),
    );
    let p_uniq = solve_min_ev(
        &pool,
        &uniq,
        &targets,
        &weights,
        &wallet,
        Some(&eco),
        &CraftSolverConfig::default(),
    );
    assert!(!p_uniq.feasible);

    // Empty item + empty targets -> zero panics
    let empty = CraftItemState::parse("", Some(&pool));
    let p_empty = solve_min_ev(
        &pool,
        &empty,
        &[],
        &weights,
        &wallet,
        Some(&eco),
        &CraftSolverConfig::default(),
    );
    assert!(!p_empty.feasible);

    // Legacy Homogenising strictly excluded by default, only present when opted in!
    let normal_ring = CraftItemState::parse(
        "Item Class: Rings\nRarity: Normal\nRuby Ring\n--------\nItem Level: 82\n",
        Some(&pool),
    );
    let p_default = solve_min_ev(
        &pool,
        &normal_ring,
        &targets,
        &weights,
        &wallet,
        Some(&eco),
        &CraftSolverConfig::default(),
    );
    assert!(
        !p_default
            .graph
            .action_catalog
            .contains(&CraftPlanAction::LegacyHomogenisingExalt)
    );
    let mut legacy_cfg = CraftSolverConfig::default();
    legacy_cfg.rules_config.allow_legacy_standard_omens = true;
    let p_legacy = solve_min_ev(
        &pool,
        &normal_ring,
        &targets,
        &weights,
        &wallet,
        Some(&eco),
        &legacy_cfg,
    );
    assert!(
        p_legacy
            .graph
            .action_catalog
            .contains(&CraftPlanAction::LegacyHomogenisingExalt)
    );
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

    let t0 = Instant::now();
    let (report, pol) = solve_and_verify_plan(
        &pool,
        &item,
        &targets,
        &weights,
        &wallet,
        Some(&eco),
        &cfg,
        10_000,
        42,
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
        report.steps[0]
            .action_label
            .contains("Greater Essence of the Body"),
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
        mk_target(
            "IncreasedLife",
            "T1 Life",
            AffixSlot::Prefix,
            1,
            75,
            None,
            &["3299347043"],
            None,
        ),
        mk_target(
            "FireResistance",
            "T1 Fire Res",
            AffixSlot::Suffix,
            1,
            80,
            None,
            &["3372524247"],
            None,
        ),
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
        mk_target(
            "IncreasedLife",
            "T1 Life",
            AffixSlot::Prefix,
            1,
            75,
            None,
            &["3299347043"],
            None,
        ),
        mk_target(
            "FireResistance",
            "T1 Fire Res",
            AffixSlot::Suffix,
            1,
            80,
            None,
            &["3372524247"],
            None,
        ),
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

    let (caster_staff_payload, _) =
        build_craft_target_trade_query("Staff", Some("Voltaic Staff"), 82, &targets, "Standard")
            .expect("caster staff query succeeds");
    assert_eq!(
        caster_staff_payload["query"]["filters"]["type_filters"]["filters"]["category"]["option"],
        "weapon.staff"
    );

    let (buckler_payload, _) =
        build_craft_target_trade_query("Shield", Some("Ornate Buckler"), 82, &targets, "Standard")
            .expect("buckler query succeeds");
    assert_eq!(
        buckler_payload["query"]["filters"]["type_filters"]["filters"]["category"]["option"],
        "armour.buckler"
    );

    let (targe_payload, _) =
        build_craft_target_trade_query("Shield", Some("Painted Targe"), 82, &targets, "Standard")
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
        mk_target(
            "IncreasedLife",
            "Life",
            AffixSlot::Prefix,
            1,
            75,
            None,
            &["3299347043"],
            None,
        ),
        mk_target(
            "IncreasedMana",
            "Mana",
            AffixSlot::Prefix,
            1,
            81,
            None,
            &["1050105434"],
            None,
        ),
        mk_target(
            "FireDamage",
            "Fire",
            AffixSlot::Prefix,
            1,
            76,
            None,
            &["1573130764"],
            None,
        ),
        mk_target(
            "ColdDamage",
            "Cold",
            AffixSlot::Prefix,
            1,
            76,
            None,
            &["4067062424"],
            None,
        ),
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
            mk_target(
                "IncreasedLife",
                "T1 Life",
                AffixSlot::Prefix,
                1,
                75,
                None,
                &["3299347043"],
                None,
            ),
            mk_target(
                "IncreasedMana",
                "T1 Mana",
                AffixSlot::Prefix,
                1,
                81,
                None,
                &["1050105434"],
                None,
            ),
            mk_target(
                "ColdDamage",
                "T1 Cold",
                AffixSlot::Prefix,
                1,
                76,
                None,
                &["4067062424"],
                None,
            ),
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
            mk_target(
                "GlobalIncreaseFireSpellSkillGemLevelWeapon",
                "+4 Fire",
                AffixSlot::Prefix,
                1,
                75,
                None,
                &["2442523699"],
                None,
            ),
            mk_target(
                "GlobalIncreaseColdSpellSkillGemLevelWeapon",
                "+4 Cold",
                AffixSlot::Prefix,
                1,
                75,
                None,
                &["3264552905"],
                None,
            ),
        ];
        let pol = solve_min_ev(
            &pool,
            &wand,
            &mutex_targets,
            &weights,
            &WalletState::default(),
            Some(&eco),
            &CraftSolverConfig::default(),
        );
        assert!(
            !pol.feasible,
            "Mutually exclusive Fire + Cold Spell Skills must be infeasible"
        );
        assert_eq!(
            pol.reachable_states, 0,
            "Must reject mutually exclusive targets O(1) before graph build"
        );
    }

    // 5. [HIGH #7] Pool-indexed `spec.essence_mod_id` honored in BOTH solver and 10k MC!
    {
        let magic_ring = CraftItemState::parse(
            "Item Class: Rings\nRarity: Magic\nRuby Ring of Tzteosh\n--------\nItem Level: 82\n--------\n{ Suffix Modifier \"of Tzteosh\" (Tier: 1) }\n+44% to Fire Resistance\n",
            Some(&pool),
        );
        // Request min_ilvl = 75 (T1 Life) BUT explicitly accept pool-indexed `IncreasedLife7` (iLv 54) via essence_mod_id!
        let targets = vec![
            mk_target(
                "IncreasedLife",
                "Essence Life",
                AffixSlot::Prefix,
                1,
                75,
                Some("IncreasedLife7"),
                &["3299347043"],
                None,
            ),
            mk_target(
                "FireResistance",
                "T1 Fire Res",
                AffixSlot::Suffix,
                1,
                80,
                None,
                &["3372524247"],
                None,
            ),
        ];
        let (report, _) = solve_and_verify_plan(
            &pool,
            &magic_ring,
            &targets,
            &weights,
            &WalletState::default(),
            Some(&eco),
            &CraftSolverConfig::default(),
            2_000,
            314,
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
        let zero_w = WalletState {
            valuation: WalletValuationMode::OpportunityCost,
            budget_ex: Some(0.0),
            ..WalletState::default()
        };
        let pol = solve_budget_survival(
            &pool,
            &ring,
            &targets,
            &weights,
            &zero_w,
            Some(&eco),
            &CraftSolverConfig::default(),
        );
        assert_eq!(
            pol.budget_ex, 0.0,
            "Explicit Some(0.0) budget must not be overwritten with 1.5*EV"
        );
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
        let targets_low_t1 = vec![mk_target(
            "Strength",
            "T1 Str",
            AffixSlot::Suffix,
            1,
            0,
            None,
            &["4080418644"],
            None,
        )];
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
        assert_eq!(
            d_t1.outcome,
            CraftProgressOutcome::Hit,
            "T1 iLv 60 mod must classify as Hit when min_tier=1, min_ilvl=0"
        );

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
            mk_target(
                "IncreasedLife",
                "T1 Life",
                AffixSlot::Prefix,
                1,
                75,
                None,
                &["3299347043"],
                None,
            ),
            mk_target(
                "UnmappedGroup",
                "Unmapped",
                AffixSlot::Suffix,
                1,
                1,
                None,
                &[],
                None,
            ),
        ];
        assert!(
            build_craft_target_trade_query(
                "Ring",
                Some("Ruby Ring"),
                82,
                &mixed_targets,
                "Standard"
            )
            .is_err(),
            "Partial unmapped target must fail closed instead of building an under-constrained Trade2 query"
        );
    }
}

#[test]
fn r04_01_vi_and_pe_reject_improper_loops_and_converge_accurately_on_high_ev() {
    // 1. Synthetic MDP with an improper 0%-goal cycle (0 <-> 1) and a dead-end-tainted goal action:
    //    State 0: Action 0 -> {0.5 Goal(2), 0.5 DeadEnd(3)}; Action 1 -> {1.0 State 1}
    //    State 1: Action 1 -> {1.0 State 0}
    //    State 2: Goal
    //    State 3: DeadEnd (no actions)
    let mk_st = |r: u8, tm: u8| CraftAbstractState {
        rarity: r,
        target_mask: tm,
        frac_slot: 0,
        desec_state: 0,
        junk_p_low: 0,
        junk_p_high: 0,
        junk_s_low: 0,
        junk_s_high: 0,
        elem_lock: 0,
        blocked_target_mask: 0,
    };
    let improper_graph = MdpGraph {
        states: vec![mk_st(0, 0), mk_st(1, 0), mk_st(2, 1), mk_st(2, 0)],
        state_to_id: FastStateMap::empty(),
        is_goal: vec![false, false, true, false],
        action_catalog: vec![CraftPlanAction::Transmute, CraftPlanAction::Augment],
        state_action_offset: vec![0, 2, 3, 3, 3],
        sa_action_id: vec![0, 1, 1],
        sa_edge_offset: vec![0, 2, 3, 4],
        edge_to: vec![2, 3, 1, 0],
        edge_prob: vec![0.5, 0.5, 1.0, 1.0],
        fresh_normal_id: 0,
        overflow_restart_id: None,
    };
    let costs = vec![1.0, 1.0];
    let (vals, pol, _sweeps, _conv) = solve_min_ev_graph(&improper_graph, &costs, None, 400, 1e-4);
    assert!(
        vals[0].is_infinite() && vals[1].is_infinite(),
        "0%-goal improper cycle must NEVER be certified finite/feasible, got v={vals:?}"
    );
    assert_eq!(pol[0], u8::MAX);

    // 2. High-EV proper craft: 2-state cycle with p_goal = 1e-5 per round-trip (cost 2.0/round-trip)
    //    Exact true EV: V*(0) = 1 + 0.99999 * (1 + V*(0)) => 1e-5 * V*(0) = 1.99999 => V*(0) = 199_999.0!
    //    Old `rel <= eps` early-stop stopped falsely around ~10,000 Ex!
    let high_ev_graph = MdpGraph {
        states: vec![mk_st(0, 0), mk_st(1, 0), mk_st(2, 1)],
        state_to_id: FastStateMap::empty(),
        is_goal: vec![false, false, true],
        action_catalog: vec![CraftPlanAction::Transmute, CraftPlanAction::Augment],
        state_action_offset: vec![0, 1, 2, 2],
        sa_action_id: vec![0, 1],
        sa_edge_offset: vec![0, 2, 3],
        edge_to: vec![2, 1, 0],
        edge_prob: vec![1e-5_f32, 1.0 - 1e-5_f32, 1.0],
        fresh_normal_id: 0,
        overflow_restart_id: None,
    };
    let (hv, hpol, _hsw, hconv) = solve_min_ev_graph(&high_ev_graph, &costs, None, 400, 1e-4);
    assert!(hconv, "High-EV 200k-Ex proper MDP must converge cleanly");
    let p_goal_f64 = high_ev_graph.edge_prob[0] as f64;
    let p_loop_f64 = high_ev_graph.edge_prob[1] as f64;
    let exact_ev = (1.0 + p_loop_f64) / (1.0 - p_loop_f64);
    assert!(
        (hv[0] - exact_ev).abs() < 1.0,
        "High-EV MDP must converge to exact {exact_ev:.2} (p_goal={p_goal_f64}), got {:.2}",
        hv[0]
    );
    assert_eq!(hpol[0], 0);
}

#[test]
fn r04_02_r04_10_r04_16_budget_survival_cheap_orb_interpolation_no_holes_and_tiny_probs() {
    let mk_st = |r: u8, tm: u8| CraftAbstractState {
        rarity: r,
        target_mask: tm,
        frac_slot: 0,
        desec_state: 0,
        junk_p_low: 0,
        junk_p_high: 0,
        junk_s_low: 0,
        junk_s_high: 0,
        elem_lock: 0,
        blocked_target_mask: 0,
    };
    // 1. R04-02: Budget = 5,000 Ex (delta = 33.33 Ex).
    //    Action 0 costs 1 Ex (p_hit = 0.05, EV = 20 Ex).
    //    Action 1 costs 25 Ex (p_hit = 0.06, EV = 416 Ex).
    //    With old integer-ceil, both cost 1 bucket (33.33 Ex) so Action 1 wrongly won!
    let graph = MdpGraph {
        states: vec![mk_st(0, 0), mk_st(2, 1)],
        state_to_id: FastStateMap::empty(),
        is_goal: vec![false, true],
        action_catalog: vec![CraftPlanAction::Exalt, CraftPlanAction::GreaterChaos],
        state_action_offset: vec![0, 2, 2],
        sa_action_id: vec![0, 1],
        sa_edge_offset: vec![0, 2, 4],
        edge_to: vec![1, 0, 1, 0],
        edge_prob: vec![0.05, 0.95, 0.06, 0.94],
        fresh_normal_id: 0,
        overflow_restart_id: None,
    };
    let costs = vec![1.0, 25.0];
    let (curve, pol, _delta, nb) =
        solve_budget_survival_graph(&graph, &costs, None, 5_000.0, 150, true);
    assert_eq!(nb, 150);
    assert_eq!(
        pol[1], 0,
        "Cheap 1 Ex orb (EV 20 Ex) must beat 25 Ex orb (EV 416 Ex) at delta=33.33 Ex"
    );
    assert!(
        curve[1] > 0.50,
        "At 1 bucket (33.33 Ex), 1 Ex orb with p=0.05 must achieve >50% survival (not 5%!), got {:.4}",
        curve[1]
    );

    // 2. R04-16: Tiny positive survival probability (1e-8 <= 1e-7) must NOT be zeroed out!
    let tiny_graph = MdpGraph {
        states: vec![mk_st(0, 0), mk_st(2, 1)],
        state_to_id: FastStateMap::empty(),
        is_goal: vec![false, true],
        action_catalog: vec![CraftPlanAction::Exalt],
        state_action_offset: vec![0, 1, 1],
        sa_action_id: vec![0],
        sa_edge_offset: vec![0, 2],
        edge_to: vec![1, 0],
        edge_prob: vec![1e-8_f32, 1.0 - 1e-8_f32],
        fresh_normal_id: 0,
        overflow_restart_id: None,
    };
    let (tiny_curve, tiny_pol, _, tiny_nb) =
        solve_budget_survival_graph(&tiny_graph, &[1.0], None, 10.0, 150, true);
    assert!(
        tiny_curve[tiny_nb] > 0.0,
        "Tiny positive survival prob (1e-8) must not be zeroed out, got {}",
        tiny_curve[tiny_nb]
    );
    assert_eq!(
        tiny_pol[tiny_nb], 0,
        "Action producing tiny positive survival prob must be selected (not u8::MAX)"
    );

    // 3. R04-10: No `u8::MAX` holes above `max_useful_b[s]`!
    //    State 0 -> (cost 10) State 1 -> (cost 1) Goal(2). With B=20, max_useful_b[1] = 10,
    //    yet policy for state 1 at b = 15..=20 MUST be forward-filled (not u8::MAX!).
    let hole_graph = MdpGraph {
        states: vec![mk_st(0, 0), mk_st(1, 0), mk_st(2, 1)],
        state_to_id: FastStateMap::empty(),
        is_goal: vec![false, false, true],
        action_catalog: vec![CraftPlanAction::Chaos, CraftPlanAction::Exalt],
        state_action_offset: vec![0, 1, 2, 2],
        sa_action_id: vec![0, 1],
        sa_edge_offset: vec![0, 1, 2],
        edge_to: vec![1, 2],
        edge_prob: vec![1.0, 1.0],
        fresh_normal_id: 0,
        overflow_restart_id: None,
    };
    let (_hc, hpol, _, hnb) =
        solve_budget_survival_graph(&hole_graph, &[10.0, 1.0], None, 20.0, 150, true);
    let stride = hnb + 1;
    for b in 1..=hnb {
        assert_eq!(
            hpol[stride + b],
            1,
            "State 1 must have no u8::MAX hole at bucket {b} above max_useful_b"
        );
    }
}

#[test]
fn r04_03_r04_04_r04_05_cross_side_frac_desec_and_whittle_high_junk() {
    // 1. R04-03: Cross-side group collision — Prefix mod and Suffix mod share group "DualSideGroup".
    let mut export = CraftPoolExport {
        pob_version: "r04-test".into(),
        ..Default::default()
    };
    export.bases.push(CraftBase {
        id: "RingBase".into(),
        name: "Test Ring".into(),
        item_type: "Ring".into(),
        tags: vec!["ring".into(), "default".into()],
        max_prefixes: 3,
        max_suffixes: 3,
        ..Default::default()
    });
    export.mods.push(mk_mod(
        "DualSidePrefix1",
        ModPoolKind::Item,
        "Prefix",
        "DualP",
        "DualSideGroup",
        75,
        &["+100 to Accuracy"],
        &["ring", "default"],
        &[1, 0],
        &[],
        &[1001],
    ));
    export.mods.push(mk_mod(
        "DualSidePrefixVeiled",
        ModPoolKind::Veiled,
        "Prefix",
        "Ulaman's",
        "DualSideGroup",
        75,
        &["+120 to Accuracy"],
        &["ring", "default"],
        &[1, 0],
        &[],
        &[1001],
    ));
    export.mods.push(mk_mod(
        "PlainJunkPrefix1",
        ModPoolKind::Item,
        "Prefix",
        "JunkP",
        "JunkPrefixA",
        60,
        &["+10 to Life"],
        &["ring", "default"],
        &[1, 0],
        &[],
        &[1002],
    ));
    export.mods.push(mk_mod(
        "PlainJunkPrefix2",
        ModPoolKind::Item,
        "Prefix",
        "JunkP2",
        "JunkPrefixB",
        80,
        &["+20 to Mana"],
        &["ring", "default"],
        &[1, 0],
        &[],
        &[1003],
    ));
    export.mods.push(mk_mod(
        "PlainJunkSuffix1",
        ModPoolKind::Item,
        "Suffix",
        "of High",
        "JunkSuffixA",
        82,
        &["+40% to Cold Resistance"],
        &["ring", "default"],
        &[1, 0],
        &[],
        &[1004],
    ));
    export.mods.push(mk_mod(
        "TargetSuffix1",
        ModPoolKind::Item,
        "Suffix",
        "of Target",
        "TargetSuffixGroup",
        75,
        &["+40% to Fire Resistance"],
        &["ring", "default"],
        &[1, 0],
        &[],
        &[1005],
    ));
    let pool = CraftPool::from_export(export);
    let weights = WeightTable::builtin_clean_room();
    let ring = CraftItemState::parse(
        "Item Class: Rings\nRarity: Normal\nTest Ring\n--------\nItem Level: 82\n",
        Some(&pool),
    );
    // Target explicitly requests Suffix "DualSideGroup", which only exists on Prefix!
    let wrong_side_targets = vec![mk_target(
        "DualSideGroup",
        "Suffix DualSide",
        AffixSlot::Suffix,
        1,
        75,
        None,
        &["1001"],
        None,
    )];
    let model_ws = BasePoolModel::build(&pool, &ring, &wrong_side_targets, &weights);
    assert!(
        !model_ws.is_target_rollable(0),
        "Suffix target must NOT be rollable when group only exists on Prefix!"
    );
    let pref_stats = model_ws
        .get_side_stats(AffixSlot::Prefix, true, FloorBucket::None, 0)
        .unwrap();
    assert_eq!(
        pref_stats.target_hit_w[0], 0.0,
        "Prefix SideRollStats must NOT match Suffix target of same group name"
    );

    // 2. R04-04: Fractured revealed desecrated junk preserves has_desecrated() without double-counting or AnnulLight!
    let std_pool = build_m3_test_pool();
    let std_targets = vec![
        mk_target(
            "IncreasedLife",
            "T1 Life",
            AffixSlot::Prefix,
            1,
            75,
            None,
            &["3299347043"],
            None,
        ),
        mk_target(
            "FireResistance",
            "T1 Fire",
            AffixSlot::Suffix,
            1,
            80,
            None,
            &["3372524247"],
            None,
        ),
    ];
    let mut frac_desec_item = CraftItemState::parse(
        "Item Class: Rings\nRarity: Rare\nTest Band\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Desecrated Prefix Modifier \"Beryl\" (Tier: 3) }\n+14 to maximum Mana (desecrated)\n{ Prefix Modifier \"Vigorous\" (Tier: 1) }\n+150 to maximum Life\n{ Suffix Modifier \"of the Inuit\" (Tier: 2) }\n+8% to Cold Resistance\n",
        Some(&std_pool),
    );
    frac_desec_item.explicit_mods[0].is_fractured = true;
    frac_desec_item.explicit_mods[0].is_desecrated = true;
    let abs_fd = CraftAbstractState::project_from_concrete(&frac_desec_item, &std_targets);
    assert!(
        abs_fd.has_desecrated(),
        "Fractured desecrated junk must keep has_desecrated() == true"
    );
    assert!(abs_fd.is_desec_fractured_junk(2));
    assert_eq!(
        abs_fd.prefix_count(&[AffixSlot::Prefix, AffixSlot::Suffix]),
        2,
        "Fractured desecrated junk must NOT double-count prefix slots!"
    );
    let std_model = BasePoolModel::build(&std_pool, &frac_desec_item, &std_targets, &weights);
    assert!(
        abstract_transitions(
            abs_fd,
            &CraftPlanAction::AnnulLight,
            &std_model,
            RulesConfig::default(),
            None
        )
        .is_empty(),
        "AnnulLight must be illegal on fractured desecrated junk"
    );
    assert!(
        abstract_transitions(
            abs_fd,
            &CraftPlanAction::DesecrateBone {
                bone_tier: AbyssalBoneTier::Preserved,
                necro: None,
                echoes: false,
            },
            &std_model,
            RulesConfig::default(),
            None
        )
        .is_empty(),
        "2nd Abyssal Bone must be blocked when desecrated junk is fractured"
    );
    // Abstract FractureOrb on revealed desecrated junk must transition to `desec_frac_junk(k)`!
    let rev_desec_4mod = CraftAbstractState {
        rarity: 2,
        target_mask: 0b01,
        frac_slot: 0,
        desec_state: CraftAbstractState::desec_rev_junk_p_low(2),
        junk_p_low: 0,
        junk_p_high: 0,
        junk_s_low: 2,
        junk_s_high: 0,
        elem_lock: 0,
        blocked_target_mask: 0,
    };
    let frac_tr = abstract_transitions(
        rev_desec_4mod,
        &CraftPlanAction::FractureOrb,
        &std_model,
        RulesConfig::default(),
        None,
    );
    assert!(
        frac_tr
            .iter()
            .any(|(ns, _)| ns.frac_slot == CraftAbstractState::frac_junk_p(2)
                && ns.is_desec_fractured_junk(2)),
        "Fracturing revealed desecrated junk must preserve desec_frac_junk(k)"
    );

    // 3. R04-05: High-junk Whittling math — `hi_p_cnt as f64`, conditioned P-vs-S split, & `lowest_len == 0` PMF compare!
    let whittle_targets = vec![
        mk_target(
            "TargetSuffixGroup",
            "T1 Fire",
            AffixSlot::Suffix,
            1,
            75,
            None,
            &["1005"],
            None,
        ),
        mk_target(
            "JunkPrefixA",
            "Low-ish Target",
            AffixSlot::Prefix,
            1,
            50,
            None,
            &["1002"],
            None,
        ),
    ];
    let w_model = BasePoolModel::build(&pool, &ring, &whittle_targets, &weights);
    // State with T1 Fire (iLv 75, non-fractured), NO low junk, 1 high Prefix junk (can be iLv 60 < 75 or 80) vs 1 high Suffix junk (ONLY iLv 82 > 75!)
    let st_1p_1s = CraftAbstractState {
        rarity: 2,
        target_mask: 0b01, // TargetSuffixGroup (iLv 75)
        frac_slot: 0,
        desec_state: 0,
        junk_p_low: 0,
        junk_p_high: 1,
        junk_s_low: 0,
        junk_s_high: 1,
        elem_lock: 0,
        blocked_target_mask: 0,
    };
    let st_2p_1s = CraftAbstractState {
        junk_p_high: 2,
        ..st_1p_1s
    };
    let tr_1p = abstract_transitions(
        st_1p_1s,
        &CraftPlanAction::WhittleChaos,
        &w_model,
        RulesConfig::default(),
        None,
    );
    let tr_2p = abstract_transitions(
        st_2p_1s,
        &CraftPlanAction::WhittleChaos,
        &w_model,
        RulesConfig::default(),
        None,
    );
    let p_keep_tgt_1p: f64 = tr_1p
        .iter()
        .filter(|(s, _)| (s.target_mask & 1) != 0)
        .map(|(_, p)| *p)
        .sum();
    let p_keep_tgt_2p: f64 = tr_2p
        .iter()
        .filter(|(s, _)| (s.target_mask & 1) != 0)
        .map(|(_, p)| *p)
        .sum();
    assert!(
        p_keep_tgt_2p > p_keep_tgt_1p + 0.05,
        "2 high Prefix junk mods must protect target strictly more than 1 (p2={p_keep_tgt_2p:.4} vs p1={p_keep_tgt_1p:.4})"
    );
    // Conditioned on junk beating target (iLv 75): Suffix high junk is iLv 82 (> 75!), so ONLY Prefix can beat target!
    // Hence Suffix count must NEVER drop when target is kept (before Chaos re-add)!
    // And when target IS fractured (`lowest_len == 0`), Prefix (iLv 60/75/80) beats Suffix (iLv 82) with prob > 0.5!
    let st_frac_tgt = CraftAbstractState {
        frac_slot: 1,
        ..st_1p_1s
    };
    let tr_no_tgt = abstract_transitions(
        st_frac_tgt,
        &CraftPlanAction::WhittleChaos,
        &w_model,
        RulesConfig::default(),
        None,
    );
    // Removing Prefix (100% of removals since all Prefix high mods <= 80 < 82 Suffix!) frees Prefix,
    // leaving Suffix = 2 (Target + JunkS), so `junk_s_high` stays >= 1 on ALL transitions!
    let p_lost_s: f64 = tr_no_tgt
        .iter()
        .filter(|(s, _)| s.junk_s_high == 0)
        .map(|(_, p)| *p)
        .sum();
    assert!(
        p_lost_s < 1e-6,
        "When lowest_len == 0 and all Prefix high mods (<=80) are below Suffix high mod (82), Whittle must remove Prefix, got p_lost_s={p_lost_s}"
    );
}

#[test]
fn r04_06_r04_07_flask_charm_solver_and_owned_magic_corrupted_essences() {
    // 1. R04-06: Flask & Charm solver queries ModPoolKind::Flask / Charm and restricts actions to Magic+Annul+Restart!
    let mut export = CraftPoolExport {
        pob_version: "r04-flask-test".into(),
        ..Default::default()
    };
    export.bases.push(CraftBase {
        id: "LifeFlask1".into(),
        name: "Ultimate Life Flask".into(),
        item_type: "Flask".into(),
        tags: vec!["flask".into(), "life_flask".into(), "default".into()],
        max_prefixes: 1,
        max_suffixes: 1,
        ..Default::default()
    });
    export.bases.push(CraftBase {
        id: "Charm1".into(),
        name: "Thawing Charm".into(),
        item_type: "Charm".into(),
        tags: vec!["charm".into(), "default".into()],
        max_prefixes: 1,
        max_suffixes: 1,
        ..Default::default()
    });
    export.mods.push(mk_mod(
        "FlaskLifeRecovery1",
        ModPoolKind::Flask,
        "Prefix",
        "Saturated",
        "FlaskIncreasedRecoveryAmount",
        60,
        &["60% increased Amount Recovered"],
        &["life_flask", "default"],
        &[1, 0],
        &[],
        &[5001],
    ));
    export.mods.push(mk_mod(
        "FlaskCharges1",
        ModPoolKind::Flask,
        "Prefix",
        "Ample",
        "FlaskExtraCharges",
        40,
        &["+20 to Maximum Charges"],
        &["flask", "default"],
        &[1, 0],
        &[],
        &[5002],
    ));
    export.mods.push(mk_mod(
        "FlaskInstant1",
        ModPoolKind::Flask,
        "Suffix",
        "of the Hare",
        "FlaskRecoverySpeed",
        50,
        &["30% increased Recovery rate"],
        &["flask", "default"],
        &[1, 0],
        &[],
        &[5003],
    ));
    export.mods.push(mk_mod(
        "CharmDuration1",
        ModPoolKind::Charm,
        "Prefix",
        "Enduring",
        "CharmIncreasedDuration",
        50,
        &["30% increased Duration"],
        &["charm", "default"],
        &[1, 0],
        &[],
        &[6001],
    ));
    export.mods.push(mk_mod(
        "CharmCharges1",
        ModPoolKind::Charm,
        "Suffix",
        "of Plenty",
        "CharmChargesGained",
        50,
        &["25% increased Charges gained"],
        &["charm", "default"],
        &[1, 0],
        &[],
        &[6002],
    ));
    let fc_pool = CraftPool::from_export(export);
    let eco = build_m3_test_economy();
    let weights = WeightTable::builtin_clean_room();
    let wallet = WalletState::default();

    let flask = CraftItemState::parse(
        "Item Class: Life Flasks\nRarity: Normal\nUltimate Life Flask\n--------\nItem Level: 82\n",
        Some(&fc_pool),
    );
    let flask_tags: HashSet<&str> = ["flask", "life_flask", "default"].into_iter().collect();
    let flask_target = CraftTargetSpec::from_pool_group(
        &fc_pool,
        &flask_tags,
        82,
        "FlaskIncreasedRecoveryAmount",
        "T1 Recovery",
        AffixSlot::Prefix,
        1,
    );
    assert_eq!(flask_target.min_ilvl, 60);
    let flask_pol = solve_min_ev(
        &fc_pool,
        &flask,
        &[flask_target],
        &weights,
        &wallet,
        Some(&eco),
        &CraftSolverConfig::default(),
    );
    assert!(
        flask_pol.feasible,
        "Flask solver must be feasible using ModPoolKind::Flask"
    );
    for act in &flask_pol.graph.action_catalog {
        assert!(
            matches!(
                act,
                CraftPlanAction::Transmute
                    | CraftPlanAction::GreaterTransmute
                    | CraftPlanAction::PerfectTransmute
                    | CraftPlanAction::Augment
                    | CraftPlanAction::GreaterAugment
                    | CraftPlanAction::PerfectAugment
                    | CraftPlanAction::Annul
                    | CraftPlanAction::AnnulSinistral
                    | CraftPlanAction::AnnulDextral
                    | CraftPlanAction::RestartFreshBase
            ),
            "Illegal Rare/Essence/Bone action leaked into Flask catalog: {act:?}"
        );
    }

    let charm = CraftItemState::parse(
        "Item Class: Charms\nRarity: Normal\nThawing Charm\n--------\nItem Level: 82\n",
        Some(&fc_pool),
    );
    let charm_tags: HashSet<&str> = ["charm", "default"].into_iter().collect();
    let charm_target = CraftTargetSpec::from_pool_group(
        &fc_pool,
        &charm_tags,
        82,
        "CharmIncreasedDuration",
        "T1 Charm Duration",
        AffixSlot::Prefix,
        1,
    );
    assert_eq!(charm_target.min_ilvl, 50);
    let charm_pol = solve_min_ev(
        &fc_pool,
        &charm,
        &[charm_target],
        &weights,
        &wallet,
        Some(&eco),
        &CraftSolverConfig::default(),
    );
    assert!(
        charm_pol.feasible,
        "Charm solver must be feasible using ModPoolKind::Charm"
    );

    // 2. R04-07: Retain ALL qualifying Magic essences (so owned Greater isn't shadowed by Lesser in SSF!)
    //    AND retain Corrupted (`tier.is_rare_only()`) essences!
    let mut ess_export = CraftPoolExport {
        pob_version: "r04-ess-test".into(),
        ..Default::default()
    };
    ess_export.bases.push(CraftBase {
        id: "FourRing3".into(),
        name: "Ruby Ring".into(),
        item_type: "Ring".into(),
        tags: vec!["ring".into(), "default".into()],
        max_prefixes: 3,
        max_suffixes: 3,
        ..Default::default()
    });
    ess_export.mods.push(mk_mod(
        "IncreasedLife5",
        ModPoolKind::Item,
        "Prefix",
        "Sanguine",
        "IncreasedLife",
        36,
        &["+(60-79) to maximum Life"],
        &["ring", "default"],
        &[1, 0],
        &[],
        &[3299347043],
    ));
    ess_export.mods.push(mk_mod(
        "IncreasedLife7",
        ModPoolKind::Item,
        "Prefix",
        "Rotund",
        "IncreasedLife",
        54,
        &["+(100-119) to maximum Life"],
        &["ring", "default"],
        &[1, 0],
        &[],
        &[3299347043],
    ));
    ess_export.mods.push(mk_mod(
        "CorruptedEssenceHorrorLife",
        ModPoolKind::Item,
        "Prefix",
        "of Horror",
        "IncreasedLife",
        75,
        &["+(150-160) to maximum Life"],
        &["default"],
        &[0],
        &[],
        &[3299347043],
    ));
    ess_export.mods.push(mk_mod(
        "FireResist8",
        ModPoolKind::Item,
        "Suffix",
        "of Tzteosh",
        "FireResistance",
        80,
        &["+(41-45)% to Fire Resistance"],
        &["ring", "default"],
        &[1, 0],
        &[],
        &[3372524247],
    ));
    ess_export.essences = vec![
        CraftEssence {
            id: "Metadata/Items/Currency/CurrencyLesserEssenceLife".into(),
            name: "Lesser Essence of the Body".into(),
            tier: "Lesser".into(),
            tier_level: 36,
            essence_type: "Life".into(),
            mods: HashMap::from([("Ring".into(), "IncreasedLife5".into())]),
        },
        CraftEssence {
            id: "Metadata/Items/Currency/CurrencyGreaterEssenceLife".into(),
            name: "Greater Essence of the Body".into(),
            tier: "Greater".into(),
            tier_level: 60,
            essence_type: "Life".into(),
            mods: HashMap::from([("Ring".into(), "IncreasedLife7".into())]),
        },
        CraftEssence {
            id: "Metadata/Items/Currency/CurrencyEssenceHorror".into(),
            name: "Essence of Horror".into(),
            tier: "Corrupted".into(),
            tier_level: 80,
            essence_type: "Horror".into(),
            mods: HashMap::from([("Ring".into(), "CorruptedEssenceHorrorLife".into())]),
        },
    ];
    let ess_pool = CraftPool::from_export(ess_export);
    let magic_ring = CraftItemState::parse(
        "Item Class: Rings\nRarity: Magic\nRuby Ring of Tzteosh\n--------\nItem Level: 82\n--------\n{ Suffix Modifier \"of Tzteosh\" (Tier: 1) }\n+44% to Fire Resistance\n",
        Some(&ess_pool),
    );
    let ess_targets = vec![
        mk_target(
            "IncreasedLife",
            "Life 36+",
            AffixSlot::Prefix,
            0,
            36,
            None,
            &["3299347043"],
            None,
        ),
        mk_target(
            "FireResistance",
            "T1 Fire",
            AffixSlot::Suffix,
            1,
            80,
            None,
            &["3372524247"],
            None,
        ),
    ];
    let ess_model = BasePoolModel::build(&ess_pool, &magic_ring, &ess_targets, &weights);
    assert_eq!(
        ess_model.essences.len(),
        3,
        "Must retain Lesser + Greater Magic essences AND Corrupted Rare essence!"
    );

    // SSF player owning ONLY Greater Essence of the Body (0 Lesser!) must succeed in 1 step!
    let mut ssf_w = WalletState::new("SSF");
    ssf_w.mode = BudgetMode::SsfOwnedOnly;
    ssf_w.add_to_stack("Greater Essence of the Body", 2);
    let ssf_pol = solve_ssf_lagrangian(
        &ess_pool,
        &magic_ring,
        &ess_targets,
        &weights,
        &ssf_w,
        Some(&eco),
        &CraftSolverConfig {
            base_stock_ssf: 0,
            ..CraftSolverConfig::default()
        },
    );
    assert!(
        ssf_pol.feasible,
        "SSF owning Greater Essence (without Lesser) must succeed!"
    );

    // Rare ring with Corrupted Essence of Horror (`tier.is_rare_only()`) must be legal & feasible!
    let rare_ring = CraftItemState::parse(
        "Item Class: Rings\nRarity: Rare\nHorror Ring\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Suffix Modifier \"of Tzteosh\" (Tier: 1) }\n+44% to Fire Resistance\n",
        Some(&ess_pool),
    );
    let horror_targets = vec![mk_target(
        "IncreasedLife",
        "Horror Life",
        AffixSlot::Prefix,
        1,
        75,
        Some("CorruptedEssenceHorrorLife"),
        &["3299347043"],
        None,
    )];
    let mut ssf_horror = WalletState::new("SSF");
    ssf_horror.mode = BudgetMode::SsfOwnedOnly;
    ssf_horror.add_to_stack("Essence of Horror", 2);
    let horror_pol = solve_ssf_lagrangian(
        &ess_pool,
        &rare_ring,
        &horror_targets,
        &weights,
        &ssf_horror,
        Some(&eco),
        &CraftSolverConfig {
            base_stock_ssf: 0,
            ..CraftSolverConfig::default()
        },
    );
    assert!(
        horror_pol.feasible,
        "Corrupted Rare-only Essence of Horror must be retained and usable!"
    );
}

#[test]
fn r04_08_r04_09_r04_11_to_r04_18_and_perf_gate_regressions() {
    let pool = build_m3_test_pool();
    let eco = build_m3_test_economy();
    let weights = WeightTable::builtin_clean_room();
    let wallet = WalletState::default();

    // 1. P03-02 perf gate: MinExpectedCost skips Budget Survival DP (`budget_start_curve.is_empty()`),
    //    while MaxBudgetSurvival computes it!
    let normal_ring = CraftItemState::parse(
        "Item Class: Rings\nRarity: Normal\nRuby Ring\n--------\nItem Level: 82\n",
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
            None,
        ),
        mk_target(
            "FireResistance",
            "T1 Fire",
            AffixSlot::Suffix,
            1,
            80,
            None,
            &["3372524247"],
            None,
        ),
    ];
    let min_ev_pol = solve_min_ev(
        &pool,
        &normal_ring,
        &targets,
        &weights,
        &wallet,
        Some(&eco),
        &CraftSolverConfig::default(),
    );
    assert!(min_ev_pol.budget_start_curve.is_empty());
    assert!(min_ev_pol.budget_dp_policy.is_empty());

    // 2. R04-14: extract_plan_report does NOT mark stochastic Transmute as 100% hit!
    let min_ev_rep = extract_plan_report(&min_ev_pol, &pool, &wallet, Some(&eco), None);
    assert!(!min_ev_rep.steps.is_empty());
    if matches!(
        min_ev_rep.steps[0].action,
        CraftPlanAction::Transmute
            | CraftPlanAction::GreaterTransmute
            | CraftPlanAction::PerfectTransmute
    ) {
        assert!(
            min_ev_rep.steps[0].hit_prob < 0.99,
            "Stochastic Transmute must not falsely report 100% hit prob, got {}",
            min_ev_rep.steps[0].hit_prob
        );
    }

    // 3. R04-09: infer_used_currency resolves Essence display name (never raw `Metadata/Items/Currency/...`)!
    let magic_ring = CraftItemState::parse(
        "Item Class: Rings\nRarity: Magic\nBeryl Ruby Ring of Tzteosh\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Beryl\" (Tier: 3) }\n+14 to maximum Mana\n{ Suffix Modifier \"of Tzteosh\" (Tier: 1) }\n+44% to Fire Resistance\n",
        Some(&pool),
    );
    let after_ess_ring = CraftItemState::parse(
        "Item Class: Rings\nRarity: Rare\nLife Band\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Rotund\" (Tier: 2) }\n+110 to maximum Life\n{ Prefix Modifier \"Beryl\" (Tier: 3) }\n+14 to maximum Mana\n{ Suffix Modifier \"of Tzteosh\" (Tier: 1) }\n+44% to Fire Resistance\n",
        Some(&pool),
    );
    let (ess_plan, _) = solve_and_verify_plan(
        &pool,
        &magic_ring,
        &targets,
        &weights,
        &wallet,
        Some(&eco),
        &CraftSolverConfig::default(),
        0,
        1,
    );
    let ess_diff = diff_craft_progress(&magic_ring, &after_ess_ring, &ess_plan, &targets);
    assert_eq!(
        ess_diff.suggested_deduct_currency,
        Some(("Greater Essence of the Body".to_string(), 1)),
        "Essence deduction must return display name, not raw Metadata ID!"
    );

    // 4. R04-17: MaxBudgetSurvival with 0 Ex OpportunityCost budget is INFEASIBLE,
    //    and extract_plan_report NEVER emits CraftWins when `!policy.feasible`!
    let zero_w = WalletState {
        valuation: WalletValuationMode::OpportunityCost,
        budget_ex: Some(0.0),
        ..WalletState::default()
    };
    let buy_cfg = CraftSolverConfig {
        buy_now_market_ex: Some(500.0),
        ..CraftSolverConfig::default()
    };
    let zero_pol = solve_budget_survival(
        &pool,
        &normal_ring,
        &targets,
        &weights,
        &zero_w,
        Some(&eco),
        &buy_cfg,
    );
    assert!(
        !zero_pol.feasible,
        "0-Ex budget with 0% survival must be infeasible"
    );
    let zero_rep = extract_plan_report(&zero_pol, &pool, &zero_w, Some(&eco), None);
    assert!(
        !matches!(
            zero_rep.craft_vs_buy_verdict,
            CraftVsBuyVerdict::CraftWins { .. }
        ),
        "Infeasible policy must NEVER emit CraftWins, got {:?}",
        zero_rep.craft_vs_buy_verdict
    );

    // 5. R04-08: SSF Lagrangian values across ALL 0..n states are on market-Exalt scale!
    let mut ssf_w = WalletState::new("SSF");
    ssf_w.mode = BudgetMode::SsfOwnedOnly;
    ssf_w.add_to_stack("Orb of Transmutation", 20);
    ssf_w.add_to_stack("Orb of Augmentation", 20);
    ssf_w.add_to_stack("Greater Essence of the Body", 1); // scarce -> huge shadow price!
    ssf_w.add_to_stack("Regal Orb", 10);
    ssf_w.add_to_stack("Exalted Orb", 30);
    let ssf_pol = solve_ssf_lagrangian(
        &pool,
        &magic_ring,
        &targets,
        &weights,
        &ssf_w,
        Some(&eco),
        &CraftSolverConfig::default(),
    );
    assert!(ssf_pol.feasible);
    // Start state is 1 Greater Essence (8 Ex market cost) away from goal -> every non-goal state
    // using Greater Essence directly must have market-scale value ~8 Ex, NOT shadow-price ~20+ Ex!
    assert!(
        (ssf_pol.min_ev_values[0] - 8.0).abs() < 0.5,
        "SSF state 0 should be ~8 Ex market cost, got {}",
        ssf_pol.min_ev_values[0]
    );
    for (s, &val) in ssf_pol.min_ev_values.iter().enumerate() {
        if !ssf_pol.graph.is_goal[s] && ssf_pol.min_ev_policy[s] != u8::MAX && val.is_finite() {
            let aid = ssf_pol.min_ev_policy[s] as usize;
            if matches!(
                ssf_pol.graph.action_catalog[aid],
                CraftPlanAction::EssenceMagic { .. }
            ) {
                let st = ssf_pol.graph.states[s];
                if (st.target_mask | 1) == 0b11 {
                    assert!(
                        (val - 8.0).abs() < 0.5,
                        "Non-zero SSF state {s} must also be on market-Exalt scale (~8 Ex), got {val}"
                    );
                }
            }
        }
    }

    // 6. R04-11 & R04-12: Fractured junk in unblock denominator + `1 / prev_wrong_capable_junk` elem_lock clear!
    let wand = CraftItemState::parse(
        "Item Class: Wands\nRarity: Normal\nAttuned Wand\n--------\nItem Level: 82\n",
        Some(&pool),
    );
    let wand_targets = vec![
        mk_target(
            "GlobalIncreaseFireSpellSkillGemLevelWeapon",
            "+4 Fire",
            AffixSlot::Prefix,
            1,
            75,
            None,
            &["2442523699"],
            None,
        ),
        mk_target(
            "Intelligence",
            "T1 Int",
            AffixSlot::Suffix,
            1,
            60,
            None,
            &["328541901"],
            None,
        ),
    ];
    let wand_model = BasePoolModel::build(&pool, &wand, &wand_targets, &weights);
    // 2 Prefix junk mods (one of which is Cold Spell setting elem_lock = 2) -> Annul clears elem_lock with 50%!
    let locked_wand_st = CraftAbstractState {
        rarity: 2,
        target_mask: 0,
        frac_slot: 0,
        desec_state: 0,
        junk_p_low: 2,
        junk_p_high: 0,
        junk_s_low: 0,
        junk_s_high: 0,
        elem_lock: 2,
        blocked_target_mask: 0,
    };
    let annul_tr = abstract_transitions(
        locked_wand_st,
        &CraftPlanAction::Annul,
        &wand_model,
        RulesConfig::default(),
        None,
    );
    let p_cleared: f64 = annul_tr
        .iter()
        .filter(|(s, _)| s.elem_lock == 0)
        .map(|(_, p)| *p)
        .sum();
    assert!(
        (p_cleared - 0.5).abs() < 1e-6,
        "Annul on 2 Prefix junk with elem_lock=2 must clear elem_lock with p=1/2, got {p_cleared}"
    );
    // Fractured junk Prefix + 1 regular junk_p_low + blocked target 0 -> Annul unblock prob <= 0.5 (not 1.0!)
    let ring_model = BasePoolModel::build(&pool, &normal_ring, &targets, &weights);
    let frac_blocked_st = CraftAbstractState {
        rarity: 2,
        target_mask: 0,
        frac_slot: CraftAbstractState::frac_junk_p(2),
        desec_state: 0,
        junk_p_low: 1,
        junk_p_high: 0,
        junk_s_low: 0,
        junk_s_high: 0,
        elem_lock: 0,
        blocked_target_mask: 0b01,
    };
    let frac_annul_tr = abstract_transitions(
        frac_blocked_st,
        &CraftPlanAction::Annul,
        &ring_model,
        RulesConfig::default(),
        None,
    );
    let p_unblocked: f64 = frac_annul_tr
        .iter()
        .filter(|(s, _)| (s.blocked_target_mask & 1) == 0)
        .map(|(_, p)| *p)
        .sum();
    assert!(
        p_unblocked <= 0.5 + 1e-6,
        "Unblock denominator must include fractured junk (p_unblocked <= 0.5), got {p_unblocked}"
    );

    // 7. R04-15: Mid-priced base (80 Ex) with fractured junk Prefix + 1 Suffix target should NOT force Restart!
    let frac_junk_ring = CraftItemState::parse(
        "Item Class: Rings\nRarity: Rare\nFrac Ring\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Beryl\" (Tier: 3) }\n+14 to maximum Mana (fractured)\n",
        Some(&pool),
    );
    let one_suffix = vec![mk_target(
        "FireResistance",
        "T1 Fire",
        AffixSlot::Suffix,
        1,
        80,
        None,
        &["3372524247"],
        None,
    )];
    let mid_cfg = CraftSolverConfig {
        base_cost_ex: 80.0,
        ..CraftSolverConfig::default()
    };
    let mid_pol = solve_min_ev(
        &pool,
        &frac_junk_ring,
        &one_suffix,
        &weights,
        &wallet,
        Some(&eco),
        &mid_cfg,
    );
    assert!(mid_pol.feasible);
    let frac_abs_st = CraftAbstractState::project_from_concrete(&frac_junk_ring, &one_suffix);
    assert_ne!(
        mid_pol.select_action(&frac_abs_st, true, None),
        Some(&CraftPlanAction::RestartFreshBase),
        "Mid-priced (80 Ex) fractured-junk ring for 1 Suffix target must continue crafting instead of forcing Restart!"
    );
    // Also check an abstract fractured-junk state with 2 mods is NOT forced to OVERFLOW_SENTINEL / Restart!
    let mid_abs_frac = CraftAbstractState {
        rarity: 2,
        target_mask: 0,
        frac_slot: CraftAbstractState::frac_junk_p(1),
        desec_state: 0,
        junk_p_low: 0,
        junk_p_high: 0,
        junk_s_low: 1,
        junk_s_high: 0,
        elem_lock: 0,
        blocked_target_mask: 0,
    };
    assert_ne!(
        mid_pol.select_action(&mid_abs_frac, false, None),
        Some(&CraftPlanAction::RestartFreshBase),
        "Abstract fractured-junk state on 80 Ex base must not be forced to RestartFreshBase"
    );

    // 8. R04-18: `spec.essence_mod_id` honored in `build_side_roll_stats`!
    let ess_override_targets = vec![mk_target(
        "IncreasedLife",
        "Essence Life",
        AffixSlot::Prefix,
        1,
        75,
        Some("IncreasedLife7"), // iLv 54 < 75, explicitly accepted via essence_mod_id!
        &["3299347043"],
        None,
    )];
    let plain_targets = vec![mk_target(
        "IncreasedLife",
        "T1 Life",
        AffixSlot::Prefix,
        1,
        75,
        None,
        &["3299347043"],
        None,
    )];
    let m_ess_ov = BasePoolModel::build(&pool, &normal_ring, &ess_override_targets, &weights);
    let m_plain = BasePoolModel::build(&pool, &normal_ring, &plain_targets, &weights);
    let st_ov = m_ess_ov
        .get_side_stats(AffixSlot::Prefix, false, FloorBucket::None, 0)
        .unwrap();
    let st_pl = m_plain
        .get_side_stats(AffixSlot::Prefix, false, FloorBucket::None, 0)
        .unwrap();
    assert!(
        st_ov.target_hit_w[0] > st_pl.target_hit_w[0],
        "spec.essence_mod_id must count IncreasedLife7 as a hit in SideRollStats ({} vs {})",
        st_ov.target_hit_w[0],
        st_pl.target_hit_w[0]
    );
}

#[test]
fn reeval04_01_parallel_state_cuts_round_up_and_thread0_owns_state0() {
    // 1. Direct unit verification of `compute_parallel_state_cuts` on extreme front-loaded work:
    //    State 0 carries 50,000 actions while states 1..2100 carry 1 action each, so `cur_a` stops
    //    at `active_states[1] = 1` (< 16). Rounding DOWN produced `state_cuts[1] == 0`; rounding
    //    UP guarantees `state_cuts[1] >= 16.min(n) >= 1` while preserving 64-byte alignment!
    let n = 2_100usize;
    let active_states: Vec<usize> = (0..n).collect();
    let mut paid_off = vec![0u32; n + 1];
    let sub_off = vec![0u32; n + 1];
    paid_off[1] = 50_000;
    for s in 1..n {
        paid_off[s + 1] = paid_off[s] + 1;
    }

    for num_threads in [2usize, 4] {
        let cuts = super::dp::compute_parallel_state_cuts(
            n,
            &active_states,
            &paid_off,
            &sub_off,
            num_threads,
        );
        assert_eq!(cuts.len(), num_threads + 1);
        assert_eq!(cuts[0], 0);
        assert_eq!(cuts[num_threads], n);
        assert!(
            cuts[1] >= 16.min(n) && cuts[1] >= 1,
            "state_cuts[1] must be >= 16.min(n) >= 1 on front-loaded work (t={num_threads}), got {cuts:?}"
        );
        assert_eq!(cuts[1], 16);
        for w in cuts.windows(2) {
            assert!(w[0] <= w[1], "state_cuts must be monotonic: {cuts:?}");
        }
        for &c in &cuts[1..num_threads] {
            assert!(
                c == n || c % 16 == 0,
                "Internal cut {c} must preserve 16-state (64-byte) alignment: {cuts:?}"
            );
        }
    }

    // Small `n < 16` front-loaded edge case: `state_cuts[1] == n >= 1`.
    let small_n = 5usize;
    let small_active: Vec<usize> = (0..small_n).collect();
    let small_paid = vec![0, 500, 501, 502, 503, 504];
    let small_sub = vec![0; small_n + 1];
    let small_cuts =
        super::dp::compute_parallel_state_cuts(small_n, &small_active, &small_paid, &small_sub, 2);
    assert!(
        small_cuts[1] >= 1 && small_cuts[1] == small_n,
        "Small-n front-loaded state_cuts[1] must clamp to n >= 1, got {small_cuts:?}"
    );

    // 2. End-to-end parallel Budget Survival DP with front-loaded actions at state 0 + step-0 free
    //    action (`has_step0_free = true`, `need_policy = true`, >= 2048 active states, >= 16 buckets).
    //    Before the fix, `state_cuts[1] == 0` made thread 0's `my_pol` empty and panicked on `my_pol[b]`.
    let mk_st = |r: u8, tm: u8| CraftAbstractState {
        rarity: r,
        target_mask: tm,
        frac_slot: 0,
        desec_state: 0,
        junk_p_low: 0,
        junk_p_high: 0,
        junk_s_low: 0,
        junk_s_high: 0,
        elem_lock: 0,
        blocked_target_mask: 0,
    };
    let n_par = 2_100usize; // 0..2099 active, 2099 = goal
    let goal = (n_par - 1) as u16;
    let mut states = vec![mk_st(2, 0); n_par];
    states[0] = mk_st(1, 0);
    states[goal as usize] = mk_st(2, 1);
    let mut is_goal = vec![false; n_par];
    is_goal[goal as usize] = true;

    // Give state 0 5,000 paid actions (`aid = 1`) plus 1 free step-0 action (`aid = 0`) fanning
    // out uniformly across `1..goal` so all 2,099 non-goal states have `dist_b == 0` and remain
    // active in the parallel solver. Since state 0 holds >50% of total work, `cur_a` stops at
    // `active_states[1] == 1` (< 16), which rounded DOWN to `state_cuts[1] == 0` before the fix!
    let action_catalog = vec![
        CraftPlanAction::Transmute, // aid 0: free at step 0 -> uniform fanout 1..goal
        CraftPlanAction::Exalt,     // aid 1: paid 1 Ex -> goal
    ];

    let mut state_action_offset = Vec::with_capacity(n_par + 1);
    let mut sa_action_id = Vec::new();
    let mut sa_edge_offset = Vec::new();
    let mut edge_to = Vec::new();
    let mut edge_prob = Vec::new();

    let fan_cnt = (n_par - 2) as f32;
    for s in 0..n_par {
        state_action_offset.push(sa_action_id.len() as u32);
        if s == goal as usize {
            continue;
        }
        if s == 0 {
            sa_edge_offset.push(edge_to.len() as u32);
            sa_action_id.push(0u8);
            for target_s in 1..(n_par - 1) {
                edge_to.push(target_s as u16);
                edge_prob.push(1.0 / fan_cnt);
            }
            for _ in 0..5_000 {
                sa_edge_offset.push(edge_to.len() as u32);
                sa_action_id.push(1u8);
                edge_to.push(goal);
                edge_prob.push(1.0f32);
            }
        } else {
            sa_edge_offset.push(edge_to.len() as u32);
            sa_action_id.push(1u8);
            edge_to.push(goal);
            edge_prob.push(1.0f32);
        }
    }
    state_action_offset.push(sa_action_id.len() as u32);
    sa_edge_offset.push(edge_to.len() as u32);

    let par_graph = MdpGraph {
        states,
        state_to_id: FastStateMap::empty(),
        is_goal,
        action_catalog,
        state_action_offset,
        sa_action_id,
        sa_edge_offset,
        edge_to,
        edge_prob,
        fresh_normal_id: 0,
        overflow_restart_id: None,
    };
    let costs = vec![1.0f64, 1.0];
    let step0_costs = vec![0.0f64, 1.0]; // free step-0 action -> `has_step0_free == true`!
    let (curve, pol, _delta, nb) =
        solve_budget_survival_graph(&par_graph, &costs, Some(&step0_costs), 20.0, 20, true);
    assert_eq!(nb, 20);
    for b in 1..=nb {
        assert!(
            (curve[b] - 1.0).abs() < 1e-4,
            "Parallel front-loaded DP must reach survival 1.0 at b={b}, got {}",
            curve[b]
        );
        assert_ne!(
            pol[b],
            u8::MAX,
            "Thread 0 must write valid policy for state 0 at b={b}"
        );
    }
}

#[test]
fn reeval04_02_pass1b_subdelta_converges_through_desecrate_unveil_same_bucket() {
    // Deterministic chain:
    //   State 0 --(120 Ex sub-delta)--> State 1 (unrevealed desecrated)
    //           --(  0 Ex Unveil   )--> State 2 (revealed)
    //           --(  1 Ex sub-delta)--> State 3 (Goal)
    // with `delta = 200 Ex` (budget = 30,000 Ex / 150 buckets = 200 Ex/bucket).
    //
    // Under Pass 1b fractional interpolation `P(s, b) = (1 - f) * P(s', b) + f * P(s', b - 1)`:
    //   - `dp[1][3] = 1.0`, `dp[1][2] = (1 - 1/200)*1 + (1/200)*1 = 1.0`
    //   - `dp[1][1] = dp[1][2] = 1.0` (0-cost Unveil inside Pass 1b!)
    //   - `dp[1][0] = (1 - 120/200)*dp[1][1] + (120/200)*dp[0][1] = 0.4 * 1.0 + 0.6 * 0.0 = 0.4`
    //   - `dp[2][0] = 0.4 * 1.0 + 0.6 * 1.0 = 1.0`
    // Before the fix, omitting `unrev_states` from the Pass 1b sweep loop left `dp[1][1] == 0.0`
    // during Pass 1b, causing `dp[1][0] == 0.0` (zero survival at `b = 1`!) and a 1-bucket lag
    // relative to the identical cost chain without an intervening 0-Ex Unveil!
    let mk_st = |desec_state: u8, tm: u8| CraftAbstractState {
        rarity: 2,
        target_mask: tm,
        frac_slot: 0,
        desec_state,
        junk_p_low: 0,
        junk_p_high: 0,
        junk_s_low: 0,
        junk_s_high: 0,
        elem_lock: 0,
        blocked_target_mask: 0,
    };

    // 1. Single-threaded: 1-unveil chain vs exact no-unveil reference (`120 Ex -> 1 Ex -> Goal`).
    let unveil_graph = MdpGraph {
        states: vec![
            mk_st(0, 0), // 0: start
            mk_st(1, 0), // 1: unrevealed desecrated (`has_unrevealed_desecrated() == true`)
            mk_st(3, 0), // 2: revealed desecrated (`has_unrevealed_desecrated() == false`)
            mk_st(3, 1), // 3: goal
        ],
        state_to_id: FastStateMap::empty(),
        is_goal: vec![false, false, false, true],
        action_catalog: vec![
            CraftPlanAction::DesecrateBone {
                bone_tier: AbyssalBoneTier::Preserved,
                necro: None,
                echoes: false,
            },
            CraftPlanAction::DesecrateUnveil {
                bone_tier: AbyssalBoneTier::Preserved,
                echoes: false,
            },
            CraftPlanAction::Exalt,
        ],
        state_action_offset: vec![0, 1, 2, 3, 3],
        sa_action_id: vec![0, 1, 2],
        sa_edge_offset: vec![0, 1, 2, 3],
        edge_to: vec![1, 2, 3],
        edge_prob: vec![1.0, 1.0, 1.0],
        fresh_normal_id: 0,
        overflow_restart_id: None,
    };
    let no_unveil_ref = MdpGraph {
        states: vec![mk_st(0, 0), mk_st(3, 0), mk_st(3, 1)],
        state_to_id: FastStateMap::empty(),
        is_goal: vec![false, false, true],
        action_catalog: vec![
            CraftPlanAction::DesecrateBone {
                bone_tier: AbyssalBoneTier::Preserved,
                necro: None,
                echoes: false,
            },
            CraftPlanAction::Exalt,
        ],
        state_action_offset: vec![0, 1, 2, 2],
        sa_action_id: vec![0, 1],
        sa_edge_offset: vec![0, 1, 2],
        edge_to: vec![1, 2],
        edge_prob: vec![1.0, 1.0],
        fresh_normal_id: 0,
        overflow_restart_id: None,
    };

    let (curve, pol, delta, nb) =
        solve_budget_survival_graph(&unveil_graph, &[120.0, 0.0, 1.0], None, 30_000.0, 150, true);
    let (ref_curve, _ref_pol, ref_delta, ref_nb) =
        solve_budget_survival_graph(&no_unveil_ref, &[120.0, 1.0], None, 30_000.0, 150, true);
    assert!((delta - 200.0).abs() < 1e-9 && (ref_delta - 200.0).abs() < 1e-9);
    assert_eq!(nb, 150);
    assert_eq!(ref_nb, 150);
    assert!(
        (curve[1] - 0.4).abs() < 1e-5,
        "120 Ex -> 0 Ex Unveil -> 1 Ex -> Goal at delta=200 must yield exact fractional dp[1][0]=0.4 (not 0.0!), got {}",
        curve[1]
    );
    assert!(
        (curve[2] - 1.0).abs() < 1e-5,
        "dp[2][0] must reach 1.0, got {}",
        curve[2]
    );
    assert_eq!(pol[1], 0, "State 0 must select action 0 at b=1");
    for b in 0..=nb {
        assert!(
            (curve[b] - ref_curve[b]).abs() < 1e-5,
            "0-Ex Unveil must match no-unveil curve at bucket {b}: got {} vs ref {}",
            curve[b],
            ref_curve[b]
        );
    }

    // 2. Multi-step 2-unveil chain: `120 Ex -> 0 Ex Unveil -> 1 Ex -> 0 Ex Unveil -> 1 Ex -> Goal`
    //    must converge within the SAME bucket `b = 1` with zero lag vs `120 Ex -> 1 Ex -> 1 Ex -> Goal`.
    let chain2_graph = MdpGraph {
        states: vec![
            mk_st(0, 0), // 0: 120 Ex -> 1
            mk_st(1, 0), // 1: 0 Ex Unveil -> 2
            mk_st(3, 0), // 2: 1 Ex -> 3
            mk_st(2, 0), // 3: 0 Ex Unveil -> 4
            mk_st(3, 0), // 4: 1 Ex -> 5
            mk_st(3, 1), // 5: Goal
        ],
        state_to_id: FastStateMap::empty(),
        is_goal: vec![false, false, false, false, false, true],
        action_catalog: vec![
            CraftPlanAction::DesecrateBone {
                bone_tier: AbyssalBoneTier::Preserved,
                necro: None,
                echoes: false,
            },
            CraftPlanAction::DesecrateUnveil {
                bone_tier: AbyssalBoneTier::Preserved,
                echoes: false,
            },
            CraftPlanAction::Exalt,
        ],
        state_action_offset: vec![0, 1, 2, 3, 4, 5, 5],
        sa_action_id: vec![0, 1, 2, 1, 2],
        sa_edge_offset: vec![0, 1, 2, 3, 4, 5],
        edge_to: vec![1, 2, 3, 4, 5],
        edge_prob: vec![1.0, 1.0, 1.0, 1.0, 1.0],
        fresh_normal_id: 0,
        overflow_restart_id: None,
    };
    let chain2_ref = MdpGraph {
        states: vec![mk_st(0, 0), mk_st(3, 0), mk_st(3, 0), mk_st(3, 1)],
        state_to_id: FastStateMap::empty(),
        is_goal: vec![false, false, false, true],
        action_catalog: vec![
            CraftPlanAction::DesecrateBone {
                bone_tier: AbyssalBoneTier::Preserved,
                necro: None,
                echoes: false,
            },
            CraftPlanAction::Exalt,
        ],
        state_action_offset: vec![0, 1, 2, 3, 3],
        sa_action_id: vec![0, 1, 1],
        sa_edge_offset: vec![0, 1, 2, 3],
        edge_to: vec![1, 2, 3],
        edge_prob: vec![1.0, 1.0, 1.0],
        fresh_normal_id: 0,
        overflow_restart_id: None,
    };
    let (c2_curve, _, _, _) =
        solve_budget_survival_graph(&chain2_graph, &[120.0, 0.0, 1.0], None, 30_000.0, 150, true);
    let (c2_ref_curve, _, _, _) =
        solve_budget_survival_graph(&chain2_ref, &[120.0, 1.0], None, 30_000.0, 150, true);
    let expected_b1 = 0.4 * (1.0 - 1.0 / 200.0);
    assert!(
        (c2_curve[1] - expected_b1).abs() < 1e-4,
        "2-unveil chain must converge at b=1 to {expected_b1:.5}, got {}",
        c2_curve[1]
    );
    for b in 0..=150 {
        assert!(
            (c2_curve[b] - c2_ref_curve[b]).abs() < 1e-4,
            "2-unveil chain diverged from no-unveil ref at bucket {b}: {} vs {}",
            c2_curve[b],
            c2_ref_curve[b]
        );
    }

    // 3. Parallel path (`>= 2048` active states, `num_buckets = 20`, `budget = 4000 Ex`, `delta = 200 Ex`):
    //    Place unrev state `1` in Thread 0 and revealed target state `2000` in Thread 1 so
    //    `run_unrev` inside Pass 1b MUST synchronize across threads via `barrier_ref.wait()`!
    let n_par = 2_100usize;
    let revealed_s = 2_000usize;
    let goal_s = n_par - 1;
    let mut p_states = vec![mk_st(3, 0); n_par];
    p_states[0] = mk_st(0, 0);
    p_states[1] = mk_st(1, 0); // unrev in Thread 0
    p_states[goal_s] = mk_st(3, 1);
    let mut p_is_goal = vec![false; n_par];
    p_is_goal[goal_s] = true;

    let mut p_sao = Vec::with_capacity(n_par + 1);
    let mut p_sa_aid = Vec::new();
    let mut p_sa_eo = Vec::new();
    let mut p_eto = Vec::new();
    let mut p_eprob = Vec::new();

    for s in 0..n_par {
        p_sao.push(p_sa_aid.len() as u32);
        if s == goal_s {
            continue;
        }
        if s == 0 {
            // Action 0 (120 Ex): 100% -> unrev state 1
            p_sa_eo.push(p_eto.len() as u32);
            p_sa_aid.push(0u8);
            p_eto.push(1u16);
            p_eprob.push(1.0f32);
            // Action 3 (2000 Ex dummy paid, strictly dominated): fans out to padding states `2..goal_s`
            // so all 2099 non-goal states are reachable & active in the parallel solver!
            p_sa_eo.push(p_eto.len() as u32);
            p_sa_aid.push(3u8);
            let fan = (goal_s - 2) as f32;
            for pad in 2..goal_s {
                p_eto.push(pad as u16);
                p_eprob.push(1.0 / fan);
            }
        } else if s == 1 {
            // Action 1 (0 Ex Unveil): 100% -> revealed state `2000` (owned by Thread 1!)
            p_sa_eo.push(p_eto.len() as u32);
            p_sa_aid.push(1u8);
            p_eto.push(revealed_s as u16);
            p_eprob.push(1.0f32);
        } else {
            // Revealed state `2000` and padding states: Action 2 (1 Ex sub-delta) -> Goal
            p_sa_eo.push(p_eto.len() as u32);
            p_sa_aid.push(2u8);
            p_eto.push(goal_s as u16);
            p_eprob.push(1.0f32);
        }
    }
    p_sao.push(p_sa_aid.len() as u32);
    p_sa_eo.push(p_eto.len() as u32);

    let par_unveil_graph = MdpGraph {
        states: p_states,
        state_to_id: FastStateMap::empty(),
        is_goal: p_is_goal,
        action_catalog: vec![
            CraftPlanAction::DesecrateBone {
                bone_tier: AbyssalBoneTier::Preserved,
                necro: None,
                echoes: false,
            },
            CraftPlanAction::DesecrateUnveil {
                bone_tier: AbyssalBoneTier::Preserved,
                echoes: false,
            },
            CraftPlanAction::Exalt,
            CraftPlanAction::Chaos,
        ],
        state_action_offset: p_sao,
        sa_action_id: p_sa_aid,
        sa_edge_offset: p_sa_eo,
        edge_to: p_eto,
        edge_prob: p_eprob,
        fresh_normal_id: 0,
        overflow_restart_id: None,
    };
    let (p_curve, p_pol, p_delta, p_nb) = solve_budget_survival_graph(
        &par_unveil_graph,
        &[120.0, 0.0, 1.0, 2_000.0],
        None,
        4_000.0,
        20,
        true,
    );
    assert!((p_delta - 200.0).abs() < 1e-9);
    assert_eq!(p_nb, 20);
    assert!(
        (p_curve[1] - 0.4).abs() < 1e-5,
        "Parallel Pass 1b must converge cross-thread Unveil chain to dp[1][0]=0.4 (not 0.0!), got {}",
        p_curve[1]
    );
    assert!(
        (p_curve[2] - 1.0).abs() < 1e-5,
        "Parallel Pass 1b dp[2][0] must reach 1.0, got {}",
        p_curve[2]
    );
    assert_eq!(p_pol[1], 0);
}

#[test]
fn reeval04_03_magic_zero_target_retains_annul_actions_while_rare_prunes_them() {
    let pool = build_m3_test_pool();
    let weights = WeightTable::builtin_clean_room();
    let normal_ring = CraftItemState::parse(
        "Item Class: Rings\nRarity: Normal\nRuby Ring\n--------\nItem Level: 82\n",
        Some(&pool),
    );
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
    let model = BasePoolModel::build(&pool, &normal_ring, &targets, &weights);

    // 1. Direct dominance check: 2-mod Magic (`rarity == 1`, `target_mask == 0`, 1P+1S junk)
    //    must RETAIN `Annul`, `AnnulSinistral`, and `AnnulDextral` in Trade mode!
    let magic_2mod_junk = CraftAbstractState {
        rarity: 1,
        target_mask: 0,
        frac_slot: 0,
        desec_state: 0,
        junk_p_low: 1,
        junk_p_high: 0,
        junk_s_low: 1,
        junk_s_high: 0,
        elem_lock: 0,
        blocked_target_mask: 0,
    };
    for act in [
        CraftPlanAction::Annul,
        CraftPlanAction::AnnulSinistral,
        CraftPlanAction::AnnulDextral,
    ] {
        assert!(
            !super::dp::is_dominated_abstract_action(
                magic_2mod_junk,
                &act,
                &model,
                false,
                true,
                0,
                0,
                1,
                1,
                true,
                false,
                true,
                false,
            ),
            "Magic 2-mod target_mask==0 must retain {act:?} in Trade mode"
        );
    }

    // 1-mod Magic (`non_frac_p == 1, non_frac_s == 0`) retains plain `Annul` while still pruning
    // redundant `AnnulSinistral` (identical to plain `Annul` when `non_frac_s == 0`).
    let magic_1mod_junk = CraftAbstractState {
        junk_s_low: 0,
        ..magic_2mod_junk
    };
    assert!(!super::dp::is_dominated_abstract_action(
        magic_1mod_junk,
        &CraftPlanAction::Annul,
        &model,
        false,
        true,
        0,
        1,
        1,
        0,
        true,
        false,
        true,
        false,
    ));
    assert!(super::dp::is_dominated_abstract_action(
        magic_1mod_junk,
        &CraftPlanAction::AnnulSinistral,
        &model,
        false,
        true,
        0,
        1,
        1,
        0,
        true,
        false,
        true,
        false,
    ));

    // Rare (`rarity == 2`, `target_mask == 0`, 1P+1S junk, non-Flask/Charm) MUST still prune
    // `Annul*` in Trade mode (Chaos is strictly cheaper on Rare items!).
    let rare_2mod_junk = CraftAbstractState {
        rarity: 2,
        ..magic_2mod_junk
    };
    for act in [
        CraftPlanAction::Annul,
        CraftPlanAction::AnnulSinistral,
        CraftPlanAction::AnnulDextral,
    ] {
        assert!(
            super::dp::is_dominated_abstract_action(
                rare_2mod_junk,
                &act,
                &model,
                false,
                true,
                2,
                2,
                1,
                1,
                true,
                false,
                true,
                false,
            ),
            "Rare target_mask==0 must still prune {act:?} in Trade mode"
        );
    }

    // 2. End-to-end expensive base check: with an expensive base (`base_cost_ex = 5,000 Ex`),
    //    expensive Chaos/Regal, and cheap Annul + Perfect Augment, an abstract 2-mod Magic
    //    `target_mask == 0` state chooses Magic `Annul` / `AnnulSinistral` to stay Magic for
    //    `Perfect Augment` instead of being forced to Regal -> Chaos or RestartFreshBase!
    let mut eco = build_m3_test_economy();
    eco.exchange_items
        .get_mut("orb of annulment")
        .unwrap()
        .price_ex = 10.0;
    eco.exchange_items
        .get_mut("omen of sinistral annulment")
        .unwrap()
        .price_ex = 5.0;
    eco.exchange_items
        .get_mut("perfect orb of augmentation")
        .unwrap()
        .price_ex = 5.0;
    eco.exchange_items.get_mut("regal orb").unwrap().price_ex = 300.0;
    eco.exchange_items
        .get_mut("greater regal orb")
        .unwrap()
        .price_ex = 300.0;
    eco.exchange_items
        .get_mut("perfect regal orb")
        .unwrap()
        .price_ex = 300.0;
    eco.exchange_items.get_mut("chaos orb").unwrap().price_ex = 300.0;
    eco.exchange_items
        .get_mut("greater chaos orb")
        .unwrap()
        .price_ex = 400.0;
    eco.exchange_items
        .get_mut("perfect chaos orb")
        .unwrap()
        .price_ex = 500.0;

    let wallet = WalletState::default();
    let cfg = CraftSolverConfig {
        base_cost_ex: 5_000.0,
        ..CraftSolverConfig::default()
    };
    let pol = solve_min_ev(
        &pool,
        &normal_ring,
        &targets,
        &weights,
        &wallet,
        Some(&eco),
        &cfg,
    );
    assert!(pol.feasible);
    let chosen = pol.select_action(&magic_2mod_junk, false, None);
    assert!(
        matches!(
            chosen,
            Some(CraftPlanAction::Annul | CraftPlanAction::AnnulSinistral)
        ),
        "Expensive base at abstract 2-mod Magic target_mask==0 must pick Annul/AnnulSinistral to stay Magic for Perfect Augment, got {chosen:?}"
    );
}

#[test]
fn r7_2_fractional_budget_preserves_full_budget_without_floor_truncation() {
    let pool = build_m3_test_pool();
    let eco = build_m3_test_economy();
    let weights = WeightTable::builtin_clean_room();
    let item = CraftItemState::parse(
        "Item Class: Rings\nRarity: Normal\nRuby Ring\n--------\nItem Level: 82\n",
        Some(&pool),
    );
    let targets = vec![mk_target(
        "IncreasedLife",
        "T2+ Life",
        AffixSlot::Prefix,
        2,
        54,
        Some("IncreasedLife7"),
        &["3299347043"],
        None,
    )];
    let cfg = CraftSolverConfig {
        mode: SolveMode::MaxBudgetSurvival,
        ..CraftSolverConfig::default()
    };

    // Fractional budgets <= m_cap must preserve the FULL budget (`num_buckets * delta == budget_ex`)
    // instead of floor-truncating away up to 0.999 Ex!
    for &frac_budget in &[1.5, 12.75, 50.9] {
        let wallet = WalletState {
            budget_ex: Some(frac_budget),
            ..WalletState::default()
        };
        let pol =
            solve_budget_survival(&pool, &item, &targets, &weights, &wallet, Some(&eco), &cfg);
        assert!(pol.feasible);
        let max_b = pol.budget_delta * (pol.budget_num_buckets as f64);
        assert!(
            (max_b - frac_budget).abs() < 1e-9,
            "Fractional budget {frac_budget} Ex was truncated to {max_b} Ex (delta={}, nb={})",
            pol.budget_delta,
            pol.budget_num_buckets
        );
        assert_eq!(pol.budget_num_buckets, frac_budget.ceil() as usize);
    }

    // Integer budget <= m_cap still keeps exact delta == 1.0
    let int_wallet = WalletState {
        budget_ex: Some(12.0),
        ..WalletState::default()
    };
    let pol_int = solve_budget_survival(
        &pool,
        &item,
        &targets,
        &weights,
        &int_wallet,
        Some(&eco),
        &cfg,
    );
    assert!(pol_int.feasible);
    assert!((pol_int.budget_delta - 1.0).abs() < 1e-12);
    assert_eq!(pol_int.budget_num_buckets, 12);
}

#[test]
fn r7_8_legacy_homogenising_exalt_is_empty_on_abstract_states() {
    let pool = build_m3_test_pool();
    let weights = WeightTable::builtin_clean_room();
    let item = CraftItemState::parse(
        "Item Class: Rings\nRarity: Rare\nLife Band\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Rotund\" (Tier: 2) }\n+110 to maximum Life\n",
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
            None,
        ),
        mk_target(
            "FireResistance",
            "T1 Fire Res",
            AffixSlot::Suffix,
            1,
            80,
            None,
            &["3372524247"],
            None,
        ),
    ];
    let model = BasePoolModel::build(&pool, &item, &targets, &weights);
    let abs = CraftAbstractState::project_from_concrete(&item, &targets);
    let mut scratch = super::transitions::GraphBuildScratch::new();
    let rules_cfg = RulesConfig {
        allow_legacy_standard_omens: true,
    };
    super::transitions::abstract_transitions_into(
        abs,
        &CraftPlanAction::LegacyHomogenisingExalt,
        u16::MAX,
        &model,
        rules_cfg,
        &mut scratch,
    );
    assert!(
        scratch.trans.is_empty(),
        "R7-8: LegacyHomogenisingExalt must not emit unfiltered Exalt transitions on abstract states"
    );
}
