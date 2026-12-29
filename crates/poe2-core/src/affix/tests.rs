use super::*;
use crate::types::{ItemProps, ItemRarity, RawMod};

#[test]
fn first_number_handles_negative_and_decimal() {
    assert_eq!(first_number("-20% to Fire Resistance"), -20.0);
    assert_eq!(first_number("Adds 4.5 to 9 Physical Damage"), 4.5);
    assert_eq!(first_number("No numbers here"), 0.0);
}

#[test]
fn downside_mods_are_penalized_not_promoted() {
    let meta = ItemMeta {
        rarity: ItemRarity::Unique,
        props: ItemProps {
            raw_mods: vec![
                RawMod {
                    line: "-20% to Fire Resistance".into(),
                    kind: ModKind::Explicit,
                },
                RawMod {
                    line: "5% reduced Movement Speed".into(),
                    kind: ModKind::Explicit,
                },
                RawMod {
                    line: "15% reduced Spirit Reservation".into(),
                    kind: ModKind::Explicit,
                },
            ],
            ..Default::default()
        },
        ..Default::default()
    };
    let mut base = HashMap::new();
    base.insert("FireResist".into(), 40.0);
    let ranked = rank_item_affixes("Boots", &meta, &base, &[], None, "");
    let fire = ranked.iter().find(|r| r.text.contains("Fire")).unwrap();
    assert_eq!(fire.tag, "Downside");
    assert!(fire.priority <= 25);
    let ms = ranked.iter().find(|r| r.text.contains("Movement")).unwrap();
    assert_eq!(ms.tag, "Downside");
    assert!(ms.priority <= 25);
    let spirit = ranked.iter().find(|r| r.text.contains("Spirit")).unwrap();
    assert_ne!(spirit.tag, "Downside");
    assert!(spirit.priority >= 80);
}

#[test]
fn parses_alt_ctrl_c_tiers_and_roll_pct() {
    let raw = r#"Item Class: Rings
Rarity: Rare
Storm Coil
Iron Ring
--------
{ Prefix Modifier "Vigorous" (Tier: 1) — Life }
+75(70-80) to maximum Life
{ Suffix Modifier "of the Volcano" (Tier: 2) — Elemental, Fire, Resistance }
+40(36-41)% to Fire Resistance
"#;
    let meta = ItemMeta {
        rarity: ItemRarity::Rare,
        props: ItemProps {
            raw_mods: vec![
                RawMod {
                    line: "+75 to maximum Life".into(),
                    kind: ModKind::Explicit,
                },
                RawMod {
                    line: "+40% to Fire Resistance".into(),
                    kind: ModKind::Explicit,
                },
            ],
            ..Default::default()
        },
        ..Default::default()
    };
    let ranked = rank_item_affixes("Ring 1", &meta, &HashMap::new(), &[], None, raw);
    let life = ranked.iter().find(|r| r.text.contains("Life")).unwrap();
    assert_eq!(life.affix_type, AffixType::Prefix);
    assert_eq!(life.mod_tier, Some(1));
    assert_eq!(life.roll_pct, Some(50));
    let fire = ranked.iter().find(|r| r.text.contains("Fire")).unwrap();
    assert_eq!(fire.affix_type, AffixType::Suffix);
    assert_eq!(fire.mod_tier, Some(2));
    assert_eq!(fire.roll_pct, Some(80));
    assert_eq!(
        count_open_affixes("Rare", "Ring", &ranked, raw),
        (Some(2), Some(2))
    );
}

#[test]
fn count_open_affixes_handles_hybrid_two_line_prefix_and_unclassified_mods() {
    let raw_hybrid = r#"Item Class: Two Hand Maces
Rarity: Rare
Titan Maul
Cultist Greathammer
--------
{ Prefix Modifier "Dictator's" (Tier: 1) — Damage, Physical, Attack }
79(75-79)% increased Physical Damage
+195(175-200) to Accuracy Rating
{ Suffix Modifier "of the Furnace" (Tier: 1) — Elemental, Fire, Resistance }
+44(41-45)% to Fire Resistance
"#;
    let meta = ItemMeta {
        rarity: ItemRarity::Rare,
        item_type: "Two Hand Mace".into(),
        props: ItemProps {
            raw_mods: vec![
                RawMod {
                    line: "79% increased Physical Damage".into(),
                    kind: ModKind::Explicit,
                },
                RawMod {
                    line: "+195 to Accuracy Rating".into(),
                    kind: ModKind::Explicit,
                },
                RawMod {
                    line: "+44% to Fire Resistance".into(),
                    kind: ModKind::Explicit,
                },
            ],
            ..Default::default()
        },
        ..Default::default()
    };
    let ranked = rank_item_affixes("Weapon 1", &meta, &HashMap::new(), &[], None, raw_hybrid);
    // 2-line hybrid prefix counts as 1 prefix (2 open), plus 1 suffix (2 open)
    assert_eq!(
        count_open_affixes("Rare", "Two Hand Mace", &ranked, raw_hybrid),
        (Some(2), Some(2))
    );

    // Non-advanced item with an unclassified "MOD" explicit line must not inflate open slots
    let unknown_meta = ItemMeta {
        rarity: ItemRarity::Rare,
        props: ItemProps {
            raw_mods: vec![
                RawMod {
                    line: "+60 to maximum Life".into(),
                    kind: ModKind::Explicit,
                },
                RawMod {
                    line: "15% increased Projectile Speed".into(),
                    kind: ModKind::Explicit,
                },
            ],
            ..Default::default()
        },
        ..Default::default()
    };
    let ranked_unknown = rank_item_affixes("Bow", &unknown_meta, &HashMap::new(), &[], None, "");
    assert!(
        ranked_unknown
            .iter()
            .any(|r| r.affix_type == AffixType::Mod)
    );
    assert_eq!(
        count_open_affixes("Rare", "Bow", &ranked_unknown, ""),
        (None, None)
    );
}

