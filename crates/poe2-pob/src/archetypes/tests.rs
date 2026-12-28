//! Comprehensive unit tests for `archetypes`.

use super::demand_parse::{is_downside_mod_line, parse_damage_ranges_avg};
use super::live_analysis::{normalize_gem_token, normalize_set, weapon_token_matches};
use super::*;
use std::collections::HashSet;

#[test]
fn embedded_atlas_parses_and_covers_all_27_ascendancies() {
    let atlas = BuildArchetypeAtlas::embedded();
    assert_eq!(atlas.schema_version, 1);
    assert_eq!(atlas.patch, "1.0");
    assert_eq!(atlas.league, "Conquerors of Wraeclast");
    assert!(
        atlas.archetypes.len() >= 30,
        "expected >=30 builds, got {}",
        atlas.archetypes.len()
    );

    let ascs: HashSet<&str> = atlas
        .archetypes
        .iter()
        .map(|a| a.ascendancy.as_str())
        .collect();
    assert_eq!(
        ascs.len(),
        27,
        "expected all 27 PoE 2 1.0 ascendancies covered"
    );

    let sum_share: f64 = atlas.archetypes.iter().map(|a| a.meta_share_pct).sum();
    assert!(
        (95.0..=101.0).contains(&sum_share),
        "meta share sum should be ~99-100%, got {sum_share:.2}%"
    );
}

#[test]
fn detects_eviscerate_master_at_arms_and_flags_missing_weapon_set2_swap() {
    let atlas = BuildArchetypeAtlas::embedded();
    let mut stats = HashMap::new();
    stats.insert("Life".into(), 2600.0);
    stats.insert("Armour".into(), 9500.0);
    stats.insert("FireResist".into(), 75.0);
    stats.insert("ColdResist".into(), 75.0);
    stats.insert("LightningResist".into(), 62.0); // uncapped!
    stats.insert("SpiritUnreserved".into(), 45.0); // unused Spirit!

    let input = BuildDetectionInput {
        class_name: "Duelist".into(),
        ascendancy: "Master at Arms".into(),
        level: 88,
        skill_groups: vec![
            EquippedSkillGroup {
                active_skill: "Eviscerate".into(),
                supports: vec![
                    "Brutality II".into(),
                    "Close Combat I".into(),
                    "Rapid Attacks II".into(),
                ],
                enabled: true,
                weapon_set: Some(1),
                is_main: true,
                ..Default::default()
            },
            EquippedSkillGroup {
                active_skill: "Herald of Blood".into(),
                supports: vec!["Magnified Area I".into()],
                enabled: true,
                weapon_set: None,
                is_main: false,
                ..Default::default()
            },
        ],
        equipped_uniques: vec!["Headhunter".into()],
        allocated_keystones: vec!["Giant's Blood".into()],
        weapon_set1_types: vec!["Two Hand Sword".into()],
        weapon_set2_types: vec![], // Missing Set 2 Greentusk + Engage!
        base_stats: stats,
        ..Default::default()
    };

    let rep = atlas.detect_build_archetype(&input);
    let primary = rep.primary.as_ref().expect("should detect archetype");
    assert_eq!(primary.id, "eviscerate_master_at_arms");
    assert!(
        primary.confidence >= 65.0,
        "expected strong confidence, got {}",
        primary.confidence
    );

    // Clear combo ("Flash-Step -> HoB") should be Active; Boss combo ("Engage -> Eviscerate") should be Partial!
    let clear_c = rep.combos.iter().find(|c| c.role == "clear").unwrap();
    assert_eq!(clear_c.state, ComboState::Active);

    let boss_c = rep.combos.iter().find(|c| c.role == "boss").unwrap();
    assert_eq!(boss_c.state, ComboState::Partial);
    assert!(boss_c.missing_setup.iter().any(|s| s == "Engage"));

    // Weapon Set 2 audit should flag unused Set 2
    let wsa = rep
        .weapon_set_audit
        .as_ref()
        .expect("should have weapon_set_audit");
    assert!(!wsa.swap_configured);
    assert!(
        rep.single_target_tips
            .iter()
            .any(|t| t.kind == "weapon_swap")
    );

    // Defense diagnostics should flag uncapped Lightning Res AND unused 45 Spirit
    assert!(
        rep.defense_sustain_tips
            .iter()
            .any(|t| t.title.contains("Lightning Resistance"))
    );
    assert!(
        rep.defense_sustain_tips
            .iter()
            .any(|t| t.title.contains("unreserved Spirit"))
    );
}

#[test]
fn detects_poisonburst_acolyte_chayula_with_active_clear_and_boss_combos() {
    let atlas = BuildArchetypeAtlas::embedded();
    let mut stats = HashMap::new();
    stats.insert("Life".into(), 1.0);
    stats.insert("EnergyShield".into(), 5200.0);
    stats.insert("Evasion".into(), 8500.0);
    stats.insert("ChaosInoculation".into(), 1.0);

    let input = BuildDetectionInput {
        class_name: "Monk".into(),
        ascendancy: "Acolyte of Chayula".into(),
        level: 94,
        skill_groups: vec![
            EquippedSkillGroup {
                active_skill: "Poisonburst Arrow".into(),
                supports: vec![
                    "Bursting Plague".into(),
                    "Deadly Poison II".into(),
                    "Corrosion".into(),
                ],
                enabled: true,
                weapon_set: Some(1),
                is_main: true,
                ..Default::default()
            },
            EquippedSkillGroup {
                active_skill: "Herald of Plague".into(),
                supports: vec![],
                enabled: true,
                weapon_set: None,
                is_main: false,
                ..Default::default()
            },
            EquippedSkillGroup {
                active_skill: "Archon of Chayula".into(),
                supports: vec![],
                enabled: true,
                weapon_set: None,
                is_main: false,
                ..Default::default()
            },
            EquippedSkillGroup {
                active_skill: "Toxic Growth".into(),
                supports: vec!["Swift Affliction II".into()],
                enabled: true,
                weapon_set: Some(2),
                is_main: false,
                ..Default::default()
            },
            EquippedSkillGroup {
                active_skill: "Despair".into(),
                supports: vec![],
                enabled: true,
                weapon_set: Some(2),
                is_main: false,
                ..Default::default()
            },
            EquippedSkillGroup {
                active_skill: "Ghost Dance".into(),
                supports: vec![],
                enabled: true,
                weapon_set: None,
                is_main: false,
                ..Default::default()
            },
        ],
        equipped_uniques: vec!["Voltaxic Rift".into()],
        allocated_keystones: vec![
            "Chaos Inoculation".into(),
            "Withering Disintegration".into(),
        ],
        weapon_set1_types: vec!["Bow".into()],
        weapon_set2_types: vec!["Bow".into()],
        base_stats: stats,
        ..Default::default()
    };

    let rep = atlas.detect_build_archetype(&input);
    let primary = rep.primary.as_ref().unwrap();
    assert_eq!(primary.id, "poisonburst_acolyte_chayula");
    assert!(primary.confidence >= 85.0);
    assert!(rep.detected_defense_layers.contains(&"ci".to_string()));
    assert!(rep.combos.iter().all(|c| c.state == ComboState::Active));
    assert!(rep.weapon_set_audit.as_ref().unwrap().swap_configured);
}

