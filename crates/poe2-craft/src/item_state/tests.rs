use super::range_match::extract_rolled_numbers;
use super::*;
use crate::data::{
    CraftBase, CraftMod, CraftPool, CraftPoolExport, CraftRune, CraftRuneSlot, ModPoolKind,
};
use std::collections::HashMap;

#[test]
fn multiline_status_sections_parse_flags_and_do_not_leak_explicits() {
    let raw = "\
Item Class: Rings
Rarity: Rare
Mirror Band
Ruby Ring
--------
Item Level: 82
--------
+80 to maximum Life
--------
Split
Mirrored
Corrupted
Note: ~price 50 divine
";
    let st = CraftItemState::parse(raw, None);
    assert!(st.corrupted);
    assert!(st.mirrored);
    assert!(!st.is_craftable());
    assert_eq!(st.explicit_mods.len(), 1);
    assert_eq!(st.explicit_mods[0].line, "+80 to maximum Life");
}

#[test]
fn plain_ctrl_c_merges_multiline_hybrid_and_stores_rare_caps() {
    let mut export = CraftPoolExport::default();
    export.bases.push(CraftBase {
        name: "Cultist Greathammer".into(),
        item_type: "Two Hand Mace".into(),
        tags: vec![
            "mace".into(),
            "weapon".into(),
            "two_hand_weapon".into(),
            "default".into(),
        ],
        max_prefixes: 3,
        max_suffixes: 3,
        ..Default::default()
    });
    export.bases.push(CraftBase {
        name: "Dusk Ring".into(),
        item_type: "Ring".into(),
        tags: vec!["ring".into(), "default".into()],
        max_prefixes: 4,
        max_suffixes: 2,
        ..Default::default()
    });
    export.mods.push(CraftMod {
        id: "PhysHybrid3".into(),
        pool: ModPoolKind::Item,
        affix: "Prefix".into(),
        name: "Squire's".into(),
        group: "LocalPhysicalDamagePercentAndAccuracyRating".into(),
        level: 23,
        stats: vec![
            "(30-39)% increased Physical Damage".into(),
            "+(41-60) to Accuracy Rating".into(),
        ],
        weight_keys: vec!["weapon".into(), "default".into()],
        weight_vals: vec![1, 0],
        mod_tags: vec![],
        added_tags: vec![],
        trade_hashes: vec![],
    });
    let pool = CraftPool::from_export(export);

    let raw_hybrid = "\
Item Class: Two Hand Maces
Rarity: Rare
Test Maul
Cultist Greathammer
--------
Item Level: 82
--------
35% increased Physical Damage
+52 to Accuracy Rating
";
    let st = CraftItemState::parse(raw_hybrid, Some(&pool));
    assert_eq!(
        st.explicit_mods.len(),
        1,
        "2-line Squire's must merge into 1 explicit mod"
    );
    assert_eq!(st.explicit_mods[0].mod_id.as_deref(), Some("PhysHybrid3"));
    assert_eq!((st.open_prefixes, st.open_suffixes), (2, 3));

    // Magic Dusk Ring: max=(2, 0) while rare_max=(4, 2)!
    let magic_dusk = "\
Item Class: Rings
Rarity: Magic
Rotund Dusk Ring
--------
Item Level: 82
--------
+1 Prefix Modifier allowed (implicit)
-1 Suffix Modifier allowed (implicit)
--------
+110 to maximum Life
";
    let st_dusk = CraftItemState::parse(magic_dusk, Some(&pool));
    assert_eq!((st_dusk.max_prefixes, st_dusk.max_suffixes), (2, 0));
    assert_eq!(
        (st_dusk.rare_max_prefixes, st_dusk.rare_max_suffixes),
        (4, 2)
    );
    assert_eq!(
        (st_dusk.rare_open_prefixes(), st_dusk.rare_open_suffixes()),
        (3, 2)
    );
}