#[test]
fn property_line_filters_metadata_and_keeps_mods() {
    assert!(is_property_line("Corrupted"));
    assert!(is_property_line("Unidentified"));
    assert!(is_property_line("Sockets: S S"));
    assert!(is_property_line("Radius: Large"));
    assert!(is_property_line("Note: ~price 10 exalted"));
    assert!(!is_property_line("Grants Skill: Level 10 Herald of Ice"));
    assert!(!is_property_line("Weapon Set 1: +15% increased Damage"));
}

#[test]
fn poe2_prefix_suffix_classification() {
    assert_eq!(
        classify_affix_type("50% increased Physical Damage and +80 to Accuracy Rating"),
        AffixType::Prefix
    );
    assert_eq!(
        classify_affix_type("24% increased Block Chance"),
        AffixType::Prefix
    );
    assert_eq!(
        classify_affix_type_with_kind(ModKind::Crafted, "+20% to fire resistance", ""),
        AffixType::Crafted
    );
    assert_eq!(
        classify_affix_type("22% increased Stun and Block Recovery"),
        AffixType::Suffix
    );
    // Caster / minion +Level of all ... Skills on Wand/Staff/Focus/Sceptre -> PRE;
    // Quarterstaff/Amulet/Bow -> SUF!
    assert_eq!(
        classify_affix_type_for_class("+4 to Level of all Fire Spell Skills", "Wand"),
        AffixType::Prefix
    );
    assert_eq!(
        classify_affix_type_for_class("+5 to Level of all Cold Spell Skills", "Staves"),
        AffixType::Prefix
    );
    assert_eq!(
        classify_affix_type_for_class("+2 to Level of all Spell Skills", "Foci"),
        AffixType::Prefix
    );
    assert_eq!(
        classify_affix_type_for_class("+4 to Level of all Minion Skills", "Sceptre"),
        AffixType::Prefix
    );
    assert_eq!(
        classify_affix_type_for_class("+5 to Level of all Melee Skills", "Quarterstaves"),
        AffixType::Suffix
    );
    assert_eq!(
        classify_affix_type_for_class("+3 to Level of all Spell Skills", "Amulets"),
        AffixType::Suffix
    );
    assert_eq!(
        classify_affix_type_for_class("+4 to Level of all Projectile Skills", "Bows"),
        AffixType::Suffix
    );
}

#[test]
fn stun_and_block_recovery_armour_break_and_downside_refinements() {
    let shield_meta = ItemMeta {
        rarity: ItemRarity::Rare,
        item_type: "Shield".into(),
        props: ItemProps {
            block_chance: 26.0,
            raw_mods: vec![
                RawMod {
                    line: "22% increased Stun and Block Recovery".into(),
                    kind: ModKind::Explicit,
                },
                RawMod {
                    line: "25% increased Armour Break".into(),
                    kind: ModKind::Explicit,
                },
                RawMod {
                    line: "+40% to Fire Resistance".into(),
                    kind: ModKind::Explicit,
                },
            ],
            ..Default::default()
        },
        ..Default::default()
    };
    // Empty base_stats must NOT falsely tag "Fixes Res", and pinned block/armour must not promote
    // Stun & Block Recovery or Armour Break.
    let pinned = vec!["block".to_string(), "armour".to_string()];
    let ranked = rank_item_affixes("Weapon 2", &shield_meta, &HashMap::new(), &pinned, None, "");

    let sbr = ranked
        .iter()
        .find(|r| r.text.contains("Stun and Block Recovery"))
        .unwrap();
    assert_eq!(sbr.affix_type, AffixType::Suffix);
    assert_eq!(sbr.priority, 38);
    assert_ne!(sbr.tag, "Shield Core");

    let ab = ranked
        .iter()
        .find(|r| r.text.contains("Armour Break"))
        .unwrap();
    assert_ne!(ab.tag, "Shield Core");
    assert!(ab.priority < 70);

    let fire = ranked
        .iter()
        .find(|r| r.text.contains("Fire Resistance"))
        .unwrap();
    assert_ne!(fire.tag, "Fixes Res");

    // Spell / Elemental damage scoring & Requires: property line
    assert!(is_property_line("Requires: Level 65, 120 Str"));
    let wand_meta = ItemMeta {
        rarity: ItemRarity::Rare,
        item_type: "Wand".into(),
        props: ItemProps {
            raw_mods: vec![RawMod {
                line: "85% increased Spell Damage".into(),
                kind: ModKind::Explicit,
            }],
            ..Default::default()
        },
        ..Default::default()
    };
    let wand_ranked = rank_item_affixes("Weapon 1", &wand_meta, &HashMap::new(), &[], None, "");
    assert_eq!(wand_ranked[0].affix_type, AffixType::Prefix);
    assert!(wand_ranked[0].priority >= 90);
    assert_eq!(wand_ranked[0].tag, "Weapon Core");

    // Tightened downside detection
    assert!(!is_downside_mod("15% reduced flask charges used"));
    assert!(!is_downside_mod("20% reduced charm charges used"));
    assert!(is_downside_mod("15% reduced cooldown recovery rate"));
    assert!(is_downside_mod(
        "25% less damage against rare and unique enemies"
    ));
}