#[test]
fn detects_shield_wall_warbringer_and_classifies_tower_shield_upgrade_axis() {
    let atlas = BuildArchetypeAtlas::embedded();
    let input = BuildDetectionInput {
        class_name: "Warrior".into(),
        ascendancy: "Warbringer".into(),
        level: 85,
        skill_groups: vec![
            EquippedSkillGroup {
                active_skill: "Shield Wall".into(),
                supports: vec![
                    "Rapid Attacks II".into(),
                    "Magnified Area II".into(),
                    "Ahn's Citadel".into(),
                    "Kaom's Madness".into(),
                ],
                enabled: true,
                weapon_set: Some(1),
                is_main: true,
                ..Default::default()
            },
            EquippedSkillGroup {
                active_skill: "Fortifying Cry".into(),
                supports: vec![
                    "Brutality II".into(),
                    "Raging Cry".into(),
                    "Heavy Swing".into(),
                ],
                enabled: true,
                weapon_set: Some(1),
                is_main: false,
                ..Default::default()
            },
            EquippedSkillGroup {
                active_skill: "Infernal Cry".into(),
                supports: vec!["Tireless".into(), "Raging Cry".into(), "Echoing Cry".into()],
                enabled: true,
                weapon_set: Some(1),
                is_main: false,
                ..Default::default()
            },
            EquippedSkillGroup {
                active_skill: "Sunder".into(),
                supports: vec!["Rapid Attacks II".into()],
                enabled: true,
                weapon_set: Some(1),
                is_main: false,
                ..Default::default()
            },
            EquippedSkillGroup {
                active_skill: "Leap Slam".into(),
                supports: vec!["Rapid Attacks I".into()],
                enabled: true,
                weapon_set: Some(1),
                is_main: false,
                ..Default::default()
            },
            EquippedSkillGroup {
                active_skill: "Shield Charge".into(),
                supports: vec!["Rapid Attacks I".into()],
                enabled: true,
                weapon_set: Some(1),
                is_main: false,
                ..Default::default()
            },
            EquippedSkillGroup {
                active_skill: "War Banner".into(),
                supports: vec!["Daresso's Passion".into()],
                enabled: true,
                weapon_set: Some(1),
                is_main: false,
                ..Default::default()
            },
            EquippedSkillGroup {
                active_skill: "Herald of Ash".into(),
                supports: vec![],
                enabled: true,
                weapon_set: Some(1),
                is_main: false,
                ..Default::default()
            },
        ],
        allocated_keystones: vec!["Resolute Technique".into()],
        weapon_set1_types: vec!["One Hand Mace".into(), "Shield".into()],
        ..Default::default()
    };

    let rep = atlas.detect_build_archetype(&input);
    assert_eq!(rep.primary.as_ref().unwrap().id, "shield_wall_warbringer");
    assert_eq!(rep.combos.len(), 3);
    assert!(
        rep.combos.iter().all(|c| c.state == ComboState::Active),
        "all 3 Shield Wall Warbringer combos must be Active, got {:?}",
        rep.combos
    );
    assert!(rep.weapon_set_audit.is_none());

    let shield_raw = r#"Item Class: Shields
Rarity: Rare
Bastion Aegis
Braced Tower Shield
--------
Armour: 1050 (augmented)
Block chance: 34% (augmented)
--------
Item Level: 82
--------
+120 to maximum Life
42% of Armour also applies to Elemental Damage
+35% to Fire Resistance"#;
    let parsed_shield = ParsedDemandItem::from_clipboard(shield_raw);
    let demand = atlas.match_item_to_archetypes(&parsed_shield);

    assert_eq!(demand.category, "armour.shield");
    assert!(
        demand
            .matches
            .iter()
            .any(|m| m.archetype_id == "shield_wall_warbringer"),
        "high-armour block+ele-armour shield must match Shield Wall Warbringer"
    );
    assert!(
        demand.features.combo_enabler_score >= 0.80,
        "Tower Shield with Armour+Block+ArmourEle+Life should be flagged as Combo-Enabler, got {}",
        demand.features.combo_enabler_score
    );
    assert_eq!(demand.features.primary_role, "Combo-Enabler");

    let focus = atlas.classify_upgrade_focus(&rep, &parsed_shield, 18.0, 22.0, 0.0, 0.0);
    assert!(focus.matched_boss_keys.iter().any(|k| k == "Armour"));

    // Campaign transition (Lv 25 Shield Wall Swap): even if legacy Boneshatter is still
    // socketed, Warbringer with Shield Wall + Infernal Cry + Shield Charge + Herald of Ash
    // must detect Shield Wall Warbringer and flag Fortifying Cry / Sunder+War Banner cleanly.
    let campaign_input = BuildDetectionInput {
        class_name: "Warrior".into(),
        ascendancy: "Warbringer".into(),
        level: 25,
        skill_groups: vec![
            EquippedSkillGroup {
                active_skill: "Shield Wall".into(),
                supports: vec!["Fire Attunement".into(), "Rapid Attacks I".into()],
                enabled: true,
                weapon_set: Some(1),
                is_main: true,
                ..Default::default()
            },
            EquippedSkillGroup {
                active_skill: "Infernal Cry".into(),
                supports: vec!["Tireless".into()],
                enabled: true,
                weapon_set: Some(1),
                is_main: false,
                ..Default::default()
            },
            EquippedSkillGroup {
                active_skill: "Shield Charge".into(),
                supports: vec!["Rapid Attacks I".into()],
                enabled: true,
                weapon_set: Some(1),
                is_main: false,
                ..Default::default()
            },
            EquippedSkillGroup {
                active_skill: "Herald of Ash".into(),
                supports: vec![],
                enabled: true,
                weapon_set: Some(1),
                is_main: false,
                ..Default::default()
            },
            EquippedSkillGroup {
                active_skill: "Shockwave Totem".into(),
                supports: vec!["Urgent Totems I".into()],
                enabled: true,
                weapon_set: Some(1),
                is_main: false,
                ..Default::default()
            },
            EquippedSkillGroup {
                active_skill: "Boneshatter".into(),
                supports: vec!["Impact Shockwave".into(), "Magnified Area I".into()],
                enabled: true,
                weapon_set: Some(1),
                is_main: false,
                ..Default::default()
            },
        ],
        weapon_set1_types: vec!["One Hand Mace".into(), "Shield".into()],
        ..Default::default()
    };
    let camp_rep = atlas.detect_build_archetype(&campaign_input);
    assert_eq!(
        camp_rep.primary.as_ref().unwrap().id,
        "shield_wall_warbringer"
    );
    assert_eq!(camp_rep.combos[0].state, ComboState::Partial); // missing Fortifying Cry
    assert_eq!(camp_rep.combos[0].missing_payoff, vec!["Fortifying Cry"]);
    assert_eq!(camp_rep.combos[1].state, ComboState::Active); // Shield Wall -> Shield Charge
    assert_eq!(camp_rep.combos[2].state, ComboState::Partial); // missing Sunder / War Banner
}