#[test]
fn advanced_match_uses_bounds_pool_filter_stat_fallback_and_tier_rank() {
    let mut export = CraftPoolExport::default();
    export.bases.push(CraftBase {
        name: "Ruby Ring".into(),
        item_type: "Ring".into(),
        tags: vec!["ring".into(), "default".into()],
        max_prefixes: 3,
        max_suffixes: 3,
        ..Default::default()
    });
    // Low-level wrong-name collision at iLv 2 vs actual iLv 75 mod found via stat-line fallback!
    export.mods.push(CraftMod {
        id: "LifeLowWrongName".into(),
        pool: ModPoolKind::Item,
        affix: "Prefix".into(),
        name: "SharedName".into(),
        group: "IncreasedLife".into(),
        level: 2,
        stats: vec!["+(10-15) to maximum Life".into()],
        weight_keys: vec!["ring".into(), "default".into()],
        weight_vals: vec![1, 0],
        mod_tags: vec![],
        added_tags: vec![],
        trade_hashes: vec![],
    });
    export.mods.push(CraftMod {
        id: "LifeHighReal".into(),
        pool: ModPoolKind::Item,
        affix: "Prefix".into(),
        name: "OtherName".into(),
        group: "IncreasedLife".into(),
        level: 75,
        stats: vec!["+(140-159) to maximum Life".into()],
        weight_keys: vec!["ring".into(), "default".into()],
        weight_vals: vec![1, 0],
        mod_tags: vec![],
        added_tags: vec![],
        trade_hashes: vec![],
    });
    // Veiled mod sharing stat/name with Item mod must pick ModPoolKind::Veiled on Desecrated header!
    export.mods.push(CraftMod {
        id: "VeiledLifeDesec".into(),
        pool: ModPoolKind::Veiled,
        affix: "Prefix".into(),
        name: "Ulaman's".into(),
        group: "AbyssLife".into(),
        level: 65,
        stats: vec!["+(70-90) to maximum Life".into()],
        weight_keys: vec!["ring".into(), "default".into()],
        weight_vals: vec![1, 0],
        mod_tags: vec!["ulaman_mod".into()],
        added_tags: vec![],
        trade_hashes: vec![],
    });
    let pool = CraftPool::from_export(export);

    let raw = "\
Item Class: Rings
Rarity: Rare
Test Band
Ruby Ring
--------
Item Level: 82
--------
{ Prefix Modifier \"SharedName\" (Tier: 1) }
+150(140-159) to maximum Life
{ Desecrated Prefix Modifier \"Ulaman's\" (Tier: 1) }
+80(70-90) to maximum Life (desecrated)
";
    let st = CraftItemState::parse(raw, Some(&pool));
    assert_eq!(st.explicit_mods[0].mod_id.as_deref(), Some("LifeHighReal"));
    assert_eq!(
        st.explicit_mods[0].tier_ilvl,
        Some(75),
        "must NOT pick iLv 2 collision!"
    );
    assert_eq!(
        st.explicit_mods[1].mod_id.as_deref(),
        Some("VeiledLifeDesec")
    );
    assert_eq!(st.explicit_mods[1].tier_ilvl, Some(65));
}

#[test]
fn triggered_bloodmark_plain_copy_and_negative_rolls_and_multiline_runes_and_3_socket_bases() {
    // 1. Triggered Bloodmark plain-copy fallback (even without CraftPool!)
    let bm_raw = "\
Item Class: Belts
Rarity: Rare
Blood Sash
Heavy Belt
--------
Item Level: 82
--------
Trigger Blood Nova when you use a Life Flask
";
    let st_bm = CraftItemState::parse(bm_raw, None);
    assert!(st_bm.has_bloodmarked_skill());
    assert!(
        st_bm
            .safety_warnings()
            .iter()
            .any(|w| w.code == "BLOODMARK_RUNEFORGE_HAZARD")
    );

    // 2. Negative stat rolls preserve leading '-'
    assert_eq!(
        extract_rolled_numbers("-20% to Fire Resistance"),
        vec![-20.0]
    );
    assert_eq!(
        extract_rolled_numbers("Adds -10 to -5 Damage"),
        vec![-10.0, -5.0]
    );
    assert_eq!(
        extract_rolled_numbers("10-20% increased Damage"),
        vec![10.0, 20.0]
    );

    // 3. Multi-line Rune counting & 3-socket Kalguuran base
    let mut export = CraftPoolExport::default();
    export.bases.push(CraftBase {
        name: "Kalguuran Forgehammer".into(),
        item_type: "One Hand Mace".into(),
        implicit: "Has 3 Sockets".into(),
        socket_limit: 3,
        max_prefixes: 3,
        max_suffixes: 3,
        ..Default::default()
    });
    export.runes.push(CraftRune {
        name: "Amanamu's Gaze".into(),
        slots: HashMap::from([(
            "boots".into(),
            CraftRuneSlot {
                stats: vec![
                    "1% increased Movement Speed per 15 Spirit, up to a maximum of 40%".into(),
                    "Other Modifiers to Movement Speed except for Sprinting do not apply".into(),
                ],
                ..Default::default()
            },
        )]),
    });
    let pool = CraftPool::from_export(export);

    let raw_3sock = "\
Item Class: One Hand Maces
Rarity: Rare
Forge Crusher
Kalguuran Forgehammer
--------
Quality: +20%
Sockets: S S
--------
Item Level: 82
--------
Has 3 Sockets (implicit)
--------
1% increased Movement Speed per 15 Spirit, up to a maximum of 40% (rune)
Other Modifiers to Movement Speed except for Sprinting do not apply (rune)
--------
+80 to maximum Life
";
    let st_3 = CraftItemState::parse(raw_3sock, Some(&pool));
    assert_eq!(st_3.max_sockets, 3);
    assert_eq!(
        st_3.filled_rune_sockets, 1,
        "2-line rune must count as 1 filled socket!"
    );
    assert_eq!(st_3.empty_sockets, 1);
}

#[test]
fn parser_audit_regression_fixes_reminders_uniques_sockets_desecrated_and_dual_tags() {
    let pool = crate::solver::tests::build_m3_test_pool();

    // 1. Alt+Ctrl+C `(reminder)` lines inside Enchants/Implicits/Runes/Explicits must NOT
    //    drop Anoints/Enchants/Implicits or pollute explicit mod text, AND bare unrevealed
    //    `Desecrated Prefix` directly after a revealed mod must NOT be swallowed!
    let adv_raw = "\
Item Class: Rings
Rarity: Rare
Test Loop
Ruby Ring
--------
Sockets: S S (augmented)
Block Chance: 26%
Evasion: 185
Radius: Large
Limited to: 1
--------
Item Level: 82
--------
{ Enchant Modifier }
Allocates Inspiring Ally (enchant)
(Damage increases to Minions also affect you)
--------
{ Implicit Modifier }
+25(20-30)% to Fire Resistance (implicit)
(Resists Fire Damage)
--------
{ Prefix Modifier \"Vigorous\" (Tier: 1) }
+145(140-159) to maximum Life
(Life is restored by Flasks)
Desecrated Suffix
";
    let st = CraftItemState::parse(adv_raw, Some(&pool));
    assert_eq!(
        st.sockets, 2,
        "Sockets: S S (augmented) must count 2 sockets, not 3"
    );
    assert_eq!(
        st.anoint.as_deref(),
        Some("Inspiring Ally"),
        "Reminder line must not drop Anoint/Enchant"
    );
    assert_eq!(
        st.implicit_lines.len(),
        1,
        "Reminder line must not drop Implicit"
    );
    assert_eq!(
        st.explicit_mods.len(),
        2,
        "Bare Desecrated Suffix after revealed mod must NOT be swallowed"
    );
    assert_eq!(st.explicit_mods[0].line, "+145 to maximum Life");
    assert!(st.explicit_mods[1].is_unrevealed_desecrated);
    assert_eq!(st.explicit_mods[1].slot, AffixSlot::Suffix);

    // 2. Bare `{ Desecrated Prefix }` header (without word "Modifier") accepted!
    let bare_desec_hdr = "\
Item Class: Rings
Rarity: Rare
Bare Loop
Ruby Ring
--------
Item Level: 82
--------
{ Desecrated Prefix }
";
    let st_bare = CraftItemState::parse(bare_desec_hdr, Some(&pool));
    assert_eq!(st_bare.explicit_mods.len(), 1);
    assert!(st_bare.explicit_mods[0].is_unrevealed_desecrated);
    assert_eq!(st_bare.explicit_mods[0].slot, AffixSlot::Prefix);

    // 3. Alt+Ctrl+C Unique keeps explicit mods, AND plain Unique flavor text does NOT leak into explicits!
    let uniq_adv = "\
Item Class: Rings
Rarity: Unique
Dream Fragments
Sapphire Ring
--------
Item Level: 82
--------
{ Implicit Modifier }
+25(20-30)% to Cold Resistance (implicit)
--------
{ Unique Modifier }
20% increased maximum Mana
Cannot be Chilled
--------
\"Sleep is a fragile kingdom.\"
";
    let st_ua = CraftItemState::parse(uniq_adv, Some(&pool));
    assert_eq!(st_ua.rarity, ItemRarity::Unique);
    assert!(
        st_ua
            .explicit_mods
            .iter()
            .any(|m| m.line.contains("maximum Mana")),
        "Alt+Ctrl+C Unique must preserve explicit mods, got {:?}",
        st_ua.explicit_mods
    );
    assert!(
        !st_ua
            .explicit_mods
            .iter()
            .any(|m| m.line.contains("fragile kingdom")),
        "Unique flavor text must NOT leak into explicits"
    );

    let uniq_plain = "\
Item Class: Rings
Rarity: Unique
Dream Fragments
Sapphire Ring
--------
Item Level: 82
--------
+25% to Cold Resistance (implicit)
--------
20% increased maximum Mana
Cannot be Chilled
--------
Sleep is a fragile kingdom.
All dreams fade at dawn.
";
    let st_up = CraftItemState::parse(uniq_plain, Some(&pool));
    assert_eq!(
        st_up.explicit_mods.len(),
        2,
        "Plain Unique flavor prose must not leak into explicits: {:?}",
        st_up.explicit_mods
    );

    // 4. Dual `(desecrated) (fractured)` tags preserve BOTH flags cleanly!
    let dual_raw = "\
Item Class: Rings
Rarity: Rare
Dual Band
Ruby Ring
--------
Item Level: 82
--------
+150 to maximum Life (desecrated) (fractured)
";
    let st_dual = CraftItemState::parse(dual_raw, Some(&pool));
    assert_eq!(st_dual.explicit_mods.len(), 1);
    assert!(st_dual.explicit_mods[0].is_fractured);
    assert!(st_dual.explicit_mods[0].is_desecrated);
    assert_eq!(st_dual.explicit_mods[0].line, "+150 to maximum Life");

    // 5. PoE 2 single-line `Requires: Level 16, 17 Str, 17 Dex` must never leak into explicits.
    let req_raw = "\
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
    let st_req = CraftItemState::parse(req_raw, Some(&pool));
    assert!(
        !st_req
            .explicit_mods
            .iter()
            .any(|m| m.line.starts_with("Requires:")),
        "PoE 2 `Requires:` line must not leak into explicit_mods: {:?}",
        st_req.explicit_mods
    );
    // Magic items resolve exact mods and never emit the Rare-only Whittling hybrid banner!
    assert!(
        !st_req.hybrid_ambiguous,
        "Magic item must never trigger hybrid_ambiguous: {:?}",
        st_req.hybrid_warning
    );
    assert!(st_req.hybrid_warning.is_none());
}

#[test]
fn rare_3_prefix_unambiguous_and_whittling_dominance_avoid_alt_ctrl_c() {
    // Build a focused exact-range pool covering Magic title resolution, Rare Body Armour
    // standalone vs hybrid decomposition, and Rare Weapon overflow + Whittling dominance.
    let mut export = CraftPoolExport {
        pob_version: "0.27.0-hybrid-solver-test".into(),
        ..Default::default()
    };
    export.bases = vec![
        CraftBase {
            id: "BodyStr1".into(),
            name: "Titan Plate".into(),
            item_type: "Body Armour".into(),
            tags: vec![
                "default".into(),
                "armour".into(),
                "body_armour".into(),
                "str_armour".into(),
            ],
            max_prefixes: 3,
            max_suffixes: 3,
            ..Default::default()
        },
        CraftBase {
            id: "BodyStrDex1".into(),
            name: "Vagabond Armour".into(),
            item_type: "Body Armour".into(),
            tags: vec![
                "default".into(),
                "armour".into(),
                "body_armour".into(),
                "str_dex_armour".into(),
            ],
            max_prefixes: 3,
            max_suffixes: 3,
            ..Default::default()
        },
        CraftBase {
            id: "TwoHandMace1".into(),
            name: "Cultist Greathammer".into(),
            item_type: "Two Handed Mace".into(),
            tags: vec![
                "default".into(),
                "weapon".into(),
                "two_hand_weapon".into(),
                "mace".into(),
            ],
            max_prefixes: 3,
            max_suffixes: 3,
            ..Default::default()
        },
    ];
    let mk_mod =
        |id: &str, affix: &str, name: &str, group: &str, level: u8, stats: Vec<&str>, tag: &str| {
            CraftMod {
                id: id.into(),
                pool: ModPoolKind::Item,
                affix: affix.into(),
                name: name.into(),
                group: group.into(),
                level,
                stats: stats.into_iter().map(str::to_string).collect(),
                weight_keys: vec![tag.into(), "default".into()],
                weight_vals: vec![1000, 0],
                mod_tags: Vec::new(),
                added_tags: Vec::new(),
                trade_hashes: Vec::new(),
            }
        };
    export.mods = vec![
        // Armour standalone & hybrid prefixes
        mk_mod(
            "LifeT1",
            "Prefix",
            "Vigorous",
            "IncreasedLife",
            70,
            vec!["+(120-139) to maximum Life"],
            "body_armour",
        ),
        mk_mod(
            "LifeT4",
            "Prefix",
            "Stout",
            "IncreasedLife",
            40,
            vec!["+(80-99) to maximum Life"],
            "body_armour",
        ),
        mk_mod(
            "ArmPctT1",
            "Prefix",
            "Unconquerable",
            "DefencesPercent",
            72,
            vec!["(80-100)% increased Armour"],
            "str_armour",
        ),
        mk_mod(
            "ArmPctT4",
            "Prefix",
            "Fortified",
            "DefencesPercent",
            42,
            vec!["(50-67)% increased Armour"],
            "str_armour",
        ),
        mk_mod(
            "ArmFlatT1",
            "Prefix",
            "Impenetrable",
            "BaseLocalDefences",
            68,
            vec!["+(100-130) to Armour"],
            "str_armour",
        ),
        mk_mod(
            "ArmHybT1",
            "Prefix",
            "Fencer's",
            "BaseLocalDefencesAndLife",
            45,
            vec!["(25-35)% increased Armour", "+(25-35) to maximum Life"],
            "str_armour",
        ),
        // Magic Vagabond Armour exact affixes
        mk_mod(
            "BullyT6",
            "Prefix",
            "Bully's",
            "ArmEvaLife",
            8,
            vec![
                "(8-12)% increased Armour and Evasion",
                "+(5-9) to maximum Life",
            ],
            "str_dex_armour",
        ),
        mk_mod(
            "BullyT1",
            "Prefix",
            "Champion's",
            "ArmEvaLife",
            60,
            vec![
                "(30-42)% increased Armour and Evasion",
                "+(30-42) to maximum Life",
            ],
            "str_dex_armour",
        ),
        mk_mod(
            "LizardT10",
            "Suffix",
            "of the Lizard",
            "LifeRegen",
            5,
            vec!["(2.0-3.5) Life Regeneration per second"],
            "armour",
        ),
        mk_mod(
            "LizardT1",
            "Suffix",
            "of the Phoenix",
            "LifeRegen",
            75,
            vec!["(45-60) Life Regeneration per second"],
            "armour",
        ),
        mk_mod(
            "FireResT1",
            "Suffix",
            "of Tzteosh",
            "FireResistance",
            82,
            vec!["+(41-45)% to Fire Resistance"],
            "default",
        ),
        // Weapon Phys / Hybrid Phys+Acc + Low-iLv Suffix
        mk_mod(
            "PhysT1",
            "Prefix",
            "Merciless",
            "LocalPhysicalDamagePercent",
            82,
            vec!["(170-179)% increased Physical Damage"],
            "weapon",
        ),
        mk_mod(
            "PhysT2",
            "Prefix",
            "Tyrannical",
            "LocalPhysicalDamagePercent",
            73,
            vec!["(155-169)% increased Physical Damage"],
            "weapon",
        ),
        mk_mod(
            "PhysLow",
            "Prefix",
            "Heavy",
            "LocalPhysicalDamagePercent",
            1,
            vec!["(40-49)% increased Physical Damage"],
            "weapon",
        ),
        mk_mod(
            "HybSquire",
            "Prefix",
            "Squire's",
            "LocalPhysicalDamagePercentAndAccuracyRating",
            23,
            vec![
                "(30-39)% increased Physical Damage",
                "+(41-60) to Accuracy Rating",
            ],
            "weapon",
        ),
        mk_mod(
            "HybEmp",
            "Prefix",
            "Emperor's",
            "LocalPhysicalDamagePercentAndAccuracyRating",
            60,
            vec![
                "(40-50)% increased Physical Damage",
                "+(41-60) to Accuracy Rating",
            ],
            "weapon",
        ),
        mk_mod(
            "WeapRegen",
            "Suffix",
            "of the Newt",
            "LifeRegen",
            5,
            vec!["(2.0-3.5) Life Regeneration per second"],
            "weapon",
        ),
    ];
    let pool = CraftPool::from_export(export);

    // 1. Magic item title resolves exact mod IDs, tier ranks (T2/T2 in this 2-tier pool), and zero ambiguity!
    let magic_chest = "\
Item Class: Body Armours
Rarity: Magic
Bully's Vagabond Armour of the Lizard
--------
Requires: Level 16, 17 Str, 17 Dex
--------
Item Level: 28
--------
9% increased Armour and Evasion
+7 to maximum Life
2.9 Life Regeneration per second
";
    let st_mag = CraftItemState::parse(magic_chest, Some(&pool));
    assert!(!st_mag.hybrid_ambiguous);
    assert_eq!(st_mag.explicit_mods.len(), 2);
    assert_eq!(
        st_mag.explicit_mods[0].affix_name.as_deref(),
        Some("Bully's")
    );
    assert_eq!(st_mag.explicit_mods[0].tier_rank, Some(2));
    assert_eq!(st_mag.explicit_mods[0].tier_ilvl, Some(8));
    assert_eq!(
        st_mag.explicit_mods[1].affix_name.as_deref(),
        Some("of the Lizard")
    );
    assert_eq!(st_mag.explicit_mods[1].tier_rank, Some(2));
    assert_eq!(st_mag.explicit_mods[1].tier_ilvl, Some(5));

    // 2. Rare Body Armour with 3 prefixes (+135 Life, +92% Armour, +120 flat Armour):
    //    `other_prefixes == 1` rules out 3-mod split and rolls exceed hybrid max -> ONLY Case 2 fits -> ZERO ambiguity!
    let three_prefix_chest = "\
Item Class: Body Armours
Rarity: Rare
Iron Shell
Titan Plate
--------
Item Level: 82
--------
+135 to maximum Life
92% increased Armour
+120 to Armour
+42% to Fire Resistance
";
    let st_chest = CraftItemState::parse(three_prefix_chest, Some(&pool));
    assert!(
        !st_chest.hybrid_ambiguous,
        "3-prefix Rare Body Armour with standalone rolls outside hybrid range must not require Alt+Ctrl+C: {:?}",
        st_chest.hybrid_warning
    );
    assert_eq!(st_chest.explicit_mods[0].tier_rank, Some(1));

    // 3. Rare Body Armour with ONLY 2 prefixes (+125 Life, +92% Armour) where a 3-prefix split
    //    (Stout 80-99 + Fencer's 25-35 = 105-134 Life; Fortified 50-67 + Fencer's 25-35 = 75-102% Armour)
    //    IS mathematically possible -> honestly stays flagged hybrid_ambiguous!
    let two_prefix_ambig = "\
Item Class: Body Armours
Rarity: Rare
Border Shell
Titan Plate
--------
Item Level: 82
--------
+125 to maximum Life
92% increased Armour
+42% to Fire Resistance
";
    let st_ambig = CraftItemState::parse(two_prefix_ambig, Some(&pool));
    assert!(
        st_ambig.hybrid_ambiguous,
        "Genuine 2-prefix vs 3-prefix hybrid overlap must stay flagged!"
    );

    // 4. Rare Mace with genuinely ambiguous Prefix (208% Phys + 55 Acc -> Merciless+Squire's iLv 23 OR Tyrannical+Emperor's iLv 60)
    //    PLUS an unambiguous Suffix (2.9 Life Regen iLv 5):
    //    - hybrid_ambiguous stays true (Fracture/Prefix count still guarded!)
    //    - hybrid_min_possible_ilvl == Some(23) (NOT iLv 1 Heavy, since 49 + 50 < 208!)
    //    - Dextral Suffix Erasure ignores Prefix ambiguity -> deterministic!
    //    - Plain Whittling sees Suffix iLv 5 < 23 strictly dominates -> deterministic!
    let mace_with_low_suf = "\
Item Class: Two Hand Maces
Rarity: Rare
Skull Crusher
Cultist Greathammer
--------
Item Level: 82
--------
208% increased Physical Damage
+55 to Accuracy Rating
2.9 Life Regeneration per second
+42% to Fire Resistance
";
    let st_mace = CraftItemState::parse(mace_with_low_suf, Some(&pool));
    assert!(st_mace.hybrid_ambiguous);
    assert_eq!(st_mace.hybrid_ambiguous_slot, Some(AffixSlot::Prefix));
    assert_eq!(st_mace.hybrid_min_possible_ilvl, Some(23));

    let dex = st_mace.whittling_with_erasure_target(AffixSlot::Suffix);
    assert!(
        !dex.is_ambiguous,
        "Dextral Suffix Erasure must ignore Prefix ambiguity: {dex:?}"
    );
    assert_eq!(dex.target_ilvl, Some(5));

    let all_w = st_mace.whittling_target();
    assert!(
        !all_w.is_ambiguous,
        "Unambiguous iLv 5 Suffix strictly below min possible Prefix iLv 23 must make Whittling deterministic: {all_w:?}"
    );
    assert_eq!(all_w.target_ilvl, Some(5));
}

#[test]
fn r02_01_base_implicit_grants_skill_and_mixed_implicits_never_leak_bloodmarked() {
    let shield_raw = "\
Item Class: Shields
Rarity: Rare
Aegis Wall
Tower Shield
--------
Item Level: 82
--------
Grants Skill: Raise Shield
+15% to Fire Resistance (implicit)
--------
+80 to maximum Life
+40% to Cold Resistance
";
    let st = CraftItemState::parse(shield_raw, None);
    assert!(
        !st.has_bloodmarked_skill(),
        "Raise Shield must NOT trigger Bloodmarked hazard"
    );
    assert_eq!(
        st.explicit_mods.len(),
        2,
        "Implicits must not leak into explicits: {:?}",
        st.explicit_mods
    );
    assert_eq!(st.implicit_lines.len(), 2);

    for skill in ["Parry", "Spear Throw", "Shrapnel Trap"] {
        let raw = format!(
            "Item Class: Spears\nRarity: Rare\nPike\nIron Spear\n--------\nItem Level: 80\n--------\nGrants Skill: {skill}\n--------\n+50 to Accuracy Rating\n"
        );
        let s = CraftItemState::parse(&raw, None);
        assert!(
            !s.has_bloodmarked_skill(),
            "{skill} must not be Bloodmarked"
        );
        assert_eq!(s.explicit_mods.len(), 1);
        assert_eq!(s.implicit_lines, vec![format!("Grants Skill: {skill}")]);
    }

    // Real Bloodmarked skill on Amulet MUST still trigger Bloodmarked hazard!
    let bm_amulet = "\
Item Class: Amulets
Rarity: Rare
Crimson Charm
Solar Amulet
--------
Item Level: 82
--------
Grants Skill: Impurity
+80 to maximum Life
";
    let st_bm = CraftItemState::parse(bm_amulet, None);
    assert!(st_bm.has_bloodmarked_skill());
    assert_eq!(st_bm.explicit_mods.len(), 2);
}

#[test]
fn r02_02_05_06_07_10_11_cross_slot_hybrid_catalyst_ties_nonadj_magic_and_headers() {
    let mut export = CraftPoolExport {
        bases: vec![
            CraftBase {
                name: "Titan Plate".into(),
                item_type: "Body Armour".into(),
                tags: vec![
                    "default".into(),
                    "armour".into(),
                    "body_armour".into(),
                    "str_armour".into(),
                ],
                max_prefixes: 3,
                max_suffixes: 3,
                ..Default::default()
            },
            CraftBase {
                name: "Breach Ring".into(),
                item_type: "Ring".into(),
                tags: vec!["default".into(), "ring".into()],
                max_prefixes: 3,
                max_suffixes: 3,
                ..Default::default()
            },
            CraftBase {
                name: "Fists of Stone".into(),
                item_type: "Gloves".into(),
                tags: vec![
                    "default".into(),
                    "armour".into(),
                    "gloves".into(),
                    "dex_int_armour".into(),
                ],
                max_prefixes: 3,
                max_suffixes: 3,
                ..Default::default()
            },
            CraftBase {
                name: "Ruby".into(),
                item_type: "Jewel".into(),
                tags: vec!["default".into(), "jewel".into()],
                max_prefixes: 2,
                max_suffixes: 2,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let mk = |id: &str,
              pool: ModPoolKind,
              affix: &str,
              name: &str,
              group: &str,
              level: u8,
              stats: Vec<&str>,
              tag: &str,
              mtags: Vec<&str>| CraftMod {
        id: id.into(),
        pool,
        affix: affix.into(),
        name: name.into(),
        group: group.into(),
        level,
        stats: stats.into_iter().map(str::to_string).collect(),
        weight_keys: vec![tag.into(), "default".into()],
        weight_vals: vec![1, 0],
        mod_tags: mtags.into_iter().map(str::to_string).collect(),
        added_tags: vec![],
        trade_hashes: vec![],
    };
    export.mods = vec![
        // R02-02: Prefix hybrid (% Armour + Stun Threshold) vs Prefix % Armour + Suffix +Stun Threshold
        mk(
            "ArmPctT1",
            ModPoolKind::Item,
            "Prefix",
            "Unconquerable",
            "DefencesPercent",
            70,
            vec!["(80-100)% increased Armour"],
            "str_armour",
            vec!["defences"],
        ),
        mk(
            "ArmPctT3",
            ModPoolKind::Item,
            "Prefix",
            "Fortified",
            "DefencesPercent",
            45,
            vec!["(60-79)% increased Armour"],
            "str_armour",
            vec!["defences"],
        ),
        mk(
            "ArmStunHyb",
            ModPoolKind::Item,
            "Prefix",
            "Sturdy",
            "LocalArmourAndStunThreshold",
            30,
            vec!["(14-20)% increased Armour", "+(14-24) to Stun Threshold"],
            "str_armour",
            vec!["defences"],
        ),
        mk(
            "StunSuf",
            ModPoolKind::Item,
            "Suffix",
            "of Anchoring",
            "StunThreshold",
            20,
            vec!["+(14-30) to Stun Threshold"],
            "armour",
            vec![],
        ),
        // R02-06: Breach Ring Life tier + R02-07/10 Prefix & Suffix Rarity overlap
        mk(
            "RingLifeT1",
            ModPoolKind::Item,
            "Prefix",
            "Vigorous",
            "IncreasedLife",
            68,
            vec!["+(100-119) to maximum Life"],
            "ring",
            vec!["life"],
        ),
        mk(
            "RarityPre",
            ModPoolKind::Item,
            "Prefix",
            "Dragon's",
            "ItemFoundRarityIncrease",
            60,
            vec!["(20-25)% increased Rarity of Items found"],
            "ring",
            vec![],
        ),
        mk(
            "RaritySuf",
            ModPoolKind::Item,
            "Suffix",
            "of Excavation",
            "ItemFoundRarityIncreaseSuffix",
            45,
            vec!["(20-25)% increased Rarity of Items found"],
            "ring",
            vec![],
        ),
        // R02-07: Non-adjacent hybrid & 3-line Magic hybrid on Fists of Stone (dex_int_armour)
        mk(
            "EvEsBase3",
            ModPoolKind::Item,
            "Prefix",
            "Phantom's",
            "LocalIncreasedEvasionAndEnergyShieldAndBase",
            55,
            vec![
                "+(15-21) to Evasion Rating",
                "+(7-8) to maximum Energy Shield",
                "(21-26)% increased Evasion and Energy Shield",
            ],
            "dex_int_armour",
            vec!["defences"],
        ),
        mk(
            "EvEsLifeHyb",
            ModPoolKind::Item,
            "Prefix",
            "Sprite's",
            "LocalIncreasedEvasionAndEnergyShieldAndLife",
            40,
            vec![
                "(14-20)% increased Evasion and Energy Shield",
                "+(11-19) to maximum Life",
            ],
            "dex_int_armour",
            vec!["defences", "life"],
        ),
        mk(
            "FireResSuf",
            ModPoolKind::Item,
            "Suffix",
            "of the Volcano",
            "FireResistance",
            65,
            vec!["+(36-40)% to Fire Resistance"],
            "armour",
            vec!["fire"],
        ),
        // R02-10: Magic Jewel title refinement
        mk(
            "JewelArmPre",
            ModPoolKind::Jewel,
            "Prefix",
            "Plated",
            "JewelArmour",
            1,
            vec!["(10-15)% increased Armour"],
            "jewel",
            vec!["defences"],
        ),
    ];
    let pool = CraftPool::from_export(export);

    // 1. R02-02: % Armour (90%) + Stun Threshold (+20) admits Case 2 (ArmPctT1 Prefix + StunSuf Suffix)
    //    AND Case 3 (ArmPctT3 Prefix + ArmStunHyb Prefix) -> spans P & S -> hybrid_ambiguous_slot == None!
    let cross_chest = "\
Item Class: Body Armours
Rarity: Rare
Aegis Shell
Titan Plate
--------
Item Level: 82
--------
90% increased Armour
+20 to Stun Threshold
";
    let st_cross = CraftItemState::parse(cross_chest, Some(&pool));
    assert!(st_cross.hybrid_ambiguous);
    assert_eq!(
        st_cross.hybrid_ambiguous_slot, None,
        "cross-slot P+S ambiguity must set slot = None"
    );
    // Dextral Suffix Erasure MUST remain ambiguous when slot == None!
    assert!(
        st_cross
            .whittling_with_erasure_target(AffixSlot::Suffix)
            .is_ambiguous
    );

    // 2. R02-06: 40% Life Catalyst Breach Ring (+161 Life = 115 * 1.40) matches RingLifeT1 with NO overflow!
    let breach_ring = "\
Item Class: Rings
Rarity: Rare
Vital Coil
Breach Ring
--------
Quality (Life Modifiers): +40%
--------
Item Level: 82
--------
+161 to maximum Life
";
    let st_breach = CraftItemState::parse(breach_ring, Some(&pool));
    assert!(
        !st_breach.hybrid_ambiguous,
        "Catalyst-boosted Breach Ring roll must not falsely overflow"
    );
    assert_eq!(
        st_breach.explicit_mods[0].mod_id.as_deref(),
        Some("RingLifeT1")
    );
    assert_eq!(st_breach.explicit_mods[0].tier_ilvl, Some(68));

    // 3. R02-07: Plain Rare Ring with 22% Rarity ties Prefix (iLv 60) vs Suffix (iLv 45) -> tier_ilvl = None & slot ambiguous!
    let tied_rarity = "\
Item Class: Rings
Rarity: Rare
Lucky Band
Breach Ring
--------
Item Level: 82
--------
22% increased Rarity of Items found
";
    let st_tied = CraftItemState::parse(tied_rarity, Some(&pool));
    assert_eq!(st_tied.explicit_mods[0].tier_ilvl, None);
    assert_eq!(st_tied.explicit_mods[0].slot, AffixSlot::Unknown);
    assert!(st_tied.hybrid_ambiguous);

    // 4. R02-10: Magic Ring with merged Prefix+Suffix Rarity (`Dragon's Breach Ring of Excavation`, 45%)
    //    preserves BOTH Prefix and Suffix without overwriting stamped Prefix!
    let magic_rarity = "\
Item Class: Rings
Rarity: Magic
Dragon's Breach Ring of Excavation
--------
Item Level: 82
--------
45% increased Rarity of Items found
";
    let st_mr = CraftItemState::parse(magic_rarity, Some(&pool));
    assert_eq!(
        st_mr.explicit_mods.len(),
        2,
        "Merged Magic P+S Rarity must keep both Prefix and Suffix"
    );
    assert_eq!(st_mr.explicit_mods[0].slot, AffixSlot::Prefix);
    assert_eq!(
        st_mr.explicit_mods[0].affix_name.as_deref(),
        Some("Dragon's")
    );
    assert_eq!(st_mr.explicit_mods[1].slot, AffixSlot::Suffix);
    assert_eq!(
        st_mr.explicit_mods[1].affix_name.as_deref(),
        Some("of Excavation")
    );
    assert_eq!((st_mr.open_prefixes, st_mr.open_suffixes), (0, 0));

    // 5. R02-10: 3-line Magic hybrid on `"Fists of Stone"` (`Phantom's Fists of Stone of the Volcano`)
    //    AND Magic Jewel refinement!
    let magic_fists_3 = "\
Item Class: Gloves
Rarity: Magic
Phantom's Fists of Stone of the Volcano
--------
Item Level: 82
--------
+18 to Evasion Rating
+7 to maximum Energy Shield
24% increased Evasion and Energy Shield
+38% to Fire Resistance
";
    let st_mf = CraftItemState::parse(magic_fists_3, Some(&pool));
    assert_eq!(st_mf.base_name, "Fists of Stone");
    assert_eq!(
        st_mf.explicit_mods.len(),
        2,
        "3-line hybrid must merge into 1 Prefix + 1 Suffix"
    );
    assert_eq!(st_mf.explicit_mods[0].mod_id.as_deref(), Some("EvEsBase3"));
    assert_eq!(st_mf.explicit_mods[1].mod_id.as_deref(), Some("FireResSuf"));

    let magic_jewel = "\
Item Class: Jewels
Rarity: Magic
Plated Ruby
--------
Item Level: 82
--------
12% increased Armour
";
    let st_mj = CraftItemState::parse(magic_jewel, Some(&pool));
    assert_eq!(
        st_mj.explicit_mods[0].mod_id.as_deref(),
        Some("JewelArmPre")
    );

    // 6. R02-07: Non-adjacent 2-line hybrid on Rare Gloves (Fire Res sits between Ev/ES% and +Life)
    let nonadj = "\
Item Class: Gloves
Rarity: Rare
Mist Grips
Fists of Stone
--------
Item Level: 82
--------
18% increased Evasion and Energy Shield
+38% to Fire Resistance
+15 to maximum Life
";
    let st_na = CraftItemState::parse(nonadj, Some(&pool));
    assert_eq!(
        st_na.explicit_mods.len(),
        2,
        "Non-adjacent 2-line hybrid must merge cleanly"
    );
    assert!(
        st_na
            .explicit_mods
            .iter()
            .any(|m| m.mod_id.as_deref() == Some("EvEsLifeHyb"))
    );

    // 7. R02-08 & R02-11..14: Superior normal base, Alt+Ctrl+C Unique `{ Unique Modifier }` filtered,
    //    Alt+Ctrl+C `(1)` / `(3)` cap annotations stripped cleanly!
    let sup_norm = "\
Item Class: Gloves
Rarity: Normal
Superior Fists of Stone
--------
Requires Level 50, 40 Dex, 40 Int
Runic Ward: 120
--------
Item Level: 82
";
    let st_sn = CraftItemState::parse(sup_norm, Some(&pool));
    assert_eq!(st_sn.base_name, "Fists of Stone");
    assert!(st_sn.explicit_mods.is_empty());

    let adv_caps = "\
Item Class: Rings
Rarity: Rare
Eclipse Band
Dusk Ring
--------
Item Level: 82
--------
{ Corrupted Implicit Modifier }
+1(1) Prefix Modifier allowed (implicit) (unscalable)
-1(-1) Suffix Modifier allowed (implicit) (unscalable)
--------
{ Unique Modifier }
+100 to maximum Life
";
    let st_ac = CraftItemState::parse(adv_caps, Some(&pool));
    assert!(st_ac.is_advanced_copy);
    assert_eq!((st_ac.max_prefixes, st_ac.max_suffixes), (4, 2));
    assert_eq!(
        st_ac.explicit_mods.len(),
        1,
        "{{ Unique Modifier }} header must be filtered out"
    );
}

#[test]
fn r02_04_overflow_partner_sum_case5_exact_min_and_skip_desecrated_essence() {
    let mut export = CraftPoolExport::default();
    export.bases.push(CraftBase {
        name: "Cultist Greathammer".into(),
        item_type: "Two Hand Mace".into(),
        tags: vec![
            "default".into(),
            "weapon".into(),
            "two_hand_weapon".into(),
            "mace".into(),
        ],
        max_prefixes: 3,
        max_suffixes: 3,
        ..Default::default()
    });
    let mk = |id: &str,
              pool: ModPoolKind,
              affix: &str,
              group: &str,
              level: u8,
              stats: Vec<&str>,
              wval: u32| CraftMod {
        id: id.into(),
        pool,
        affix: affix.into(),
        name: id.into(),
        group: group.into(),
        level,
        stats: stats.into_iter().map(str::to_string).collect(),
        weight_keys: vec!["weapon".into(), "default".into()],
        weight_vals: vec![wval, 0],
        mod_tags: vec![],
        added_tags: vec![],
        trade_hashes: vec![],
    };
    export.mods = vec![
        mk(
            "PhysT1",
            ModPoolKind::Item,
            "Prefix",
            "LocalPhys",
            73,
            vec!["(155-169)% increased Physical Damage"],
            1,
        ),
        mk(
            "PhysT2",
            ModPoolKind::Item,
            "Prefix",
            "LocalPhys",
            50,
            vec!["(120-139)% increased Physical Damage"],
            1,
        ),
        // Higher-level hybrid appears BEFORE lower-level hybrid in pool order -> Case 5 must NOT break early!
        mk(
            "HybHigh",
            ModPoolKind::Item,
            "Prefix",
            "LocalPhysAcc",
            60,
            vec![
                "(40-50)% increased Physical Damage",
                "+(41-60) to Accuracy Rating",
            ],
            1,
        ),
        mk(
            "HybLow",
            ModPoolKind::Item,
            "Prefix",
            "LocalPhysAcc",
            15,
            vec![
                "(30-45)% increased Physical Damage",
                "+(41-60) to Accuracy Rating",
            ],
            1,
        ),
        mk(
            "AccSuf",
            ModPoolKind::Item,
            "Suffix",
            "LocalAcc",
            35,
            vec!["+(180-220) to Accuracy Rating"],
            1,
        ),
        // Regular low extra-cold tier + zero-weight Essence-only higher tier
        mk(
            "ExtraColdReg",
            ModPoolKind::Item,
            "Prefix",
            "ExtraCold",
            40,
            vec!["Gain (10-15)% of Damage as Extra Cold Damage"],
            1,
        ),
        mk(
            "EssenceDamageasExtraCold2H",
            ModPoolKind::Item,
            "Prefix",
            "ExtraCold",
            72,
            vec!["Gain (25-33)% of Damage as Extra Cold Damage"],
            0,
        ),
    ];
    let pool = CraftPool::from_export(export);

    // 1. Partner Accuracy `+250` = Hyb (41-60) + AccSuf (180-220) exceeds `other_range` alone!
    //    `estimate_overflow_bounds` & Case 5 must BOTH find `HybLow` (iLv 15) + `AccSuf` (Suffix) ->
    //    min_possible_ilvl == Some(15) and slot == None (spans Prefix & Suffix!).
    let mace_sum = "\
Item Class: Two Hand Maces
Rarity: Rare
Crusher
Cultist Greathammer
--------
Item Level: 82
--------
200% increased Physical Damage
+250 to Accuracy Rating
";
    let st_sum = CraftItemState::parse(mace_sum, Some(&pool));
    assert!(st_sum.hybrid_ambiguous);
    assert_eq!(
        st_sum.hybrid_min_possible_ilvl,
        Some(15),
        "must find iLv 15 via partner sum & sorted Case 5"
    );
    assert_eq!(
        st_sum.hybrid_ambiguous_slot, None,
        "involves Prefix Phys/Hyb + Suffix Acc"
    );

    // 2. Desecrated & Essence-only mods outside regular Item tier ranges must NOT trigger false overflow!
    let ess_desec = "\
Item Class: Two Hand Maces
Rarity: Rare
Essence Maul
Cultist Greathammer
--------
Item Level: 82
--------
Gain 30% of Damage as Extra Cold Damage
210% increased Physical Damage (desecrated)
";
    let st_ed = CraftItemState::parse(ess_desec, Some(&pool));
    assert!(
        !st_ed.hybrid_ambiguous,
        "Essence-only and Desecrated mods must not trigger false overflow: {:?}",
        st_ed.hybrid_warning
    );
}

#[test]
fn polish02_overflow_cross_slot_catalyst_adv_3stat_hybrids_and_magic_1p1s() {
    let mut export = CraftPoolExport {
        bases: vec![
            CraftBase {
                name: "Titan Plate".into(),
                item_type: "Body Armour".into(),
                tags: vec![
                    "default".into(),
                    "armour".into(),
                    "body_armour".into(),
                    "str_armour".into(),
                ],
                max_prefixes: 3,
                max_suffixes: 3,
                ..Default::default()
            },
            CraftBase {
                name: "Iron Greaves".into(),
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
            },
            CraftBase {
                name: "Tower Shield".into(),
                item_type: "Shield".into(),
                tags: vec![
                    "default".into(),
                    "armour".into(),
                    "shield".into(),
                    "str_armour".into(),
                ],
                max_prefixes: 3,
                max_suffixes: 3,
                ..Default::default()
            },
            CraftBase {
                name: "Fists of Stone".into(),
                item_type: "Gloves".into(),
                tags: vec![
                    "default".into(),
                    "armour".into(),
                    "gloves".into(),
                    "dex_int_armour".into(),
                ],
                max_prefixes: 3,
                max_suffixes: 3,
                ..Default::default()
            },
            CraftBase {
                name: "Breach Ring".into(),
                item_type: "Ring".into(),
                tags: vec!["default".into(), "ring".into()],
                max_prefixes: 3,
                max_suffixes: 3,
                ..Default::default()
            },
            CraftBase {
                name: "Grasping Mail".into(),
                item_type: "Body Armour".into(),
                tags: vec![
                    "default".into(),
                    "armour".into(),
                    "body_armour".into(),
                    "str_dex_int_armour".into(),
                ],
                max_prefixes: 3,
                max_suffixes: 3,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let mk = |id: &str,
              affix: &str,
              name: &str,
              group: &str,
              level: u8,
              stats: Vec<&str>,
              tag: &str,
              mtags: Vec<&str>| CraftMod {
        id: id.into(),
        pool: ModPoolKind::Item,
        affix: affix.into(),
        name: name.into(),
        group: group.into(),
        level,
        stats: stats.into_iter().map(str::to_string).collect(),
        weight_keys: vec![tag.into(), "default".into()],
        weight_vals: vec![1000, 0],
        mod_tags: mtags.into_iter().map(str::to_string).collect(),
        added_tags: vec![],
        trade_hashes: vec![],
    };
    export.mods = vec![
        // Defect 1 & 5: % Armour standalone tiers, Armour+Stun hybrid, Armour+Life hybrid, Stun Suffix, Fire Res Suffix
        mk(
            "ArmPctT1",
            "Prefix",
            "Unconquerable",
            "DefencesPercent",
            70,
            vec!["(80-100)% increased Armour"],
            "str_armour",
            vec!["defences"],
        ),
        mk(
            "ArmPctLow",
            "Prefix",
            "Reinforced",
            "DefencesPercent",
            10,
            vec!["(14-24)% increased Armour"],
            "str_armour",
            vec!["defences"],
        ),
        mk(
            "ArmStunHyb",
            "Prefix",
            "Sturdy",
            "LocalArmourAndStunThreshold",
            30,
            vec!["(14-20)% increased Armour", "+(14-24) to Stun Threshold"],
            "str_armour",
            vec!["defences"],
        ),
        mk(
            "ArmLifeHyb",
            "Prefix",
            "Fencer's",
            "BaseLocalDefencesAndLife",
            40,
            vec!["(18-26)% increased Armour", "+(20-35) to maximum Life"],
            "str_armour",
            vec!["defences", "life"],
        ),
        mk(
            "LifePre",
            "Prefix",
            "Vigorous",
            "IncreasedLife",
            60,
            vec!["+(60-80) to maximum Life"],
            "str_armour",
            vec!["life"],
        ),
        mk(
            "StunSuf",
            "Suffix",
            "of Anchoring",
            "StunThreshold",
            20,
            vec!["+(14-30) to Stun Threshold"],
            "armour",
            vec![],
        ),
        mk(
            "FireResT1",
            "Suffix",
            "of Tzteosh",
            "FireResistance",
            82,
            vec!["+(41-45)% to Fire Resistance"],
            "default",
            vec!["fire", "resistance"],
        ),
        // Defect 3: Catalysed Alt+Ctrl+C on Breach Ring (40% Life) & Grasping Mail (20% Defence)
        mk(
            "RingLifeT3",
            "Prefix",
            "Stout",
            "IncreasedLife",
            36,
            vec!["+(60-71) to maximum Life"],
            "ring",
            vec!["life"],
        ),
        mk(
            "RingLifeT2",
            "Prefix",
            "Rotund",
            "IncreasedLife",
            54,
            vec!["+(72-85) to maximum Life"],
            "ring",
            vec!["life"],
        ),
        mk(
            "RingLifeT1",
            "Prefix",
            "Vigorous",
            "IncreasedLife",
            68,
            vec!["+(100-119) to maximum Life"],
            "ring",
            vec!["life"],
        ),
        mk(
            "GraspDefT2",
            "Prefix",
            "Fortified",
            "DefencesPercent",
            50,
            vec!["(60-74)% increased Armour"],
            "str_dex_int_armour",
            vec!["defences"],
        ),
        mk(
            "GraspDefT1",
            "Prefix",
            "Unconquerable",
            "DefencesPercent",
            75,
            vec!["(75-90)% increased Armour"],
            "str_dex_int_armour",
            vec!["defences"],
        ),
        // Defect 4: 3-stat dual-defence hybrid `LocalIncreasedEvasionAndEnergyShieldAndBase`
        mk(
            "EvaFlatT2",
            "Prefix",
            "Agile",
            "LocalEvasion",
            35,
            vec!["+(15-24) to Evasion Rating"],
            "dex_int_armour",
            vec!["defences"],
        ),
        mk(
            "EsFlatT2",
            "Prefix",
            "Shining",
            "LocalEnergyShield",
            35,
            vec!["+(6-10) to maximum Energy Shield"],
            "dex_int_armour",
            vec!["defences"],
        ),
        mk(
            "EvEsPctT1",
            "Prefix",
            "Impervious",
            "DefencesPercent",
            72,
            vec!["(75-95)% increased Evasion and Energy Shield"],
            "dex_int_armour",
            vec!["defences"],
        ),
        mk(
            "EvEsPctT2",
            "Prefix",
            "Resilient",
            "DefencesPercent",
            48,
            vec!["(55-74)% increased Evasion and Energy Shield"],
            "dex_int_armour",
            vec!["defences"],
        ),
        mk(
            "EvEsBase3",
            "Prefix",
            "Phantom's",
            "LocalIncreasedEvasionAndEnergyShieldAndBase",
            55,
            vec![
                "+(15-21) to Evasion Rating",
                "+(7-8) to maximum Energy Shield",
                "(21-26)% increased Evasion and Energy Shield",
            ],
            "dex_int_armour",
            vec!["defences"],
        ),
        mk(
            "EvEsLifeHyb",
            "Prefix",
            "Sprite's",
            "LocalIncreasedEvasionAndEnergyShieldAndLife",
            40,
            vec![
                "(14-20)% increased Evasion and Energy Shield",
                "+(11-19) to maximum Life",
            ],
            "dex_int_armour",
            vec!["defences", "life"],
        ),
    ];
    let pool = CraftPool::from_export(export);

    // Defect 1 (P0 R02-02): Overflowing 115% Armour + low +20 Stun Threshold (parsed as phantom
    // Suffix iLv 20) + T1 Fire Res (real Suffix iLv 82). Neither plain Whittling nor
    // Dextral/Sinistral Erasure may trust the phantom Suffix's iLv 20!
    let r02_overflow = "\
Item Class: Body Armours
Rarity: Rare
Aegis Shell
Titan Plate
--------
Item Level: 82
--------
115% increased Armour
+20 to Stun Threshold
+44% to Fire Resistance
";
    let st_r02 = CraftItemState::parse(r02_overflow, Some(&pool));
    assert!(st_r02.hybrid_ambiguous);
    assert_eq!(
        st_r02.hybrid_ambiguous_slot, None,
        "cross-slot partner consumption must span P+S"
    );
    assert_eq!(
        st_r02.hybrid_min_possible_ilvl, None,
        "cross-slot partner consumption must clear min_lv"
    );
    assert!(
        st_r02.whittling_target().is_ambiguous,
        "plain Whittling must NOT trust phantom Suffix iLv 20"
    );
    assert!(
        st_r02
            .whittling_with_erasure_target(AffixSlot::Suffix)
            .is_ambiguous,
        "Dextral Erasure must NOT trust phantom Suffix iLv 20 and delete T1 Fire Res!"
    );
    assert!(
        st_r02
            .whittling_with_erasure_target(AffixSlot::Prefix)
            .is_ambiguous,
        "Sinistral Erasure must remain ambiguous when cross-slot partner is consumed"
    );

    // Defect 3 (P1): Alt+Ctrl+C on 40% Life Catalyst Breach Ring & 20% Defence Catalyst Grasping Mail
    // RingLifeT2 (72-85) scaled 40% = (100-119), which collides with RingLifeT1 unscaled (100-119)!
    // With Catalyst scaling threaded into Alt+Ctrl+C, +110(100-119) resolves RingLifeT2 (iLv 54),
    // and +161(140-166) resolves RingLifeT1 (iLv 68)!
    let adv_breach = "\
Item Class: Rings
Rarity: Rare
Vital Coil
Breach Ring
--------
Quality (Life Modifiers): +40%
--------
Item Level: 82
--------
{ Prefix Modifier \"Rotund\" (Tier: 2) }
+110(100-119) to maximum Life
{ Suffix Modifier \"of Tzteosh\" (Tier: 1) }
+44(41-45)% to Fire Resistance
";
    let st_ab = CraftItemState::parse(adv_breach, Some(&pool));
    assert_eq!(st_ab.explicit_mods[0].mod_id.as_deref(), Some("RingLifeT2"));
    assert_eq!(st_ab.explicit_mods[0].tier_ilvl, Some(54));
    assert_eq!(st_ab.explicit_mods[1].mod_id.as_deref(), Some("FireResT1"));

    let adv_breach_t1 = "\
Item Class: Rings
Rarity: Rare
Vital Coil
Breach Ring
--------
Quality (Life Modifiers): +40%
--------
Item Level: 82
--------
{ Prefix Modifier \"Vigorous\" (Tier: 1) }
+161(140-166) to maximum Life
";
    let st_ab1 = CraftItemState::parse(adv_breach_t1, Some(&pool));
    assert_eq!(
        st_ab1.explicit_mods[0].mod_id.as_deref(),
        Some("RingLifeT1")
    );
    assert_eq!(st_ab1.explicit_mods[0].tier_ilvl, Some(68));

    // Grasping Mail with 20% Defence Catalyst: GraspDefT2 (60-74) * 1.2 = (72-88) vs GraspDefT1 (75-90) * 1.2 = (90-108)
    let adv_grasp = "\
Item Class: Body Armours
Rarity: Rare
Breach Coat
Grasping Mail
--------
Quality (Defence Modifiers): +20%
--------
Item Level: 82
--------
{ Prefix Modifier \"Fortified\" (Tier: 2) }
82(72-88)% increased Armour
";
    let st_ag = CraftItemState::parse(adv_grasp, Some(&pool));
    assert_eq!(st_ag.explicit_mods[0].mod_id.as_deref(), Some("GraspDefT2"));
    assert_eq!(st_ag.explicit_mods[0].tier_ilvl, Some(50));

    // Defect 4 (P1): 3-stat dual-defence hybrid visibility (both non-overflow & overflow)
    // and multi-family min_lv = None!
    // (a) Non-overflowing Rare Gloves: could be standalone (EvaFlatT2 + EsFlatT2 + EvEsPctT1)
    //     OR 3-stat EvEsBase3 + EvEsPctT2 -> must be hybrid_ambiguous with min_lv = None!
    let three_stat_non_ov = "\
Item Class: Gloves
Rarity: Rare
Mist Grips
Fists of Stone
--------
Item Level: 82
--------
+18 to Evasion Rating
+7 to maximum Energy Shield
85% increased Evasion and Energy Shield
+44% to Fire Resistance
";
    let st_3no = CraftItemState::parse(three_stat_non_ov, Some(&pool));
    assert!(
        st_3no.hybrid_ambiguous,
        "3-stat dual-defence hybrid ambiguity must be detected"
    );
    assert_eq!(
        st_3no.hybrid_min_possible_ilvl, None,
        "3-stat hybrid must clear min_lv"
    );
    assert_eq!(st_3no.hybrid_ambiguous_slot, Some(AffixSlot::Prefix));

    // (b) Overflowing 110% Eva+ES with +18 Eva & +7 ES -> 3-stat EvEsBase3 overflow sets min_lv = None!
    let three_stat_ov = "\
Item Class: Gloves
Rarity: Rare
Storm Grips
Fists of Stone
--------
Item Level: 82
--------
+18 to Evasion Rating
+7 to maximum Energy Shield
110% increased Evasion and Energy Shield
+44% to Fire Resistance
";
    let st_3ov = CraftItemState::parse(three_stat_ov, Some(&pool));
    assert!(st_3ov.hybrid_ambiguous);
    assert_eq!(
        st_3ov.hybrid_min_possible_ilvl, None,
        "3-stat overflow must clear min_lv"
    );
    assert_eq!(st_3ov.hybrid_ambiguous_slot, Some(AffixSlot::Prefix));

    // (c) Missing 3rd sibling (+ES absent): EvEsBase3 cannot exist -> unambiguous!
    let missing_sib = "\
Item Class: Gloves
Rarity: Rare
Clear Grips
Fists of Stone
--------
Item Level: 82
--------
+18 to Evasion Rating
85% increased Evasion and Energy Shield
+44% to Fire Resistance
";
    let st_ms = CraftItemState::parse(missing_sib, Some(&pool));
    assert!(
        !st_ms.hybrid_ambiguous,
        "missing 3rd sibling must not falsely trigger 3-stat hybrid"
    );

    // (d) 2+ distinct hybrid families (ArmLifeHyb + ArmStunHyb) contributing to overflowing % Armour -> min_lv = None!
    let two_fam_ov = "\
Item Class: Body Armours
Rarity: Rare
Bulwark Plate
Titan Plate
--------
Item Level: 82
--------
115% increased Armour
+28 to maximum Life
+20 to Stun Threshold
+44% to Fire Resistance
";
    let st_2f = CraftItemState::parse(two_fam_ov, Some(&pool));
    assert!(st_2f.hybrid_ambiguous);
    assert_eq!(st_2f.hybrid_min_possible_ilvl, None);
    assert_eq!(st_2f.hybrid_ambiguous_slot, None);

    // Defect 5 (P1): Plain Ctrl+C Magic 1P+1S Boots & Shields must NOT greedily merge into 1 Prefix hybrid!
    let magic_boots_1p1s = "\
Item Class: Boots
Rarity: Magic
Reinforced Iron Greaves of Anchoring
--------
Item Level: 82
--------
18% increased Armour
+20 to Stun Threshold
";
    let st_mb = CraftItemState::parse(magic_boots_1p1s, Some(&pool));
    assert_eq!(
        st_mb.explicit_mods.len(),
        2,
        "Magic 1P+1S Boots must NOT merge into 1 Prefix hybrid"
    );
    assert_eq!(st_mb.explicit_mods[0].mod_id.as_deref(), Some("ArmPctLow"));
    assert_eq!(st_mb.explicit_mods[0].slot, AffixSlot::Prefix);
    assert_eq!(st_mb.explicit_mods[1].mod_id.as_deref(), Some("StunSuf"));
    assert_eq!(st_mb.explicit_mods[1].slot, AffixSlot::Suffix);
    assert_eq!((st_mb.open_prefixes, st_mb.open_suffixes), (0, 0));

    let magic_shield_1p1s = "\
Item Class: Shields
Rarity: Magic
Reinforced Tower Shield of Anchoring
--------
Item Level: 82
--------
18% increased Armour
+20 to Stun Threshold
";
    let st_msh = CraftItemState::parse(magic_shield_1p1s, Some(&pool));
    assert_eq!(
        st_msh.explicit_mods.len(),
        2,
        "Magic 1P+1S Shield must NOT merge into 1 Prefix hybrid"
    );
    assert_eq!(st_msh.explicit_mods[0].mod_id.as_deref(), Some("ArmPctLow"));
    assert_eq!(st_msh.explicit_mods[1].mod_id.as_deref(), Some("StunSuf"));
    assert_eq!((st_msh.open_prefixes, st_msh.open_suffixes), (0, 0));

    // True 2-line Magic hybrid (`Sturdy Iron Greaves`) STILL merges authoritatively via title!
    let magic_boots_hyb = "\
Item Class: Boots
Rarity: Magic
Sturdy Iron Greaves
--------
Item Level: 82
--------
18% increased Armour
+20 to Stun Threshold
";
    let st_mbh = CraftItemState::parse(magic_boots_hyb, Some(&pool));
    assert_eq!(
        st_mbh.explicit_mods.len(),
        1,
        "True Magic hybrid must merge from exact title"
    );
    assert_eq!(
        st_mbh.explicit_mods[0].mod_id.as_deref(),
        Some("ArmStunHyb")
    );
    assert_eq!(st_mbh.explicit_mods[0].slot, AffixSlot::Prefix);
    assert_eq!((st_mbh.open_prefixes, st_mbh.open_suffixes), (0, 1));
}

#[test]
fn r7_1_multiline_hybrid_merger_enforces_eligibility_ilvl_and_veiled_guards() {
    let mut export = CraftPoolExport::default();
    export.bases.push(CraftBase {
        name: "Ruby Ring".into(),
        item_type: "Ring".into(),
        tags: vec!["ring".into(), "default".into()],
        max_prefixes: 3,
        max_suffixes: 3,
        ..Default::default()
    });
    let mk_mod = |id: &str,
                  affix: &str,
                  group: &str,
                  level: u8,
                  pool: ModPoolKind,
                  stats: Vec<&str>,
                  wkeys: Vec<&str>,
                  wvals: Vec<u32>| CraftMod {
        id: id.into(),
        affix: affix.into(),
        group: group.into(),
        name: id.into(),
        level,
        pool,
        stats: stats.into_iter().map(String::from).collect(),
        weight_keys: wkeys.into_iter().map(String::from).collect(),
        weight_vals: wvals,
        mod_tags: vec![],
        added_tags: vec![],
        trade_hashes: vec![],
    };
    export.mods = vec![
        // Standalone mods eligible on Ring at low ilvl
        mk_mod(
            "RingLife",
            "Prefix",
            "IncreasedLife",
            10,
            ModPoolKind::Item,
            vec!["+(10-50) to maximum Life"],
            vec!["ring"],
            vec![1000],
        ),
        mk_mod(
            "RingMana",
            "Prefix",
            "IncreasedMana",
            10,
            ModPoolKind::Item,
            vec!["+(10-50) to maximum Mana"],
            vec!["ring"],
            vec![1000],
        ),
        // Ineligible 2-line hybrid (weapon only, NOT ring)
        mk_mod(
            "WeaponLifeManaHyb",
            "Prefix",
            "WeaponHybrid",
            1,
            ModPoolKind::Item,
            vec!["+(10-50) to maximum Life", "+(10-50) to maximum Mana"],
            vec!["weapon"],
            vec![1000],
        ),
        // High-ilvl 2-line hybrid (requires ilvl 82; must NOT merge on ilvl 50 ring)
        mk_mod(
            "HighIlvlLifeManaHyb",
            "Prefix",
            "HighHybrid",
            82,
            ModPoolKind::Item,
            vec!["+(10-50) to maximum Life", "+(10-50) to maximum Mana"],
            vec!["ring"],
            vec![1000],
        ),
        // Veiled 2-line hybrid (must NOT merge on non-desecrated lines, MUST merge on desecrated)
        mk_mod(
            "VeiledLifeManaHyb",
            "Prefix",
            "VeiledHybrid",
            10,
            ModPoolKind::Veiled,
            vec!["+(10-50) to maximum Life", "+(10-50) to maximum Mana"],
            vec!["ring"],
            vec![1000],
        ),
    ];
    let pool = CraftPool::from_export(export);

    // Non-desecrated iLv 50 Rare Ring: all 3 hybrids must be rejected (ineligible / ilvl / veiled),
    // leaving 2 separate standalone mods!
    let plain_ring = "\
Item Class: Rings
Rarity: Rare
Guard Coil
Ruby Ring
--------
Item Level: 50
--------
+30 to maximum Life
+25 to maximum Mana
";
    let st_plain = CraftItemState::parse(plain_ring, Some(&pool));
    assert_eq!(
        st_plain.explicit_mods.len(),
        2,
        "Ineligible, high-ilvl, and Veiled hybrids must NOT merge non-desecrated lines: {:?}",
        st_plain
            .explicit_mods
            .iter()
            .map(|m| (&m.mod_id, &m.line))
            .collect::<Vec<_>>()
    );

    // Desecrated lines on iLv 50 Rare Ring: Veiled 2-line hybrid IS allowed to merge!
    let desec_ring = "\
Item Class: Rings
Rarity: Rare
Veil Coil
Ruby Ring
--------
Item Level: 50
--------
+30 to maximum Life (desecrated)
+25 to maximum Mana (desecrated)
";
    let st_desec = CraftItemState::parse(desec_ring, Some(&pool));
    assert_eq!(
        st_desec.explicit_mods.len(),
        1,
        "Desecrated 2-line Veiled hybrid must merge when both lines are desecrated"
    );
    assert_eq!(
        st_desec.explicit_mods[0].mod_id.as_deref(),
        Some("VeiledLifeManaHyb")
    );
    assert!(st_desec.explicit_mods[0].is_desecrated);
}

#[test]
fn r7_6_base_implicit_fallback_gates_corrupted_skips_variant_strips_unscalable() {
    let mut export = CraftPoolExport::default();
    export.bases.push(CraftBase {
        name: "Test Relic Ring".into(),
        item_type: "Ring".into(),
        tags: vec!["ring".into(), "default".into()],
        implicit: "{variant:1}+10 to Strength\n{unscalable}Has +2 to Armour per level\n+15% to Fire Resistance".into(),
        max_prefixes: 3,
        max_suffixes: 3,
        ..Default::default()
    });
    let pool = CraftPool::from_export(export);

    // Non-corrupted item without explicit `(implicit)` lines falls back to base implicits,
    // skipping `{variant:...}` and stripping `{unscalable}`.
    let uncorrupted = "\
Item Class: Rings
Rarity: Normal
Test Relic Ring
--------
Item Level: 82
";
    let st_ok = CraftItemState::parse(uncorrupted, Some(&pool));
    assert_eq!(
        st_ok.implicit_lines,
        vec![
            "Has +2 to Armour per level".to_string(),
            "+15% to Fire Resistance".to_string(),
        ]
    );

    // Corrupted item without `(implicit)` lines must NOT fabricate base implicits (Vaal may have
    // stripped or replaced the implicit).
    let corrupted = "\
Item Class: Rings
Rarity: Normal
Test Relic Ring
--------
Item Level: 82
--------
Corrupted
";
    let st_corr = CraftItemState::parse(corrupted, Some(&pool));
    assert!(
        st_corr.implicit_lines.is_empty(),
        "Corrupted item without implicit lines must NOT fall back to base implicits, got {:?}",
        st_corr.implicit_lines
    );
}

#[test]
fn r7_7_range_match_mod_matches_catalyst_accepts_necrotic() {
    use super::range_match::mod_matches_catalyst;

    let minion_mod = CraftMod {
        id: "MinionLife1".into(),
        affix: "Prefix".into(),
        group: "MinionLife".into(),
        name: "Bone".into(),
        level: 10,
        pool: ModPoolKind::Item,
        stats: vec!["Minions have (10-20)% increased maximum Life".into()],
        weight_keys: vec!["ring".into()],
        weight_vals: vec![1000],
        mod_tags: vec!["minion".into()],
        added_tags: vec![],
        trade_hashes: vec![],
    };
    let fire_mod = CraftMod {
        id: "FireRes1".into(),
        affix: "Suffix".into(),
        group: "FireResistance".into(),
        name: "of the Whelpling".into(),
        level: 10,
        pool: ModPoolKind::Item,
        stats: vec!["+(10-20)% to Fire Resistance".into()],
        weight_keys: vec!["ring".into()],
        weight_vals: vec![1000],
        mod_tags: vec!["fire".into(), "elemental".into(), "resistance".into()],
        added_tags: vec![],
        trade_hashes: vec![],
    };

    assert!(mod_matches_catalyst(
        None,
        &minion_mod,
        "Necrotic Modifiers"
    ));
    assert!(mod_matches_catalyst(None, &minion_mod, "Minion Modifiers"));
    assert!(!mod_matches_catalyst(None, &fire_mod, "Necrotic Modifiers"));
    assert!(mod_matches_catalyst(None, &fire_mod, "Fire Modifiers"));
}