#[test]
fn dual_resist_lines_score_boost_uncapped_and_match_guide() {
    let meta = ItemMeta {
        rarity: ItemRarity::Rare,
        props: ItemProps {
            raw_mods: vec![
                RawMod {
                    line: "+18% to Fire and Cold Resistances".into(),
                    kind: ModKind::Explicit,
                },
                RawMod {
                    line: "+18% to Fire and Chaos Resistances".into(),
                    kind: ModKind::Explicit,
                },
                RawMod {
                    line: "+18% to Cold and Lightning Resistances".into(),
                    kind: ModKind::Explicit,
                },
            ],
            ..Default::default()
        },
        ..Default::default()
    };

    // 1. Uncapped Fire & Cold (50/75), negative Chaos (-20), capped Lightning (75/75)
    let mut base = HashMap::new();
    base.insert("FireResist".into(), 50.0);
    base.insert("ColdResist".into(), 50.0);
    base.insert("LightningResist".into(), 75.0);
    base.insert("ChaosResist".into(), -20.0);
    base.insert("FireResistMax".into(), 75.0);
    base.insert("ColdResistMax".into(), 75.0);
    base.insert("LightningResistMax".into(), 75.0);

    let ranked = rank_item_affixes("Ring 1", &meta, &base, &[], None, "");
    let fire_cold = ranked
        .iter()
        .find(|r| r.text.contains("Fire and Cold"))
        .unwrap();
    assert_eq!(fire_cold.affix_type, AffixType::Suffix);
    assert_eq!(fire_cold.tag, "Fixes Res");
    assert!(
        fire_cold.priority >= 95,
        "dual uncapped res should reach S-tier, got {}",
        fire_cold.priority
    );

    let fire_chaos = ranked
        .iter()
        .find(|r| r.text.contains("Fire and Chaos"))
        .unwrap();
    assert_eq!(fire_chaos.affix_type, AffixType::Suffix);
    assert_eq!(fire_chaos.tag, "Fixes Res");
    assert!(fire_chaos.priority >= 95);

    let cold_light = ranked
        .iter()
        .find(|r| r.text.contains("Cold and Lightning"))
        .unwrap();
    assert_eq!(cold_light.tag, "Fixes Res");
    assert!(cold_light.priority >= 90);

    // 2. When Fire is capped (75/75) and Chaos is negative (-20%), Fire+Chaos tags "Fixes Chaos"
    let mut chaos_only_base = base.clone();
    chaos_only_base.insert("FireResist".into(), 75.0);
    chaos_only_base.insert("ColdResist".into(), 75.0);
    let ranked_chaos = rank_item_affixes("Ring 1", &meta, &chaos_only_base, &[], None, "");
    let fc_chaos = ranked_chaos
        .iter()
        .find(|r| r.text.contains("Fire and Chaos"))
        .unwrap();
    assert_eq!(fc_chaos.tag, "Fixes Chaos");
    assert!(fc_chaos.priority >= 90);

    // 3. Guide matching boosts dual-resist lines when all resists are already capped
    let mut capped = chaos_only_base.clone();
    capped.insert("ChaosResist".into(), 30.0);
    let guide = GuideItemMatch {
        matched_affixes: vec!["Chaos Resistance".into(), "Elemental Resistances".into()],
        ..Default::default()
    };
    let ranked_no_guide = rank_item_affixes("Ring 1", &meta, &capped, &[], None, "");
    let ranked_guide = rank_item_affixes("Ring 1", &meta, &capped, &[], Some(&guide), "");
    let fc_no_g = ranked_no_guide
        .iter()
        .find(|r| r.text.contains("Fire and Chaos"))
        .unwrap();
    let fc_g = ranked_guide
        .iter()
        .find(|r| r.text.contains("Fire and Chaos"))
        .unwrap();
    assert!(
        fc_g.priority >= fc_no_g.priority + 10,
        "guide boost should raise dual-res priority: {} vs {}",
        fc_g.priority,
        fc_no_g.priority
    );
}

#[test]
fn guide_highlighting_covers_all_expanded_poe2_affix_tags() {
    let cases: &[(&str, &str)] = &[
        ("Energy Shield", "+85 to maximum Energy Shield"),
        ("Evasion", "45% increased Evasion Rating"),
        ("Cast Speed", "16% increased Cast Speed"),
        ("Critical Chance", "25% increased Critical Hit Chance"),
        ("Critical Damage", "+28% to Critical Damage Bonus"),
        ("Accuracy", "+180 to Accuracy Rating"),
        (
            "Elemental Damage",
            "32% increased Elemental Damage with Attacks",
        ),
        ("Spell Damage", "48% increased Spell Damage"),
        ("Minion Damage", "Minions deal 30% increased Damage"),
        ("Damage over Time", "24% increased Bleed Damage"),
        (
            "Gain Extra Damage",
            "Gain 12% of Damage as Extra Lightning Damage",
        ),
        ("Dexterity", "+32 to Dexterity"),
        ("Intelligence", "+34 to Intelligence"),
        ("All Attributes", "+16 to all Attributes"),
        ("Maximum Mana", "+72 to maximum Mana"),
        ("Life Regen", "Regenerate 25 Life per second"),
        ("Life Leech", "Leech 4% of Physical Attack Damage as Life"),
        ("Mana Regen", "35% increased Mana Regeneration Rate"),
        ("Mana Leech", "Leech 3% of Physical Attack Damage as Mana"),
        ("Recoup", "12% of Damage Taken Recouped as Life"),
        ("Item Rarity", "28% increased Rarity of Items found"),
        ("Area of Effect", "18% increased Area of Effect"),
        ("Thorns", "45 Physical Thorns damage"),
        ("Stun", "+120 to Stun Threshold"),
        ("Spirit", "+42 to Spirit"),
        ("Deflection", "+210 to Deflection Rating"),
        ("Charm Slots", "+1 Charm Slot"),
        ("Cooldown Recovery", "15% increased Cooldown Recovery Rate"),
        ("Projectile Speed", "20% increased Projectile Speed"),
        ("+Melee Skill Levels", "+2 to Level of all Melee Skills"),
        ("+Spell Skill Levels", "+3 to Level of Spell Skills"),
        ("+Minion Skill Levels", "+2 to Level of Minion Skills"),
        (
            "+Projectile Skill Levels",
            "+2 to Level of Projectile Skills",
        ),
        (
            "Armour applies to Ele",
            "25% of Armour also applies to Elemental Damage",
        ),
    ];

    for &(guide_tag, mod_line) in cases {
        let meta = ItemMeta {
            rarity: ItemRarity::Rare,
            props: ItemProps {
                raw_mods: vec![RawMod {
                    line: mod_line.into(),
                    kind: ModKind::Explicit,
                }],
                ..Default::default()
            },
            ..Default::default()
        };
        let guide = GuideItemMatch {
            matched_affixes: vec![guide_tag.into()],
            ..Default::default()
        };
        let base = rank_item_affixes("Amulet", &meta, &HashMap::new(), &[], None, "");
        let boosted = rank_item_affixes("Amulet", &meta, &HashMap::new(), &[], Some(&guide), "");
        assert_eq!(base.len(), 1);
        assert_eq!(boosted.len(), 1);
        let expected = (base[0].priority + 10).min(99);
        assert_eq!(
            boosted[0].priority, expected,
            "guide tag '{guide_tag}' must boost mod '{mod_line}' from {} to {}",
            base[0].priority, expected
        );
    }

    // Negative guard: regular Armour must NOT match "Armour applies to Ele", and Minion mods must NOT match player Life/AtkSpd/Res!
    let neg_meta = ItemMeta {
        rarity: ItemRarity::Rare,
        props: ItemProps {
            raw_mods: vec![
                RawMod {
                    line: "+120 to Armour".into(),
                    kind: ModKind::Explicit,
                },
                RawMod {
                    line: "Minions have +25% to Fire Resistance".into(),
                    kind: ModKind::Explicit,
                },
                RawMod {
                    line: "Minions have +120 to maximum Life".into(),
                    kind: ModKind::Explicit,
                },
                RawMod {
                    line: "Minions have 15% increased Attack Speed".into(),
                    kind: ModKind::Explicit,
                },
            ],
            ..Default::default()
        },
        ..Default::default()
    };
    let neg_guide = GuideItemMatch {
        matched_affixes: vec![
            "Armour applies to Ele".into(),
            "Fire Resistance".into(),
            "Maximum Life".into(),
            "Attack Speed".into(),
        ],
        ..Default::default()
    };
    let base_neg = rank_item_affixes("Helmet", &neg_meta, &HashMap::new(), &[], None, "");
    let with_neg = rank_item_affixes(
        "Helmet",
        &neg_meta,
        &HashMap::new(),
        &[],
        Some(&neg_guide),
        "",
    );
    for i in 0..base_neg.len() {
        assert_eq!(base_neg[i].priority, with_neg[i].priority);
    }

    // Positive guard: "+3 to Level of all Skill Gems" matches specific "+Spell Skill Levels"
    let all_gems_meta = ItemMeta {
        rarity: ItemRarity::Rare,
        props: ItemProps {
            raw_mods: vec![RawMod {
                line: "+3 to Level of all Skill Gems".into(),
                kind: ModKind::Explicit,
            }],
            ..Default::default()
        },
        ..Default::default()
    };
    let spell_guide = GuideItemMatch {
        matched_affixes: vec!["+Spell Skill Levels".into()],
        ..Default::default()
    };
    let g0 = rank_item_affixes("Amulet", &all_gems_meta, &HashMap::new(), &[], None, "");
    let g1 = rank_item_affixes(
        "Amulet",
        &all_gems_meta,
        &HashMap::new(),
        &[],
        Some(&spell_guide),
        "",
    );
    assert_eq!(g1[0].priority, (g0[0].priority + 10).min(99));
}