#[test]
fn item_demand_separates_ci_es_boots_from_life_armour_boots_and_scores_enablers() {
    let atlas = BuildArchetypeAtlas::embedded();

    // 1. High-end ES+EV 35% MS boots -> huge demand across CI/ES/EV meta builds!
    let es_boots = r#"Item Class: Boots
Rarity: Rare
Gale Stride
Sekhema Sandals
--------
Evasion Rating: 310 (augmented)
Energy Shield: 195 (augmented)
--------
Item Level: 82
--------
35% increased Movement Speed
+38% to Fire Resistance
+40% to Cold Resistance
+24% to Chaos Resistance"#;

    let es_rep = atlas.match_clipboard_item(es_boots);
    assert!(
        es_rep.features.meta_demand_share >= 0.20,
        "35% MS ES/EV res boots should command >=20% live meta demand, got {:.3}",
        es_rep.features.meta_demand_share
    );
    assert!(es_rep.features.matching_build_count >= 5);
    assert!(
        es_rep
            .matches
            .iter()
            .any(|m| m.archetype_id == "poisonburst_acolyte_chayula"),
        "should match Poisonburst Chayula"
    );
    // Should NOT match pure Life+Armour Titan!
    assert!(
        !es_rep
            .matches
            .iter()
            .any(|m| m.archetype_id == "earthshatter_sunder_titan"),
        "ES/EV boots with 0 Life/Armour must not match pure Life/Armour Titan"
    );

    // 2. Minion Sceptre (Spirit + +4 Minion Skills + Allies in Presence) -> Combo-Enabler!
    let minion_sceptre = r#"Item Class: Sceptres
Rarity: Rare
Soul Baton
Rattling Sceptre
--------
Spirit: 168 (augmented)
--------
Item Level: 81
--------
+4 to Level of all Minion Skills
Allies in your Presence deal 45% increased Damage
Allies in your Presence have 18% increased Attack Speed"#;

    let scep_rep = atlas.match_clipboard_item(minion_sceptre);
    assert_eq!(scep_rep.category, "weapon.sceptre");
    assert!(scep_rep.features.combo_enabler_score >= 0.85);
    assert!(
        scep_rep
            .matches
            .iter()
            .any(|m| m.archetype_id == "minion_army_infernalist")
    );
    assert!(
        scep_rep
            .matches
            .iter()
            .any(|m| m.archetype_id == "minion_storm_mage_lich")
    );

    // 3. Unique build-enabler: Radiant Grief -> matches Ritualist with enabler score 0.95!
    let radiant_grief = r#"Item Class: Helmets
Rarity: Unique
Radiant Grief
Lace Hood
--------
Evasion Rating: 95
--------
Enemies in your Presence are Ignited as though dealt 100 Base Fire Damage
30% increased Light Radius"#;

    let rg_rep = atlas.match_clipboard_item(radiant_grief);
    assert!(rg_rep.is_unique);
    assert!(
        rg_rep
            .matches
            .iter()
            .any(|m| m.archetype_id == "radiant_grief_thorns_ritualist")
    );
    assert!(rg_rep.features.combo_enabler_score >= 0.90);

    // 4. Junk boots with NO Movement Speed and downside resistance -> zero demand!
    let junk_boots = r#"Item Class: Boots
Rarity: Rare
Rusted Greaves
Iron Greaves
--------
Armour: 45
--------
Item Level: 55
--------
-15% to Fire Resistance
+12 to maximum Life
8% reduced Movement Speed"#;

    let junk_rep = atlas.match_clipboard_item(junk_boots);
    assert_eq!(junk_rep.features.matching_build_count, 0);
    assert!(junk_rep.features.meta_demand_share < 0.01);

    // 5. Verify v0.6 feature vector is finite and bounded
    let v06 = es_rep.features.v06_feature_array();
    assert_eq!(v06.len(), 6);
    assert!(v06.iter().all(|x| x.is_finite() && *x >= 0.0 && *x <= 1.5));
}

#[test]
fn high_pdps_2h_sword_and_stat_stack_ring_score_high_demand() {
    let atlas = BuildArchetypeAtlas::embedded();

    // Master at Arms 2H Sword (+Melee, High pDPS, Attack Speed)
    let sword = r#"Item Class: Two Hand Swords
Rarity: Rare
Cataclysm Edge
Broad Greatsword
--------
Physical Damage: 240-410 (augmented)
Attacks per Second: 1.45 (augmented)
--------
Item Level: 82
--------
145% increased Physical Damage
+5 to Level of all Melee Skills
22% increased Attack Speed"#;

    let sw_rep = atlas.match_clipboard_item(sword);
    assert_eq!(sw_rep.category, "weapon.twosword");
    assert_eq!(sw_rep.matches[0].archetype_id, "eviscerate_master_at_arms");
    assert!(
        sw_rep.features.meta_demand_share >= 0.15,
        "Master at Arms 2H sword should have huge live meta demand, got {:.3}",
        sw_rep.features.meta_demand_share
    );
    assert_eq!(sw_rep.features.primary_role, "Boss / Single-Target");

    // Gemling Attribute-Stacking Ring (All Attributes + Int + Dex + Ele Res)
    let stat_ring = r#"Item Class: Rings
Rarity: Rare
Vortex Band
Breach Ring
--------
Item Level: 82
--------
+24 to all Attributes
+34 to Intelligence
+32 to Dexterity
+36% to Fire Resistance
+35% to Cold Resistance"#;

    let ring_rep = atlas.match_clipboard_item(stat_ring);
    assert!(
        ring_rep
            .matches
            .iter()
            .any(|m| m.archetype_id == "stat_stack_twister_gemling"),
        "stat-stack ring must match Gemling Legionnaire"
    );
    assert!(ring_rep.features.combo_enabler_score >= 0.80);
}

#[test]
fn normalizes_dynamic_spectre_companion_names_and_detects_stormweaver_mom_sigil_swap() {
    let atlas = BuildArchetypeAtlas::embedded();

    // 1. Dynamic Spectre & Companion token matching
    let minion_input = BuildDetectionInput {
        class_name: "Witch".into(),
        ascendancy: "Infernalist".into(),
        level: 90,
        skill_groups: vec![
            EquippedSkillGroup {
                active_skill: "Skeletal Arsonist".into(),
                supports: vec!["Feeding Frenzy II".into(), "Muster".into()],
                enabled: true,
                weapon_set: Some(1),
                is_main: true,
                ..Default::default()
            },
            EquippedSkillGroup {
                active_skill: "Spectre: Vaal Guard".into(),
                supports: vec!["Elemental Army".into()],
                enabled: true,
                weapon_set: Some(1),
                is_main: false,
                ..Default::default()
            },
            EquippedSkillGroup {
                active_skill: "Flame Wall".into(),
                supports: vec![],
                enabled: true,
                weapon_set: Some(1),
                is_main: false,
                ..Default::default()
            },
            EquippedSkillGroup {
                active_skill: "Raging Spirits".into(),
                supports: vec![],
                enabled: true,
                weapon_set: None,
                is_main: false,
                ..Default::default()
            },
            EquippedSkillGroup {
                active_skill: "Summon Infernal Hound".into(),
                supports: vec![],
                enabled: true,
                weapon_set: None,
                is_main: false,
                ..Default::default()
            },
            EquippedSkillGroup {
                active_skill: "Pain Offering".into(),
                supports: vec![],
                enabled: true,
                weapon_set: Some(2),
                is_main: false,
                ..Default::default()
            },
        ],
        equipped_uniques: vec!["Trenchtimbre".into()],
        allocated_keystones: vec!["Necromantic Talisman".into()],
        weapon_set1_types: vec!["Sceptre".into(), "Shield".into()],
        weapon_set2_types: vec!["Sceptre".into(), "Focus".into()],
        ..Default::default()
    };
    let min_rep = atlas.detect_build_archetype(&minion_input);
    assert_eq!(
        min_rep.primary.as_ref().unwrap().id,
        "minion_army_infernalist"
    );
    assert!(min_rep.combos.iter().all(|c| c.state == ComboState::Active));

    // 2. Stormweaver with Archmage + Spark + Living Lightning + MoM + EB missing Set 2 Sigil
    let mut sw_stats = HashMap::new();
    sw_stats.insert("EnergyShield".into(), 1200.0);
    sw_stats.insert("Mana".into(), 5800.0);
    sw_stats.insert("Life".into(), 1.0);
    sw_stats.insert("ChaosInoculation".into(), 1.0);
    let sw_input = BuildDetectionInput {
        class_name: "Sorceress".into(),
        ascendancy: "Stormweaver".into(),
        level: 92,
        skill_groups: vec![
            EquippedSkillGroup {
                active_skill: "Spark".into(),
                supports: vec!["Living Lightning II".into(), "Spell Echo".into()],
                enabled: true,
                weapon_set: Some(1),
                is_main: true,
                ..Default::default()
            },
            EquippedSkillGroup {
                active_skill: "Archmage".into(),
                supports: vec![],
                enabled: true,
                weapon_set: None,
                is_main: false,
                ..Default::default()
            },
            EquippedSkillGroup {
                active_skill: "Orb of Storms".into(),
                supports: vec![],
                enabled: true,
                weapon_set: Some(1),
                is_main: false,
                ..Default::default()
            },
        ],
        equipped_uniques: vec!["Dream Fragments".into()],
        allocated_keystones: vec![
            "Mind Over Matter".into(),
            "Eldritch Battery".into(),
            "Chaos Inoculation".into(),
        ],
        weapon_set1_types: vec!["Wand".into(), "Focus".into()],
        weapon_set2_types: vec![],
        base_stats: sw_stats,
        ..Default::default()
    };
    let sw_rep = atlas.detect_build_archetype(&sw_input);
    assert_eq!(
        sw_rep.primary.as_ref().unwrap().id,
        "spark_arc_comet_stormweaver"
    );
    assert!(sw_rep.detected_defense_layers.contains(&"mom".to_string()));
    assert!(sw_rep.detected_defense_layers.contains(&"ci".to_string()));
    // Boss combo missing Sigil/Tempest/CoC Comet should emit high/medium single-target gap tip!
    assert!(
        sw_rep
            .single_target_tips
            .iter()
            .any(|t| t.kind == "combo_gap")
    );
    assert!(
        sw_rep
            .single_target_tips
            .iter()
            .any(|t| t.kind == "weapon_swap")
    );
}

#[test]
fn minion_mods_do_not_pollute_player_life_or_spell_damage() {
    let raw = r#"Item Class: Sceptres
Rarity: Rare
Bone Idol
Rattling Sceptre
--------
Spirit: 145
--------
Item Level: 78
--------
+3 to Level of all Minion Skills
Minions have +120 to maximum Life
Allies in your Presence deal 40% increased Damage"#;
    let parsed = ParsedDemandItem::from_clipboard(raw);
    assert!(parsed.affixes.contains_key("minion_lvls"));
    assert!(parsed.affixes.contains_key("minion_dmg"));
    assert!(
        !parsed.affixes.contains_key("life"),
        "minion life must not count as player life"
    );
    assert!(
        !parsed.affixes.contains_key("spell_dmg"),
        "ally damage must not count as player spell_dmg"
    );
}

#[test]
fn trap_dagger_ritualist_ring_and_crit_jewel_match_expected_archetypes() {
    let atlas = BuildArchetypeAtlas::embedded();

    // 1. Infiltrator Trap/Crit Dagger
    let dagger = r#"Item Class: Daggers
Rarity: Rare
Night Fang
Kris
--------
Physical Damage: 95-190 (augmented)
Attacks per Second: 1.60
--------
Item Level: 81
--------
+4 to Level of all Skill Gems
35% increased Critical Hit Chance
+38% to Critical Damage Bonus"#;
    let dag_rep = atlas.match_clipboard_item(dagger);
    assert_eq!(dag_rep.category, "weapon.dagger");
    assert!(
        dag_rep
            .matches
            .iter()
            .any(|m| m.archetype_id == "shrapnel_dart_trap_infiltrator")
    );

    // 2. Radiant Grief Ritualist Light Radius + Rarity + Res Ring
    let rg_ring = r#"Item Class: Rings
Rarity: Rare
Dawn Halo
Gold Ring
--------
Item Level: 80
--------
+95 to maximum Life
24% increased Light Radius
32% increased Rarity of Items found
+38% to Fire Resistance
+36% to Cold Resistance"#;
    let rg_rep = atlas.match_clipboard_item(rg_ring);
    assert!(
        rg_rep
            .matches
            .iter()
            .any(|m| m.archetype_id == "radiant_grief_thorns_ritualist")
    );
    assert!(rg_rep.features.combo_enabler_score >= 0.75);

    // 3. Endgame Crit + ES Jewel
    let jewel = r#"Item Class: Jewels
Rarity: Rare
Dread Prism
Sapphire
--------
Item Level: 82
--------
18% increased maximum Energy Shield
+18% to Critical Damage Bonus
16% increased Critical Hit Chance
6% increased Attack Speed"#;
    let j_rep = atlas.match_clipboard_item(jewel);
    assert_eq!(j_rep.category, "jewel");
    assert!(j_rep.features.matching_build_count >= 3);
    assert_eq!(j_rep.features.primary_role, "Boss / Single-Target");
}