#[test]
fn base_affix_caps_handles_standard_and_poe2_special_bases() {
    // Standard Rare gear -> 3P/3S (including Breach Ring which only boosts quality cap)
    assert_eq!(base_affix_caps("Ring", ""), (3, 3));
    assert_eq!(
        base_affix_caps(
            "Ring",
            "Item Class: Rings\nRarity: Rare\nStorm Coil\nBreach Ring\n--------\n+20% to Maximum Quality (implicit)\n"
        ),
        (3, 3)
    );
    // Random rare name containing "Dusk" on a standard Iron Ring MUST stay 3P/3S
    assert_eq!(
        base_affix_caps(
            "Ring",
            "Item Class: Rings\nRarity: Rare\nDusk Loop\nIron Ring\n--------\nAdds 1 to 4 Physical Damage to Attacks (implicit)\n"
        ),
        (3, 3)
    );

    // Dusk Ring (4P/2S): live PoE 2 1.0 implicit wording + base name (NO double-counting!)
    let dusk_full = "\
Item Class: Rings
Rarity: Rare
Storm Loop
Dusk Ring
--------
Item Level: 80
--------
+1 Prefix Modifier allowed (implicit)
-1 Suffix Modifier allowed (implicit)
--------
+70 to maximum Life";
    assert_eq!(base_affix_caps("Ring", dusk_full), (4, 2));

    // Dusk Ring short/header-only fallback without implicit lines
    assert_eq!(
        base_affix_caps(
            "Ring",
            "Item Class: Rings\nRarity: Rare\nStorm Loop\nDusk Ring\n"
        ),
        (4, 2)
    );
    assert_eq!(base_affix_caps("Dusk Amulet", ""), (4, 2));

    // Gloam Ring / Amulet (2P/4S): both explicit implicit lines and base name fallback
    let gloam_max_wording = "\
Item Class: Rings
Rarity: Rare
Shadow Coil
Gloam Ring
--------
-1 to Maximum Prefix Modifiers (implicit)
+1 to Maximum Suffix Modifiers (implicit)";
    assert_eq!(base_affix_caps("Ring", gloam_max_wording), (2, 4));
    assert_eq!(
        base_affix_caps(
            "Ring",
            "Item Class: Rings\nRarity: Rare\nShadow Coil\nGloam Ring\n"
        ),
        (2, 4)
    );
    assert_eq!(base_affix_caps("Gloam Amulet", ""), (2, 4));

    // Penumbra (5P/1S) & Tenebrous (1P/5S) Ring/Amulet
    let penumbra_full = "\
Item Class: Rings
Rarity: Rare
Eclipse Band
Penumbra Ring
--------
+2 Prefix Modifiers allowed (implicit)
-2 Suffix Modifiers allowed (implicit)";
    assert_eq!(base_affix_caps("Ring", penumbra_full), (5, 1));
    assert_eq!(base_affix_caps("Tenebrous Ring", ""), (1, 5));

    // 2P/2S bases: Absent Amulet (by base name and by explicit -1/-1 implicit lines)
    assert_eq!(
        base_affix_caps("Amulet", "Rarity: Rare\nVoid Pendant\nAbsent Amulet\n"),
        (2, 2)
    );
    assert_eq!(
        base_affix_caps(
            "Amulet",
            "Rarity: Rare\nCustom Base\n--------\n-1 to Maximum Prefix Modifiers (implicit)\n-1 to Maximum Suffix Modifiers (implicit)\n"
        ),
        (2, 2)
    );
    // Lament / Twisted Amulet (2P/3S) and Portent / Distorted Amulet (3P/2S)
    assert_eq!(base_affix_caps("Lament Amulet", ""), (2, 3));
    assert_eq!(base_affix_caps("Twisted Amulet", ""), (2, 3));
    assert_eq!(base_affix_caps("Portent Amulet", ""), (3, 2));
    assert_eq!(base_affix_caps("Distorted Amulet", ""), (3, 2));

    // Arbitrary ±N integers & case-insensitivity
    assert_eq!(
        base_affix_caps(
            "Ring",
            "+2 TO MAXIMUM PREFIX MODIFIERS\n-1 to maximum suffix modifiers\n"
        ),
        (5, 2)
    );

    // Magic items apply ±N base deltas to (1, 1) clamped to (0..=2):
    // Magic Iron Ring (1P/1S), Magic Dusk (2P/0S), Magic Gloam (0P/2S), Magic Absent (0P/0S), Magic Jewel (1P/1S)
    assert_eq!(
        base_affix_caps(
            "Ring",
            "Item Class: Rings\nRarity: Magic\nHealthy Iron Ring\n"
        ),
        (1, 1)
    );
    assert_eq!(
        base_affix_caps(
            "Ring",
            "Item Class: Rings\nRarity: Magic\nHealthy Dusk Ring\n--------\n+1 Prefix Modifier allowed (implicit)\n-1 Suffix Modifier allowed (implicit)\n"
        ),
        (2, 0)
    );
    assert_eq!(
        base_affix_caps(
            "Ring",
            "Item Class: Rings\nRarity: Magic\nGloam Ring of the Volcano\n"
        ),
        (0, 2)
    );
    assert_eq!(
        base_affix_caps(
            "Amulet",
            "Item Class: Amulets\nRarity: Magic\nAbsent Amulet\n"
        ),
        (0, 0)
    );
    assert_eq!(
        base_affix_caps("Jewel", "Item Class: Jewels\nRarity: Magic\nRuby\n"),
        (1, 1)
    );

    // Corrupted Dusk Ring whose implicit was overwritten (lacks `Modifier allowed`) stays (3, 3) Rare / (1, 1) Magic!
    assert_eq!(
        base_affix_caps(
            "Ring",
            "Item Class: Rings\nRarity: Rare\nVaal Band\nDusk Ring\n--------\n+5% to Fire Resistance (implicit)\n--------\nCorrupted\n"
        ),
        (3, 3)
    );
    assert_eq!(
        base_affix_caps(
            "Ring",
            "Item Class: Rings\nRarity: Magic\nHealthy Dusk Ring\n--------\n+5% to Fire Resistance (implicit)\n--------\nCorrupted\n"
        ),
        (1, 1)
    );

    // Rune cap modifier (`Serle's Triumph`: `+1 Suffix Modifier allowed (rune)`) layers on top!
    assert_eq!(
        base_affix_caps(
            "Body Armour",
            "Item Class: Body Armours\nRarity: Rare\nCoat\nAdorned Coat\n--------\n+1 Suffix Modifier allowed (rune)\n"
        ),
        (3, 4)
    );
    assert_eq!(
        max_affix_caps_from_raw(
            "Item Class: Body Armours\nRarity: Magic\nVigorous Adorned Coat\n--------\n+1 Suffix Modifier allowed (rune)\n",
            "Adorned Coat"
        ),
        (1, 2)
    );
    assert_eq!(
        max_affix_caps_from_raw(
            "Item Class: Rings\nRarity: Unique\nDream Fragments\nSapphire Ring\n",
            "Sapphire Ring"
        ),
        (0, 0)
    );

    // Rare Jewel (2P/2S) & Potent Liquid Contempt crafted jewel (+1 Prefix -> 3P/2S)
    assert_eq!(
        base_affix_caps(
            "Jewel",
            "Item Class: Jewels\nRarity: Rare\nBlight Eye\nRuby\n"
        ),
        (2, 2)
    );
    assert_eq!(
        base_affix_caps(
            "Jewel",
            "Item Class: Jewels\nRarity: Rare\nBlight Eye\nRuby\n--------\n+1 Prefix Modifier allowed\n"
        ),
        (3, 2)
    );
}