#[test]
fn clipboard_parity_handles_relic_evasion_block_alt_ctrl_c_dual_mods_and_reduced_cdr() {
    let atlas = BuildArchetypeAtlas::embedded();

    // 1. Rarity: Relic (foil unique) matches key_uniques just like Unique
    let relic_rg = r#"Item Class: Helmets
Rarity: Relic
Radiant Grief
Lace Hood
--------
Evasion: 95
--------
Enemies in your Presence are Ignited as though dealt 100 Base Fire Damage"#;
    let relic_parsed = ParsedDemandItem::from_clipboard(relic_rg);
    assert!(relic_parsed.is_unique);
    assert!(relic_parsed.affixes.contains_key("evasion"));
    let relic_rep = atlas.match_item_to_archetypes(&relic_parsed);
    assert!(
        relic_rep
            .matches
            .iter()
            .any(|m| m.archetype_id == "radiant_grief_thorns_ritualist")
    );

    // 2. Short "Evasion:", case-insensitive "Block Chance:", and NO double-counting of block
    let shield_no_mod = r#"Item Class: Shields
Rarity: Rare
Iron Ward
Braced Tower Shield
--------
Block Chance: 25% (augmented)
Armour: 600 (augmented)
Evasion: 240
--------
+90 to maximum Life"#;
    let shield_with_mod = r#"Item Class: Shields
Rarity: Rare
Iron Ward
Braced Tower Shield
--------
Block Chance: 25% (augmented)
Armour: 600 (augmented)
Evasion: 240
--------
+45% increased Block chance
+90 to maximum Life"#;
    let p_no = ParsedDemandItem::from_clipboard(shield_no_mod);
    let p_yes = ParsedDemandItem::from_clipboard(shield_with_mod);
    assert!(p_no.affixes.contains_key("evasion"));
    assert!(
        (p_no.affixes["block"] - 0.5).abs() < 1e-6,
        "expected (25-15)/20 = 0.5, got {}",
        p_no.affixes["block"]
    );
    assert!(
        (p_yes.affixes["block"] - p_no.affixes["block"]).abs() < 1e-6,
        "local block mod must not double-count on top of Block Chance header: {} vs {}",
        p_yes.affixes["block"],
        p_no.affixes["block"]
    );

    // 3. Alt+Ctrl+C parenthesized damage ranges
    let avg = parse_damage_ranges_avg("Adds 14(12-16) to 28(24-31) Fire Damage to Attacks");
    assert!((avg - 21.0).abs() < 1e-6, "expected 21.0, got {avg}");

    // 4. Dual resistances, dual attributes, Alt+Ctrl+C flat damage, and reduced CDR downside
    let ring = r#"Item Class: Rings
Rarity: Rare
Storm Loop
Breach Ring
--------
Item Level: 82
--------
Adds 14(12-16) to 28(24-31) Fire Damage to Attacks
+16% to Fire and Cold Resistances
+16% to Fire and Chaos Resistances
+25 to Dexterity and Intelligence
15% reduced Cooldown Recovery Rate"#;
    let parsed_ring = ParsedDemandItem::from_clipboard(ring);
    assert!(
        (parsed_ring.affixes["flat_atk"] - (21.0 / 28.0)).abs() < 1e-6,
        "Alt+Ctrl+C flat damage should average 14..28 = 21, got {:?}",
        parsed_ring.affixes.get("flat_atk")
    );
    assert!(
        (parsed_ring.affixes["ele_res"] - (48.0 / 85.0)).abs() < 1e-6,
        "dual resists should total 48% ele_res, got {:?}",
        parsed_ring.affixes.get("ele_res")
    );
    assert!(
        (parsed_ring.affixes["chaos_res"] - (16.0 / 28.0)).abs() < 1e-6,
        "Fire and Chaos dual resist should populate chaos_res, got {:?}",
        parsed_ring.affixes.get("chaos_res")
    );
    assert!(parsed_ring.affixes.contains_key("dex"));
    assert!(parsed_ring.affixes.contains_key("int"));
    assert!(
        !parsed_ring.affixes.contains_key("cdr"),
        "reduced Cooldown Recovery Rate must be treated as a downside"
    );
    assert!(is_downside_mod_line("15% reduced cooldown recovery rate"));
    assert!(!is_downside_mod_line("10% reduced cooldown duration"));
}

#[test]
fn exact_weapon_matching_serde_defaults_and_non_negative_sqrt() {
    // 1. All newly persisted structs support #[serde(default)] from `{}`
    let _: BuildArchetypeReport = serde_json::from_str("{}").unwrap();
    let _: ItemDemandReport = serde_json::from_str("{}").unwrap();
    let _: UpgradeAxisFocus = serde_json::from_str("{}").unwrap();
    let _: ComboStatus = serde_json::from_str("{}").unwrap();
    let _: OptimizationTip = serde_json::from_str("{}").unwrap();
    let _: WeaponSetAudit = serde_json::from_str("{}").unwrap();
    let _: ArchetypeMatch = serde_json::from_str("{}").unwrap();
    let _: ItemArchetypeDemand = serde_json::from_str("{}").unwrap();
    let _: ItemDemandFeatures = serde_json::from_str("{}").unwrap();

    // 2. Exact weapon-type matching: Crossbow must NOT match Bow, Quarterstaff must NOT match Staff
    //    and negative meta_share_pct must never produce NaN.
    let mut mini_atlas = BuildArchetypeAtlas::embedded().clone();
    mini_atlas
        .archetypes
        .retain(|a| a.id == "poisonburst_acolyte_chayula" || a.id == "spark_arc_comet_stormweaver");
    mini_atlas.archetypes[0].meta_share_pct = -3.0;

    let bow_input = BuildDetectionInput {
        class_name: "Monk".into(),
        ascendancy: "Acolyte of Chayula".into(),
        level: 90,
        skill_groups: vec![EquippedSkillGroup {
            active_skill: "Poisonburst Arrow".into(),
            enabled: true,
            is_main: true,
            ..Default::default()
        }],
        weapon_set1_types: vec!["Bow".into()],
        ..Default::default()
    };
    let xbow_input = BuildDetectionInput {
        weapon_set1_types: vec!["Crossbow".into()],
        ..bow_input.clone()
    };
    let bow_rep = mini_atlas.detect_build_archetype(&bow_input);
    let xbow_rep = mini_atlas.detect_build_archetype(&xbow_input);
    let bow_conf = bow_rep.primary.as_ref().unwrap().confidence;
    let xbow_conf = xbow_rep.primary.as_ref().unwrap().confidence;
    assert!(bow_conf.is_finite() && xbow_conf.is_finite());
    assert!(
        bow_conf > xbow_conf + 3.0,
        "Crossbow must not receive Bow weapon-type bonus: bow={bow_conf}, xbow={xbow_conf}"
    );

    let boots = r#"Item Class: Boots
Rarity: Rare
Test Stride
Sekhema Sandals
--------
Energy Shield: 200
--------
35% increased Movement Speed
+40% to Fire Resistance
+40% to Cold Resistance"#;
    let demand = mini_atlas.match_clipboard_item(boots);
    assert!(demand.features.meta_demand_share.is_finite());
}

#[test]
fn homebrew_unlisted_warbringer_does_not_hallucinate_shield_wall_and_gets_live_analysis() {
    let atlas = BuildArchetypeAtlas::embedded();

    // 1. Legacy static input with ONLY Warbringer ascendancy & unlisted skills (0 matched atlas skills/uniques)
    let static_homebrew = BuildDetectionInput {
        class_name: "Warrior".into(),
        ascendancy: "Warbringer".into(),
        level: 80,
        skill_groups: vec![
            EquippedSkillGroup {
                active_skill: "Rolling Slam".into(),
                enabled: true,
                is_main: true,
                socket_group_index: 1,
                ..Default::default()
            },
            EquippedSkillGroup {
                active_skill: "Seismic Cry".into(),
                enabled: true,
                socket_group_index: 2,
                ..Default::default()
            },
        ],
        weapon_set1_types: vec!["Two Hand Mace".into()],
        ..Default::default()
    };
    let static_rep = atlas.detect_build_archetype(&static_homebrew);
    assert!(
        static_rep.primary.is_none(),
        "Ascendancy-only homebrew build must NOT hallucinate an atlas archetype, got {:?}",
        static_rep.primary
    );
    assert!(static_rep.candidates.is_empty());

    // 2. Live PoB 2 input for the SAME homebrew Warbringer build: zero atlas hallucination,
    //    real tag-derived combos (Warcry Empower + Phys Curse alignment), and live sensitivity priorities!
    let mut base_stats = HashMap::new();
    base_stats.insert("Life".into(), 2900.0);
    base_stats.insert("Armour".into(), 12000.0);
    base_stats.insert("FireResist".into(), 75.0);
    base_stats.insert("ColdResist".into(), 75.0);
    base_stats.insert("LightningResist".into(), 58.0);
    base_stats.insert("ChaosResist".into(), -20.0);

    let live_homebrew = BuildDetectionInput {
        class_name: "Warrior".into(),
        ascendancy: "Warbringer".into(),
        level: 80,
        weapon_set1_types: vec!["Two Hand Mace".into()],
        base_stats,
        live_skills: vec![
            LiveSkill {
                name: "Rolling Slam".into(),
                socket_group_index: 1,
                weapon_set: 1,
                is_main: true,
                include_in_full_dps: true,
                full_dps_count: 1.0,
                skill_types: vec![
                    "Slam".into(),
                    "Attack".into(),
                    "Area".into(),
                    "Melee".into(),
                    "Physical".into(),
                ],
                dps: 65000.0,
                average_damage: 45000.0,
                damage_shares: DamageShares {
                    phys: 1.0,
                    ..Default::default()
                },
                ..Default::default()
            },
            LiveSkill {
                name: "Seismic Cry".into(),
                socket_group_index: 2,
                weapon_set: 0,
                skill_types: vec!["Warcry".into(), "EmpowersOtherSkill".into(), "Area".into()],
                ..Default::default()
            },
            LiveSkill {
                name: "Vulnerability".into(),
                socket_group_index: 3,
                weapon_set: 0,
                skill_types: vec!["Hex".into(), "AppliesCurse".into(), "Physical".into()],
                ..Default::default()
            },
        ],
        stat_sensitivities: vec![
            StatSensitivity {
                key: "all_lvls".into(),
                label: "+1 All Skill Levels".into(),
                unit: "+1 Level of All Skills".into(),
                dps_pct: 14.5,
                ehp_pct: 0.0,
                max_hit_pct: 0.0,
            },
            StatSensitivity {
                key: "phys_dmg".into(),
                label: "+40% Phys Damage".into(),
                unit: "+40% Phys Damage".into(),
                dps_pct: 12.2,
                ehp_pct: 0.0,
                max_hit_pct: 0.0,
            },
            StatSensitivity {
                key: "atk_spd".into(),
                label: "+15% Attack Speed".into(),
                unit: "+15% Attack Speed".into(),
                dps_pct: 9.8,
                ehp_pct: 0.0,
                max_hit_pct: 0.0,
            },
            StatSensitivity {
                key: "ele_res".into(),
                label: "+25% Ele Res".into(),
                unit: "+25% Ele Res".into(),
                dps_pct: 0.0,
                ehp_pct: 19.4,
                max_hit_pct: 0.0,
            },
            StatSensitivity {
                key: "life".into(),
                label: "+100 Max Life".into(),
                unit: "+100 max Life".into(),
                dps_pct: 0.0,
                ehp_pct: 4.8,
                max_hit_pct: 4.8,
            },
        ],
        ..Default::default()
    };

    let live_rep = atlas.detect_build_archetype(&live_homebrew);
    assert!(
        live_rep.candidates.is_empty(),
        "Homebrew Warbringer must not match Shield Wall Warbringer in candidates, got {:?}",
        live_rep.candidates
    );
    let prim = live_rep
        .primary
        .as_ref()
        .expect("live build primary synthesized");
    assert_eq!(prim.id, "live_build");
    assert!(prim.name.contains("Rolling Slam"));
    assert!(!prim.name.contains("Shield Wall"));

    assert!(
        live_rep.combos.iter().any(|c| c.state == ComboState::Active
            && c.name.contains("Seismic Cry")
            && c.name.contains("Rolling Slam")),
        "expected Warcry Empower combo discovered from tags, got {:?}",
        live_rep.combos
    );
    assert!(
        live_rep.combos.iter().any(|c| c.state == ComboState::Active
            && c.name.contains("Vulnerability")
            && c.mechanics.contains("100% Physical")),
        "expected Vulnerability curse match combo, got {:?}",
        live_rep.combos
    );
    assert!(
        live_rep
            .single_target_tips
            .iter()
            .any(|t| t.title.contains("+1 All Skill Levels") && t.title.contains("+14.5%")),
        "expected live sensitivity DPS scaler tip, got {:?}",
        live_rep.single_target_tips
    );
    assert!(
        live_rep
            .defense_sustain_tips
            .iter()
            .any(|t| t.title.contains("Lightning Resistance")),
        "expected uncapped Lightning Res tip"
    );
    assert!(
        live_rep
            .defense_sustain_tips
            .iter()
            .any(|t| t.title.contains("+25% Ele Res")),
        "expected live defensive sensitivity scaler"
    );
}