#[test]
fn unrevealed_desecrated_lines_not_stripped_and_counted_in_open_affixes() {
    assert!(!is_property_line("Desecrated Prefix"));
    assert!(!is_property_line("Desecrated Suffix"));

    let meta = ItemMeta {
        rarity: ItemRarity::Rare,
        item_type: "Ring".into(),
        props: ItemProps {
            raw_mods: vec![
                RawMod {
                    line: "+90 to maximum Life".into(),
                    kind: ModKind::Explicit,
                },
                RawMod {
                    line: "+120 to maximum Mana".into(),
                    kind: ModKind::Explicit,
                },
                RawMod {
                    line: "Desecrated Prefix".into(),
                    kind: ModKind::Explicit,
                },
                RawMod {
                    line: "+42% to Fire Resistance".into(),
                    kind: ModKind::Explicit,
                },
            ],
            ..Default::default()
        },
        ..Default::default()
    };
    let ranked = rank_item_affixes("Ring 1", &meta, &HashMap::new(), &[], None, "");
    assert!(
        ranked
            .iter()
            .any(|r| r.text == "Desecrated Prefix" && r.affix_type == AffixType::Prefix)
    );
    assert_eq!(
        count_open_affixes("Rare", "Ring", &ranked, ""),
        (Some(0), Some(2)),
        "unrevealed Desecrated Prefix must occupy 1 Prefix slot (0 open Prefixes)"
    );
}