#[test]
fn shield_wall_fortifying_infernal_sunder_banner_discovered_purely_from_pob2_tags() {
    // Use an EMPTY atlas (zero JSON archetypes!) to prove 100% zero-JSON mechanic discovery!
    let empty_atlas = BuildArchetypeAtlas {
        schema_version: 1,
        patch: "1.0".into(),
        league: "Test".into(),
        snapshot_date: "2026-12-24".into(),
        total_ladder_chars: 0,
        archetypes: Vec::new(),
    };

    let input = BuildDetectionInput {
        class_name: "Warrior".into(),
        ascendancy: "Warbringer".into(),
        level: 85,
        allocated_keystones: vec!["Anvil's Weight".into()],
        weapon_set1_types: vec!["One Hand Mace".into(), "Shield".into()],
        live_skills: vec![
            LiveSkill {
                name: "Shield Wall".into(),
                socket_group_index: 1,
                weapon_set: 1,
                is_main: true,
                include_in_full_dps: true,
                full_dps_count: 3.0,
                skill_types: vec![
                    "Wall".into(),
                    "Attack".into(),
                    "Area".into(),
                    "Melee".into(),
                    "Duration".into(),
                    "ShieldSkill".into(),
                    "Physical".into(),
                ],
                armour_break: 420.0,
                dps: 120000.0,
                average_damage: 45000.0,
                damage_shares: DamageShares {
                    phys: 0.80,
                    fire: 0.20,
                    ..Default::default()
                },
                ..Default::default()
            },
            LiveSkill {
                name: "Fortifying Cry".into(),
                socket_group_index: 2,
                weapon_set: 1,
                skill_types: vec![
                    "Warcry".into(),
                    "EmpowersOtherSkill".into(),
                    "Area".into(),
                    "Physical".into(),
                ],
                ..Default::default()
            },
            LiveSkill {
                name: "Infernal Cry".into(),
                socket_group_index: 3,
                weapon_set: 1,
                skill_types: vec![
                    "Warcry".into(),
                    "EmpowersOtherSkill".into(),
                    "Area".into(),
                    "Fire".into(),
                ],
                ..Default::default()
            },
            LiveSkill {
                name: "Sunder".into(),
                socket_group_index: 4,
                weapon_set: 1,
                skill_types: vec![
                    "Slam".into(),
                    "Attack".into(),
                    "Area".into(),
                    "Melee".into(),
                    "ConsumesFullyBrokenArmour".into(),
                    "Physical".into(),
                ],
                dps: 85000.0,
                damage_shares: DamageShares {
                    phys: 1.0,
                    ..Default::default()
                },
                ..Default::default()
            },
            LiveSkill {
                name: "War Banner".into(),
                socket_group_index: 5,
                weapon_set: 1,
                skill_types: vec![
                    "Banner".into(),
                    "Area".into(),
                    "Duration".into(),
                    "Buff".into(),
                ],
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    let rep = empty_atlas.analyze_live_build(&input);
    assert!(
        rep.combos.iter().any(|c| c.state == ComboState::Active
            && c.matched_setup.contains(&"Shield Wall".to_string())
            && c.matched_payoff.contains(&"Fortifying Cry".to_string())),
        "expected Wall -> Fortifying Cry / Infernal Cry shatter combo, got {:?}",
        rep.combos
    );
    assert!(
        rep.combos.iter().any(|c| c.state == ComboState::Active
            && c.matched_setup.contains(&"Shield Wall".to_string())
            && c.matched_payoff.contains(&"Sunder".to_string())
            && c.name.contains("Armour Break")),
        "expected Armour Break -> Sunder combo, got {:?}",
        rep.combos
    );
    assert!(
        rep.combos.iter().any(|c| c.state == ComboState::Active
            && c.matched_setup.contains(&"Fortifying Cry".to_string())
            && c.matched_setup.contains(&"Infernal Cry".to_string())
            && c.name.contains("Warcry Empower")),
        "expected Warcry Empower combo, got {:?}",
        rep.combos
    );
    assert!(
        rep.combos.iter().any(|c| c.state == ComboState::Active
            && c.matched_setup.contains(&"War Banner".to_string())
            && c.name.contains("Banner")),
        "expected War Banner combo, got {:?}",
        rep.combos
    );
}

#[test]
fn unlinked_cast_on_critical_comet_is_flagged_partial_and_linked_is_active() {
    let atlas = BuildArchetypeAtlas::embedded();

    // 1. Live mode: Cast on Critical in group 2, Comet in group 3 (UNLINKED!)
    let unlinked_live = BuildDetectionInput {
        class_name: "Monk".into(),
        ascendancy: "Invoker".into(),
        level: 88,
        live_skills: vec![
            LiveSkill {
                name: "Ice Strike".into(),
                socket_group_index: 1,
                is_main: true,
                skill_types: vec!["Attack".into(), "Melee".into(), "Cold".into()],
                dps: 95000.0,
                freeze_buildup: 45.0,
                damage_shares: DamageShares {
                    cold: 0.85,
                    phys: 0.15,
                    ..Default::default()
                },
                ..Default::default()
            },
            LiveSkill {
                name: "Cast on Critical".into(),
                socket_group_index: 2,
                skill_types: vec!["Meta".into(), "Triggers".into(), "Persistent".into()],
                ..Default::default()
            },
            LiveSkill {
                name: "Comet".into(),
                socket_group_index: 3, // DIFFERENT socket group!
                triggered_by: None,
                skill_types: vec!["Spell".into(), "Area".into(), "Cold".into()],
                dps: 40000.0,
                damage_shares: DamageShares {
                    cold: 1.0,
                    ..Default::default()
                },
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let rep_unlinked = atlas.analyze_live_build(&unlinked_live);
    let trig_unlinked = rep_unlinked
        .combos
        .iter()
        .find(|c| c.name.contains("Cast on Critical"))
        .expect("should emit trigger combo status");
    assert_eq!(
        trig_unlinked.state,
        ComboState::Partial,
        "unlinked Cast on Critical + Comet must NEVER be Active, got {trig_unlinked:?}"
    );
    assert!(
        trig_unlinked
            .mechanics
            .contains("NO linked triggered skill"),
        "mechanics should explain unlinked socket group: {}",
        trig_unlinked.mechanics
    );
    assert!(
        rep_unlinked
            .single_target_tips
            .iter()
            .any(|t| t.kind == "combo_gap" && t.title.contains("Unlinked")),
        "should emit high-severity unlinked trigger tip"
    );

    // 2. Live mode: Cast on Critical and Comet in the SAME socket group (group 2) -> Active!
    let mut linked_live = unlinked_live;
    linked_live.live_skills[2].socket_group_index = 2;
    linked_live.live_skills[2].triggered_by = Some("Cast on Critical".into());
    linked_live.live_skills[2]
        .skill_types
        .push("Triggered".into());
    let rep_linked = atlas.analyze_live_build(&linked_live);
    let trig_linked = rep_linked
        .combos
        .iter()
        .find(|c| c.name.contains("Cast on Critical"))
        .expect("should emit linked trigger combo");
    assert_eq!(trig_linked.state, ComboState::Active);
    assert!(trig_linked.matched_payoff.contains(&"Comet".to_string()));

    // 3. Static atlas link-aware check: unlinked CoC (group 2) + Comet (group 3) must NOT be Active
    let unlinked_static = BuildDetectionInput {
        class_name: "Monk".into(),
        ascendancy: "Invoker".into(),
        level: 88,
        skill_groups: vec![
            EquippedSkillGroup {
                active_skill: "Ice Strike".into(),
                is_main: true,
                enabled: true,
                socket_group_index: 1,
                ..Default::default()
            },
            EquippedSkillGroup {
                active_skill: "Cast on Critical".into(),
                enabled: true,
                socket_group_index: 2,
                ..Default::default()
            },
            EquippedSkillGroup {
                active_skill: "Comet".into(),
                enabled: true,
                socket_group_index: 3,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let static_rep = atlas.detect_build_archetype(&unlinked_static);
    let coc_combo = static_rep
        .combos
        .iter()
        .find(|c| c.name.contains("CoC"))
        .expect("Invoker atlas has CoC combo");
    assert_eq!(
        coc_combo.state,
        ComboState::Partial,
        "static atlas must flag unlinked CoC + Comet as Partial, got {coc_combo:?}"
    );
}

#[test]
fn requires_charges_without_generator_and_mismatched_curse_flag_real_gaps() {
    let atlas = BuildArchetypeAtlas::embedded();
    let input = BuildDetectionInput {
        class_name: "Monk".into(),
        ascendancy: "Invoker".into(),
        level: 82,
        live_skills: vec![
            LiveSkill {
                name: "Flicker Strike".into(),
                socket_group_index: 1,
                is_main: true,
                skill_types: vec![
                    "Attack".into(),
                    "Melee".into(),
                    "RequiresCharges".into(),
                    "SkillConsumesPowerChargesOnUse".into(),
                    "Physical".into(),
                ],
                dps: 140000.0,
                damage_shares: DamageShares {
                    phys: 1.0,
                    ..Default::default()
                },
                ..Default::default()
            },
            LiveSkill {
                name: "Conductivity".into(),
                socket_group_index: 2,
                skill_types: vec!["Hex".into(), "AppliesCurse".into(), "Lightning".into()],
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    let rep = atlas.analyze_live_build(&input);
    let ch_combo = rep
        .combos
        .iter()
        .find(|c| c.name.contains("Charge Loop"))
        .expect("should flag RequiresCharges gap");
    assert_eq!(ch_combo.state, ComboState::Partial);
    assert!(ch_combo.matched_setup.is_empty());
    assert!(!ch_combo.missing_setup.is_empty());
    assert!(
        rep.single_target_tips
            .iter()
            .any(|t| t.severity == "high" && t.title.contains("requires charges"))
    );

    let curse_combo = rep
        .combos
        .iter()
        .find(|c| c.name.contains("Mismatched Curse"))
        .expect("should flag Conductivity on 100% Physical build");
    assert_eq!(curse_combo.state, ComboState::Partial);
    assert!(curse_combo.mechanics.contains("Vulnerability"));
}

#[test]
fn buckler_and_greentusk_weapon_matching_and_auto_sensitivity_targets_work() {
    let uniques = normalize_set(&["Greentusk".to_string()]);
    assert!(weapon_token_matches(
        "greentusk",
        &["Two Hand Sword"],
        &uniques
    ));
    assert!(weapon_token_matches(
        "buckler",
        &["Painted Buckler"],
        &HashSet::new()
    ));
    assert!(!weapon_token_matches("bow", &["Crossbow"], &HashSet::new()));
    assert!(!weapon_token_matches(
        "staff",
        &["Quarterstaff"],
        &HashSet::new()
    ));

    let sens = vec![
        StatSensitivity {
            key: "all_lvls".into(),
            label: "+1 All Skill Levels".into(),
            unit: "+1 Level of All Skills".into(),
            dps_pct: 16.7,
            ehp_pct: 0.0,
            max_hit_pct: 0.0,
        },
        StatSensitivity {
            key: "phys_dmg".into(),
            label: "+40% Phys Damage".into(),
            unit: "+40% Phys Damage".into(),
            dps_pct: 18.4,
            ehp_pct: 0.0,
            max_hit_pct: 0.0,
        },
        StatSensitivity {
            key: "atk_spd".into(),
            label: "+15% Attack Speed".into(),
            unit: "+15% Attack Speed".into(),
            dps_pct: 11.1,
            ehp_pct: 0.0,
            max_hit_pct: 0.0,
        },
        StatSensitivity {
            key: "ele_res".into(),
            label: "+25% Ele Res".into(),
            unit: "+25% Ele Res".into(),
            dps_pct: 0.0,
            ehp_pct: 26.1,
            max_hit_pct: 0.0,
        },
        StatSensitivity {
            key: "block".into(),
            label: "+10% Block Chance".into(),
            unit: "+10% Block Chance".into(),
            dps_pct: 0.0,
            ehp_pct: 15.6,
            max_hit_pct: 0.0,
        },
        StatSensitivity {
            key: "life".into(),
            label: "+100 Max Life".into(),
            unit: "+100 max Life".into(),
            dps_pct: 0.0,
            ehp_pct: 10.8,
            max_hit_pct: 10.8,
        },
    ];
    let mut stats = HashMap::new();
    stats.insert("FireResist".into(), 41.0);
    stats.insert("FireResistMax".into(), 75.0);

    let wep_targets = auto_target_affixes_from_sensitivities("Weapon 1", &sens, &stats, &[]);
    assert_eq!(wep_targets[0], "Physical Damage");
    assert!(wep_targets.contains(&"+Skill Levels".to_string()));
    assert!(wep_targets.contains(&"Attack Speed".to_string()));

    let boot_targets = auto_target_affixes_from_sensitivities("Boots", &sens, &stats, &[]);
    assert_eq!(boot_targets[0], "Movement Speed");
    assert!(boot_targets.contains(&"Elemental Resistances".to_string()));
    assert!(boot_targets.contains(&"Maximum Life".to_string()));
}

#[test]
fn standalone_traps_and_self_enabling_ailment_supports_do_not_emit_false_warnings() {
    let atlas = BuildArchetypeAtlas::embedded();
    let input = BuildDetectionInput {
        class_name: "Ranger".into(),
        ascendancy: "Deadeye".into(),
        level: 82,
        live_skills: vec![
            LiveSkill {
                name: "Lightning Arrow".into(),
                socket_group_index: 1,
                is_main: true,
                skill_types: vec!["Attack".into(), "Projectile".into(), "Lightning".into()],
                linked_supports: vec!["Innervate".into()],
                shock_chance: 35.0,
                dps: 85_000.0,
                damage_shares: DamageShares {
                    lightning: 0.9,
                    phys: 0.1,
                    ..Default::default()
                },
                ..Default::default()
            },
            LiveSkill {
                name: "Shrapnel Trap".into(),
                socket_group_index: 2,
                skill_types: vec![
                    "Trap".into(),
                    "TriggersOtherSkill".into(),
                    "Triggers".into(),
                ],
                dps: 12_000.0,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let rep = atlas.analyze_live_build(&input);
    assert!(
        !rep.combos.iter().any(|c| c.name.contains("Unlinked Meta")),
        "standalone Traps with TriggersOtherSkill must NOT trigger Unlinked Meta warning"
    );
    assert!(
        !rep.combos
            .iter()
            .any(|c| c.state == ComboState::Partial && c.name.contains("Shock")),
        "1-button Lightning Arrow + Innervate inflicts Shock itself and must NOT flag Partial"
    );
}

#[test]
fn r07_normalizes_summon_spectre_tamed_companion_and_guards_demand_mods() {
    assert_eq!(normalize_gem_token("Summon Spectre"), "spectre");
    assert_eq!(normalize_gem_token("Summon Spectre: Vaal Guard"), "spectre");
    assert_eq!(
        normalize_gem_token("Tamed Companion: Dire Wolf"),
        "companion"
    );
    assert_eq!(normalize_gem_token("Tamed Companion"), "companion");

    // +Element Skills routes to spell_lvls (not all_lvls), and taken/recoup/leech/reflect
    // do NOT pollute spell_dmg; local weapon Adds X to Y Damage does NOT inflate flat_atk.
    let wand = "\
Item Class: Wands
Rarity: Rare
Storm Branch
Attuned Wand
--------
Item Level: 80
--------
+4 to Level of all Lightning Skills
10% of Fire Damage taken Recouped as Life
Leeches 5% of Cold Damage as Life
Reflects 25 Lightning Damage to Attackers
Adds 12 to 24 Fire Damage";
    let parsed = ParsedDemandItem::from_clipboard(wand);
    assert!(
        parsed.affixes.contains_key("spell_lvls"),
        "expected +Lightning Skills -> spell_lvls"
    );
    assert!(
        !parsed.affixes.contains_key("all_lvls"),
        "+Lightning Skills must not route to universal all_lvls"
    );
    assert!(
        !parsed.affixes.contains_key("spell_dmg"),
        "taken/recoup/leech/reflect must not inflate spell_dmg"
    );
    assert!(
        !parsed.affixes.contains_key("flat_atk"),
        "local weapon Adds damage must not inflate flat_atk"
    );
    assert!(
        parsed.affixes.contains_key("leech"),
        "Cold Damage leech should route to leech"
    );
}

#[test]
fn r9_5_dualstring_bow_and_flail_claw_ringmail_classify_before_ring() {
    let dualstring = "\
Rarity: Rare
Storm Song
Dualstring Bow
--------
Physical Damage: 80-150
Attacks per Second: 1.40
--------
+3 to Level of all Projectile Skills";
    let parsed_bow = ParsedDemandItem::from_clipboard(dualstring);
    assert_eq!(
        parsed_bow.category, "weapon.bow",
        "Dualstring Bow must classify as weapon.bow, not accessory.ring"
    );

    let ringmail = "\
Rarity: Rare
Iron Guard
Ringmail Coat
--------
Armour: 420
--------
+90 to maximum Life";
    let parsed_mail = ParsedDemandItem::from_clipboard(ringmail);
    assert_eq!(parsed_mail.category, "armour.chest");

    let flail =
        "Item Class: Flails\nRarity: Rare\nGrim Flail\nSpiked Flail\n--------\n+50 to Strength";
    assert_eq!(
        ParsedDemandItem::from_clipboard(flail).category,
        "weapon.flail"
    );

    let claw =
        "Item Class: Claws\nRarity: Rare\nBlood Talon\nImperial Claw\n--------\n+50 to Dexterity";
    assert_eq!(
        ParsedDemandItem::from_clipboard(claw).category,
        "weapon.claw"
    );

    let ring = "Rarity: Rare\nVortex Loop\nBreach Ring\n--------\n+50 to maximum Life";
    assert_eq!(
        ParsedDemandItem::from_clipboard(ring).category,
        "accessory.ring"
    );
}