#[test]
fn count_open_affixes_respects_non_3_3_caps_magic_and_jewels() {
    let mk_affix = |text: &str, kind: &str| RankedAffix {
        text: text.into(),
        affix_type: AffixType::from_wire_str(kind),
        tier: AffixTier::Rare,
        priority: 80,
        tag: String::new(),
        mod_tier: None,
        roll_pct: None,
    };

    // 1. Dusk Ring (4P/2S) with 3 Prefixes + 2 Suffixes -> 1 Open Prefix, 0 Open Suffixes
    let dusk_raw = "\
Item Class: Rings
Rarity: Rare
Storm Loop
Dusk Ring
--------
+1 Prefix Modifier allowed (implicit)
-1 Suffix Modifier allowed (implicit)
--------
{ Prefix Modifier \"Vigorous\" (Tier: 1) }
+75(70-80) to maximum Life
{ Prefix Modifier \"Mazarine\" (Tier: 2) }
+65(60-69) to maximum Mana
{ Prefix Modifier \"Flaring\" (Tier: 1) }
Adds 10 to 20 Physical Damage to Attacks
{ Suffix Modifier \"of the Volcano\" (Tier: 1) }
+44(41-45)% to Fire Resistance
{ Suffix Modifier \"of the Kiln\" (Tier: 2) }
+36(35-40)% to Cold Resistance";
    let dusk_ranked = vec![
        mk_affix("+75 to maximum Life", "PRE"),
        mk_affix("+65 to maximum Mana", "PRE"),
        mk_affix("Adds 10 to 20 Physical Damage to Attacks", "PRE"),
        mk_affix("+44% to Fire Resistance", "SUF"),
        mk_affix("+36% to Cold Resistance", "SUF"),
    ];
    assert_eq!(
        count_open_affixes("Rare", "Ring", &dusk_ranked, dusk_raw),
        (Some(1), Some(0))
    );

    // 2. Gloam Ring (2P/4S) with 1 Prefix + 3 Suffixes -> 1 Open Prefix, 1 Open Suffix
    let gloam_raw = "Item Class: Rings\nRarity: Rare\nShadow Coil\nGloam Ring\n";
    let gloam_ranked = vec![
        mk_affix("+70 to maximum Life", "PRE"),
        mk_affix("+40% to Fire Resistance", "SUF"),
        mk_affix("+38% to Cold Resistance", "SUF"),
        mk_affix("+35% to Lightning Resistance", "SUF"),
    ];
    assert_eq!(
        count_open_affixes("Rare", "Ring", &gloam_ranked, gloam_raw),
        (Some(1), Some(1))
    );

    // 3. Absent Amulet (2P/2S) with 2 Prefixes + 1 Suffix -> 0 Open Prefixes, 1 Open Suffix
    let absent_raw = "\
Item Class: Amulets
Rarity: Rare
Hollow Pendant
Absent Amulet
--------
-1 Prefix Modifier allowed (implicit)
-1 Suffix Modifier allowed (implicit)";
    let absent_ranked = vec![
        mk_affix("+80 to maximum Life", "PRE"),
        mk_affix("+40 to Spirit", "PRE"),
        mk_affix("+35% to Fire Resistance", "SUF"),
    ];
    assert_eq!(
        count_open_affixes("Rare", "Amulet", &absent_ranked, absent_raw),
        (Some(0), Some(1))
    );

    // 4. Magic Dusk Ring (2P/0S) with 1 Prefix + 0 Suffixes -> 1 Open Prefix, 0 Open Suffixes
    let magic_ranked = vec![mk_affix("+55 to maximum Life", "PRE")];
    assert_eq!(
        count_open_affixes(
            "Magic",
            "Ring",
            &magic_ranked,
            "Item Class: Rings\nRarity: Magic\nVigorous Dusk Ring\n"
        ),
        (Some(1), Some(0))
    );
    // Standard Magic Iron Ring (1P/1S) with 1 Prefix -> 0 Open Prefix, 1 Open Suffix
    assert_eq!(
        count_open_affixes(
            "Magic",
            "Ring",
            &magic_ranked,
            "Item Class: Rings\nRarity: Magic\nVigorous Iron Ring\n"
        ),
        (Some(0), Some(1))
    );

    // 5. Rare Jewel (2P/2S) with 1 Prefix + 2 Suffixes -> 1 Open Prefix, 0 Open Suffixes
    let jewel_ranked = vec![
        mk_affix("12% increased maximum Energy Shield", "PRE"),
        mk_affix("+12% to Fire Resistance", "SUF"),
        mk_affix("6% increased Attack Speed", "SUF"),
    ];
    assert_eq!(
        count_open_affixes("Rare", "Jewel", &jewel_ranked, ""),
        (Some(1), Some(0))
    );
}

#[test]
fn affix_caps_saturate_on_extreme_i32_delta_without_overflow_panic() {
    let rare_extreme = "\
Item Class: Rings
Rarity: Rare
Test Band
Ruby Ring
--------
+2147483647 Prefix Modifier allowed
+2147483647 Suffix Modifier allowed (rune)";
    assert_eq!(max_affix_caps_from_raw(rare_extreme, "Ruby Ring"), (6, 6));

    let magic_extreme = "\
Item Class: Rings
Rarity: Magic
Test Ring
Ruby Ring
--------
+2147483647 Prefix Modifier allowed
+2147483647 Suffix Modifier allowed (rune)";
    assert_eq!(max_affix_caps_from_raw(magic_extreme, "Ruby Ring"), (2, 6));

    let neg_extreme = "\
Item Class: Rings
Rarity: Rare
Test Band
Ruby Ring
--------
-2147483647 Prefix Modifier allowed
-2147483647 Prefix Modifier allowed
-2147483647 Suffix Modifier allowed (enchant)
-2147483647 Suffix Modifier allowed (enchant)";
    assert_eq!(max_affix_caps_from_raw(neg_extreme, "Ruby Ring"), (0, 0));
}

#[test]
fn r01_property_downside_buckets_caps_plural_and_minion_guards() {
    // 1. Expanded property lines (keep Desecrated Prefix/Suffix false!)
    assert!(is_property_line("Quality (Life Modifiers): +20%"));
    assert!(is_property_line("{Prefix Modifier \"Vigorous\" (Tier: 1)}"));
    assert!(is_property_line("(Resists Fire Damage)"));
    assert!(is_property_line("Forgemarked"));
    assert!(is_property_line("Fractured Item"));
    assert!(is_property_line("Desecrated"));
    assert!(is_property_line("Recovers 920 Life over 3.00 Seconds"));
    assert!(is_property_line("Consumes 10 of 75 Charges on use"));
    assert!(is_property_line("Currently has 75 Charges"));
    assert!(is_property_line("Lasts 3.00 Seconds"));
    assert!(is_property_line(
        "Place into a Charm slot to gain its effect"
    ));
    assert!(is_property_line("Can be used in a Map Device"));
    assert!(is_property_line("Place in a Map Device"));
    assert!(!is_property_line("Desecrated Prefix"));
    assert!(!is_property_line("Unrevealed Desecrated Suffix"));
    assert!(!is_property_line(
        "(10-20)% increased Fire Damage (implicit)"
    ));

    // 2. Expanded downside detection
    assert!(is_downside_mod("cannot regenerate life"));
    assert!(!is_downside_mod("cannot be frozen"));
    assert!(!is_downside_mod("cannot be stunned"));
    assert!(!is_downside_mod("cannot be cursed"));
    assert!(!is_downside_mod("hits cannot be evaded"));
    assert!(is_downside_mod("deal no physical damage"));
    assert!(is_downside_mod(
        "20% slower start of energy shield recharge"
    ));
    assert!(is_downside_mod("10% increased damage taken"));
    assert!(is_downside_mod("you take 15% more fire damage"));
    assert!(!is_downside_mod("12% of damage taken recouped as life"));
    assert!(!is_downside_mod("15% reduced damage taken"));
    assert!(is_downside_mod("you have -15% to fire resistance"));
    assert!(!is_downside_mod(
        "nearby enemies have -15% to fire resistance"
    ));
    assert!(is_downside_mod("20% reduced effect of your auras"));
    assert!(!is_downside_mod("25% reduced effect of chill on you"));
    assert!(!is_downside_mod("15% reduced reload time"));
    assert!(!is_downside_mod("10% reduced mana cost of attacks"));
    assert!(!is_downside_mod("25% reduced duration of ignite on you"));

    // 3. Plural quarterstaves / warstaves are NOT caster prefix classes
    assert_eq!(
        classify_affix_type_for_class("+3 to Level of all Skills", "Quarterstaves"),
        AffixType::Suffix
    );
    assert_eq!(
        classify_affix_type_for_class("+3 to Level of all Skills", "Warstaves"),
        AffixType::Suffix
    );
    assert_eq!(
        classify_affix_type("Gain 15% of Damage as Extra Lightning Damage"),
        AffixType::Prefix
    );
    assert_eq!(
        classify_affix_type("Unrevealed Desecrated Prefix"),
        AffixType::Prefix
    );
    assert_eq!(
        classify_affix_type("Unrevealed Desecrated Suffix"),
        AffixType::Suffix
    );

    // 4. Bucketed Alt+Ctrl+C info: explicit does not overwrite identical implicit & implicit has no mod_tier
    let dup_raw = "\
Item Class: Rings
Rarity: Rare
Twin Band
Ruby Ring
--------
{ Implicit Modifier }
+25(20-30)% to Fire Resistance (implicit)
--------
{ Suffix Modifier \"of the Kiln\" (Tier: 3) }
+25(21-25)% to Fire Resistance
{ Prefix Modifier \"Vigorous\" (Tier: 1) }
+75(70-80) to maximum Life
Unrevealed Desecrated Suffix
--------
Note: ~price 10 div { Prefix Modifier \"Fake\" (Tier: 1) }
";
    let dup_meta = ItemMeta {
        rarity: ItemRarity::Rare,
        item_type: "Ring".into(),
        props: ItemProps {
            raw_mods: vec![
                RawMod {
                    line: "+25% to Fire Resistance (implicit)".into(),
                    kind: ModKind::Explicit,
                },
                RawMod {
                    line: "+25% to Fire Resistance".into(),
                    kind: ModKind::Explicit,
                },
                RawMod {
                    line: "+75 to maximum Life (forgemarked)".into(),
                    kind: ModKind::Explicit,
                },
                RawMod {
                    line: "Unrevealed Desecrated Suffix".into(),
                    kind: ModKind::Explicit,
                },
            ],
            ..Default::default()
        },
        ..Default::default()
    };
    let ranked = rank_item_affixes("Ring 1", &dup_meta, &HashMap::new(), &[], None, dup_raw);
    let imp = ranked
        .iter()
        .find(|r| r.affix_type == AffixType::Implicit)
        .unwrap();
    assert_eq!(
        imp.mod_tier, None,
        "implicit row must never receive explicit mod_tier"
    );
    assert_eq!(imp.roll_pct, Some(50));
    let exp = ranked
        .iter()
        .find(|r| r.affix_type == AffixType::Suffix && r.text.contains("Fire"))
        .unwrap();
    assert_eq!(exp.mod_tier, Some(3));
    assert_eq!(exp.roll_pct, Some(100));
    let fm = ranked
        .iter()
        .find(|r| r.text.contains("forgemarked"))
        .unwrap();
    assert_eq!(fm.affix_type, AffixType::Fractured);
    assert_eq!(fm.mod_tier, Some(1));
    assert_eq!(
        count_open_affixes("Rare", "Ring", &ranked, dup_raw),
        (Some(2), Some(1))
    );

    // 5. (rune) (unscalable) cap line & Note: cutoff in base_affix_caps_inner
    let cap_raw = "\
Item Class: Body Armours
Rarity: Magic
Vigorous Coat
--------
+1 Suffix Modifier allowed (rune) (unscalable)
--------
Note: +2 Prefix Modifiers allowed
";
    assert_eq!(base_affix_caps("Body Armour", cap_raw), (1, 2));

    // 6. Relic rarity treated like Unique, Gain as Extra = DPS Core, Minion lines guarded!
    let extra_meta = ItemMeta {
        rarity: ItemRarity::Relic,
        item_type: "Staves".into(),
        props: ItemProps {
            raw_mods: vec![
                RawMod {
                    line: "Gain 22% of Damage as Extra Cold Damage".into(),
                    kind: ModKind::Explicit,
                },
                RawMod {
                    line: "Minions have +120 to maximum Life".into(),
                    kind: ModKind::Explicit,
                },
                RawMod {
                    line: "Special Relic Power".into(),
                    kind: ModKind::Explicit,
                },
            ],
            ..Default::default()
        },
        ..Default::default()
    };
    let er = rank_item_affixes("Weapon 1", &extra_meta, &HashMap::new(), &[], None, "");
    let extra = er.iter().find(|r| r.text.contains("Extra Cold")).unwrap();
    assert_eq!(extra.affix_type, AffixType::Prefix);
    assert_eq!(extra.tag, "DPS Core");
    let minion_life = er.iter().find(|r| r.text.contains("Minions have")).unwrap();
    assert!(
        minion_life.priority < 70,
        "minion life must not score as player Core life"
    );
    let relic_mod = er
        .iter()
        .find(|r| r.text.contains("Special Relic"))
        .unwrap();
    assert_eq!(relic_mod.tag, "Unique");
}

#[test]
fn r02_advanced_explicit_header_names_and_downside_exemptions() {
    // 1. Live PoE 2 explicit affix names containing "enchant" / "idol" substrings must classify
    //    as Explicit (preserving PRE/SUF + mod_tier), never misrouted into Enchant or Rune!
    let adv_raw = "\
Item Class: Rings
Rarity: Rare
Arcane Band
Ruby Ring
--------
{ Implicit Modifier }
+25(20-30)% to Fire Resistance (implicit)
--------
{ Enchant Modifier }
+10(8-12)% to Cold Resistance (enchant)
--------
{ Soul Core }
+15(10-20) to maximum Mana (rune)
--------
{ Prefix Modifier \"Enchanter's\" (Tier: 1) }
+65(60-69) to maximum Mana
{ Suffix Modifier \"of the Enchanter\" (Tier: 2) }
30(25-35)% increased Mana Regeneration Rate
{ Prefix Modifier \"Trenchant\" (Tier: 1) }
Adds 12(10-15) to 24(20-25) Physical Damage to Attacks
{ Prefix Modifier \"Eidolon's\" (Tier: 1) }
+45(40-50) to maximum Energy Shield
{ Suffix Modifier \"of Enchanting\" (Tier: 3) }
+18(15-20) to Intelligence
";
    let meta = ItemMeta {
        rarity: ItemRarity::Rare,
        item_type: "Ring".into(),
        props: ItemProps {
            raw_mods: vec![
                RawMod {
                    line: "+25% to Fire Resistance (implicit)".into(),
                    kind: ModKind::Explicit,
                },
                RawMod {
                    line: "+10% to Cold Resistance (enchant)".into(),
                    kind: ModKind::Explicit,
                },
                RawMod {
                    line: "+15 to maximum Mana (rune)".into(),
                    kind: ModKind::Explicit,
                },
                RawMod {
                    line: "+65 to maximum Mana".into(),
                    kind: ModKind::Explicit,
                },
                RawMod {
                    line: "30% increased Mana Regeneration Rate".into(),
                    kind: ModKind::Explicit,
                },
                RawMod {
                    line: "Adds 12 to 24 Physical Damage to Attacks".into(),
                    kind: ModKind::Explicit,
                },
                RawMod {
                    line: "+45 to maximum Energy Shield".into(),
                    kind: ModKind::Explicit,
                },
                RawMod {
                    line: "+18 to Intelligence".into(),
                    kind: ModKind::Explicit,
                },
            ],
            ..Default::default()
        },
        ..Default::default()
    };
    let ranked = rank_item_affixes("Ring 1", &meta, &HashMap::new(), &[], None, adv_raw);

    let imp = ranked
        .iter()
        .find(|r| r.affix_type == AffixType::Implicit)
        .unwrap();
    assert_eq!(imp.mod_tier, None);
    let enc = ranked
        .iter()
        .find(|r| r.affix_type == AffixType::Enchant)
        .unwrap();
    assert_eq!(enc.mod_tier, None);
    let rune = ranked
        .iter()
        .find(|r| r.affix_type == AffixType::Rune)
        .unwrap();
    assert_eq!(rune.mod_tier, None);

    let enchanters = ranked
        .iter()
        .find(|r| r.text == "+65 to maximum Mana")
        .unwrap();
    assert_eq!(enchanters.affix_type, AffixType::Prefix);
    assert_eq!(enchanters.mod_tier, Some(1));
    assert_eq!(enchanters.roll_pct, Some(56));

    let of_enchanter = ranked
        .iter()
        .find(|r| r.text.contains("Mana Regeneration"))
        .unwrap();
    assert_eq!(of_enchanter.affix_type, AffixType::Suffix);
    assert_eq!(of_enchanter.mod_tier, Some(2));

    let trenchant = ranked
        .iter()
        .find(|r| r.text.contains("Physical Damage"))
        .unwrap();
    assert_eq!(trenchant.affix_type, AffixType::Prefix);
    assert_eq!(trenchant.mod_tier, Some(1));

    let eidolon = ranked
        .iter()
        .find(|r| r.text.contains("Energy Shield"))
        .unwrap();
    assert_eq!(eidolon.affix_type, AffixType::Prefix);
    assert_eq!(eidolon.mod_tier, Some(1));

    let of_enchanting = ranked
        .iter()
        .find(|r| r.text.contains("Intelligence"))
        .unwrap();
    assert_eq!(of_enchanting.affix_type, AffixType::Suffix);
    assert_eq!(of_enchanting.mod_tier, Some(3));

    // 2. Beneficial negative cost/delay mods & immunity "cannot" mods must NEVER regress to Downside
    assert!(!is_downside_mod("non-channelling skills cost -8 mana"));
    assert!(!is_downside_mod("skills have -5 mana cost"));
    assert!(!is_downside_mod("-7 to total mana cost of skills"));
    assert!(!is_downside_mod("skills have -4 life cost"));
    assert!(!is_downside_mod(
        "energy shield recharge delay -0.5 seconds"
    ));
    assert!(!is_downside_mod(
        "corrupted blood cannot be inflicted on you"
    ));
    assert!(!is_downside_mod("you cannot be light stunned"));
    assert!(!is_downside_mod("you cannot be heavy stunned"));
    assert!(!is_downside_mod("cannot be knocked back"));
    assert!(!is_downside_mod("your armour cannot be broken"));
    assert!(!is_downside_mod("chaos damage cannot bypass energy shield"));

    // True downsides stay flagged
    assert!(is_downside_mod("-20% to fire resistance"));
    assert!(is_downside_mod("you have -15% to fire resistance"));
    assert!(is_downside_mod("cannot regenerate life"));
}
