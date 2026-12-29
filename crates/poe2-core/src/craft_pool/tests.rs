use super::*;

fn sample_mod(id: &str, keys: &[&str], vals: &[u32], pool: ModPoolKind) -> CraftMod {
    CraftMod {
        id: id.to_string(),
        pool,
        affix: "Prefix".to_string(),
        name: "Test".to_string(),
        group: "TestGroup".to_string(),
        level: 1,
        stats: vec!["Test stat".to_string()],
        weight_keys: keys.iter().map(|s| s.to_string()).collect(),
        weight_vals: vals.to_vec(),
        mod_tags: vec![],
        added_tags: vec![],
        trade_hashes: vec![12345],
    }
}

#[test]
fn ordered_weight_key_blocks_fire_spell_on_withered_wand() {
    let fire_mod = sample_mod(
        "GlobalFireSpellGemsLevelWeaponPrefix4",
        &["no_fire_spell_mods", "wand", "default"],
        &[0, 1, 0],
        ModPoolKind::Item,
    );
    let withered_tags: HashSet<&str> = [
        "default",
        "wand",
        "onehand",
        "no_fire_spell_mods",
        "no_cold_spell_mods",
        "no_lightning_spell_mods",
        "no_physical_spell_mods",
    ]
    .into_iter()
    .collect();
    let attuned_tags: HashSet<&str> = ["default", "wand", "onehand"].into_iter().collect();

    assert!(
        !is_mod_eligible_ordered(&fire_mod, &withered_tags),
        "no_fire_spell_mods appears BEFORE wand -> must return false"
    );
    assert!(
        is_mod_eligible_ordered(&fire_mod, &attuned_tags),
        "Attuned Wand lacks no_fire_spell_mods -> wand matches first with weight 1"
    );
}

#[test]
fn ordered_weight_key_blocks_wrong_armour_subtype_before_body_armour() {
    let ar_ev_t1 = sample_mod(
        "LocalIncreasedArmourAndEvasion8",
        &[
            "int_armour",
            "str_int_armour",
            "dex_armour",
            "str_armour",
            "dex_int_armour",
            "str_dex_int_armour",
            "body_armour",
            "shield",
            "default",
        ],
        &[0, 0, 0, 0, 0, 0, 1, 1, 0],
        ModPoolKind::Item,
    );
    let es_body: HashSet<&str> = ["armour", "body_armour", "int_armour", "default"]
        .into_iter()
        .collect();
    let ar_ev_body: HashSet<&str> = ["armour", "body_armour", "str_dex_armour", "default"]
        .into_iter()
        .collect();

    assert!(!is_mod_eligible_ordered(&ar_ev_t1, &es_body));
    assert!(is_mod_eligible_ordered(&ar_ev_t1, &ar_ev_body));
}

#[test]
fn veiled_equipment_filter_strips_historic_heart_and_genesis() {
    let historic = sample_mod(
        "HistoricAbyssJewelAttributesGrantExtraStrength",
        &["historic_abyss_jewel_1", "default"],
        &[1, 0],
        ModPoolKind::Veiled,
    );
    let heart = sample_mod(
        "UniqueHeartPrefixDamageGainedAsFire",
        &["heart_unique_jewel_prefix", "default"],
        &[1, 0],
        ModPoolKind::Veiled,
    );
    let genesis = sample_mod(
        "GenesisTreeBeltArchonEffect",
        &["amulet", "ring", "breach_desecration", "default"],
        &[0, 0, 1, 0],
        ModPoolKind::Veiled,
    );
    let real_eq = sample_mod(
        "AbyssModShieldAmanamuSuffixAllMaximumResistances",
        &["shield", "default", "amanamu_mod"],
        &[1, 0, 1],
        ModPoolKind::Veiled,
    );

    assert!(is_non_equipment_veiled_mod(&historic));
    assert!(is_non_equipment_veiled_mod(&heart));
    assert!(is_non_equipment_veiled_mod(&genesis));
    assert!(!is_non_equipment_veiled_mod(&real_eq));
}

#[test]
fn essence_resolver_handles_defences_attributes_ring_body_and_abyss() {
    let es_chest = CraftBase {
        name: "Vile Robe".to_string(),
        item_type: "Body Armour".to_string(),
        tags: vec!["armour".into(), "body_armour".into(), "int_armour".into()],
        energy_shield: 180.0,
        ..Default::default()
    };
    let ev_es_boots = CraftBase {
        name: "Satin Slippers".to_string(),
        item_type: "Boots".to_string(),
        tags: vec!["armour".into(), "boots".into(), "dex_int_armour".into()],
        evasion: 80.0,
        energy_shield: 40.0,
        ..Default::default()
    };
    let ring = CraftBase {
        name: "Ruby Ring".to_string(),
        item_type: "Ring".to_string(),
        tags: vec!["ring".into(), "default".into()],
        ..Default::default()
    };
    let amulet = CraftBase {
        name: "Solar Amulet".to_string(),
        item_type: "Amulet".to_string(),
        tags: vec!["amulet".into(), "default".into()],
        ..Default::default()
    };

    let greater_enh = CraftEssence {
        id: "Metadata/Items/Currency/CurrencyGreaterEssenceDefences".into(),
        name: "Greater Essence of Enhancement".into(),
        tier: "Greater".into(),
        mods: HashMap::from([
            ("Body Armour".into(), "EssenceDisplayDefences3".into()),
            ("Boots".into(), "EssenceDisplayDefences3".into()),
        ]),
        ..Default::default()
    };
    assert_eq!(
        EssenceResolver::resolve(&greater_enh, &es_chest),
        Some(ResolvedEssenceOutcome::GuaranteedMod(
            "LocalIncreasedEnergyShieldPercent5".into()
        ))
    );
    assert_eq!(
        EssenceResolver::resolve(&greater_enh, &ev_es_boots),
        Some(ResolvedEssenceOutcome::GuaranteedMod(
            "LocalIncreasedEvasionAndEnergyShield5_".into()
        ))
    );

    let perfect_inf = CraftEssence {
        id: "Metadata/Items/Currency/CurrencyPerfectEssenceAttribute".into(),
        name: "Perfect Essence of the Infinite".into(),
        tier: "Perfect".into(),
        mods: HashMap::from([("Amulet".into(), "EssenceDisplayAttributes5".into())]),
        ..Default::default()
    };
    assert_eq!(
        EssenceResolver::resolve(&perfect_inf, &amulet),
        Some(ResolvedEssenceOutcome::AttributeChoice(vec![
            "EssencePercentStrength1".into(),
            "EssencePercentDexterity1".into(),
            "EssencePercentIntelligence1".into(),
        ]))
    );

    let greater_body = CraftEssence {
        id: "Metadata/Items/Currency/CurrencyGreaterEssenceLife".into(),
        name: "Greater Essence of the Body".into(),
        tier: "Greater".into(),
        mods: HashMap::from([("Body Armour".into(), "IncreasedLife8".into())]),
        ..Default::default()
    };
    assert_eq!(
        EssenceResolver::resolve(&greater_body, &ring),
        Some(ResolvedEssenceOutcome::GuaranteedMod(
            "IncreasedLife7".into()
        ))
    );

    let abyss = CraftEssence {
        id: "Metadata/Items/Currency/CurrencyCorruptedEssenceAbyss".into(),
        name: "Essence of the Abyss".into(),
        tier: "Corrupted".into(),
        mods: HashMap::new(),
        ..Default::default()
    };
    assert_eq!(
        EssenceResolver::resolve(&abyss, &ring),
        Some(ResolvedEssenceOutcome::MarkOfTheAbyssalLord)
    );
}

#[test]
fn renamed_bases_1_0_and_non_3_3_caps() {
    let mut export = CraftPoolExport::default();
    export
        .renamed_bases
        .insert("Armoured Vest".into(), "Adorned Coat".into());
    export.bases.push(CraftBase {
        name: "Adorned Coat".into(),
        item_type: "Body Armour".into(),
        max_prefixes: 3,
        max_suffixes: 3,
        ..Default::default()
    });
    export.bases.push(CraftBase {
        name: "Dusk Ring".into(),
        item_type: "Ring".into(),
        implicit: "+1 Prefix Modifier allowed\n-1 Suffix Modifier allowed".into(),
        max_prefixes: 4,
        max_suffixes: 2,
        ..Default::default()
    });
    export.bases.push(CraftBase {
        name: "Gloam Ring".into(),
        item_type: "Ring".into(),
        implicit: "-1 Prefix Modifier allowed\n+1 Suffix Modifier allowed".into(),
        max_prefixes: 2,
        max_suffixes: 4,
        ..Default::default()
    });
    let pool = CraftPool::from_export(export);

    assert_eq!(pool.normalize_base_name("Armoured Vest"), "Adorned Coat");
    assert_eq!(
        pool.find_base("Armoured Vest").unwrap().name,
        "Adorned Coat"
    );
    assert_eq!(
        pool.max_affix_caps("Dusk Ring", "Ring", "Rare", &[]),
        (4, 2)
    );
    assert_eq!(
        pool.max_affix_caps("Gloam Ring", "Ring", "Rare", &[]),
        (2, 4)
    );
    // Non-3/3 Magic caps apply ±N base deltas to (1, 1) clamped to 0..=2!
    assert_eq!(
        pool.max_affix_caps("Dusk Ring", "Ring", "Magic", &[]),
        (2, 0)
    );
    assert_eq!(
        pool.max_affix_caps("Gloam Ring", "Ring", "Magic", &[]),
        (0, 2)
    );
    assert_eq!(
        pool.max_affix_caps("Absent Amulet", "Amulet", "Magic", &[]),
        (0, 0)
    );
    // Corrupted Dusk Ring with replaced implicit (no Modifier allowed) stays (3, 3) / (1, 1).
    assert_eq!(
        pool.max_affix_caps_detailed(
            "Dusk Ring",
            "Ring",
            "Rare",
            &["+5% to Fire Resistance".into()],
            &[],
            true
        ),
        (3, 3)
    );
    // Rune / enchant cap modifiers layer on top of base caps (Serle's Triumph / Potent Liquid Contempt).
    assert_eq!(
        pool.max_affix_caps_detailed(
            "Adorned Coat",
            "Body Armour",
            "Rare",
            &[],
            &["+1 Suffix Modifier allowed".into()],
            false
        ),
        (3, 4)
    );
    assert_eq!(
        pool.max_affix_caps_detailed(
            "Ruby",
            "Jewel",
            "Rare",
            &[],
            &["+1 Prefix Modifier allowed".into()],
            false
        ),
        (3, 2)
    );
    assert_eq!(
        parse_base_affix_caps_from_implicits(
            "Absent Amulet",
            "Amulet",
            &[
                "-1 Prefix Modifier allowed".into(),
                "-1 Suffix Modifier allowed".into()
            ]
        ),
        (2, 2)
    );
}

#[test]
fn bloodmark_grants_skill_detects_all_trigger_and_spend_variants() {
    let mut trigger_id = sample_mod(
        "ConquerorsBeltGrantsTriggerBloodNovaOnUsingLifeFlask1",
        &["belt", "default"],
        &[1, 0],
        ModPoolKind::Bloodmarked,
    );
    trigger_id.stats = vec!["Trigger Blood Nova when you use a Life Flask".into()];
    assert!(trigger_id.grants_skill());

    let mut spend_id = sample_mod(
        "ConquerorsGrantsSpendEnduranceChargeToTriggerCraterOnSlamLanding1",
        &["mace", "default"],
        &[1, 0],
        ModPoolKind::Bloodmarked,
    );
    spend_id.stats =
        vec!["Spend an Endurance Charge if able when you Slam to Trigger Crater".into()];
    assert!(spend_id.grants_skill());

    let mut sand_disks = sample_mod(
        "ConquerorsSwordVampiricSandDisks1",
        &["sword", "default"],
        &[1, 0],
        ModPoolKind::Bloodmarked,
    );
    sand_disks.stats = vec![
        "Your Sand Disks are Vampiric".into(),
        "Trigger Blood Pool when your Sand Disks expire".into(),
    ];
    assert!(sand_disks.grants_skill());

    let mut passive_bm = sample_mod(
        "ConquerorsMarakethRingReservationEfficiency1",
        &["ring", "default"],
        &[1, 0],
        ModPoolKind::Bloodmarked,
    );
    passive_bm.stats = vec!["(5-10)% increased Reservation Efficiency of Skills".into()];
    assert!(!passive_bm.grants_skill());
}

#[test]
fn mod_pool_kind_new_variants_and_special_corrupted_slot() {
    assert_eq!(
        AffixSlot::from_lua_str("SpecialCorrupted"),
        AffixSlot::Corrupted
    );
    assert_eq!(
        serde_json::from_str::<ModPoolKind>("\"flask\"").unwrap(),
        ModPoolKind::Flask
    );
    assert_eq!(
        serde_json::from_str::<ModPoolKind>("\"charm\"").unwrap(),
        ModPoolKind::Charm
    );
    assert_eq!(
        serde_json::from_str::<ModPoolKind>("\"assassincoin\"").unwrap(),
        ModPoolKind::AssassinCoin
    );
    assert_eq!(
        serde_json::from_str::<ModPoolKind>("\"assassin_coin\"").unwrap(),
        ModPoolKind::AssassinCoin
    );
    assert_eq!(
        serde_json::from_str::<ModPoolKind>("\"future_pool_xyz\"").unwrap(),
        ModPoolKind::Unknown
    );
}

#[test]
fn essence_attributes_collapses_on_single_attribute_base_and_defence_trusts_tags() {
    let mut export = CraftPoolExport::default();
    let vile_robe = CraftBase {
        name: "Vile Robe".into(),
        item_type: "Body Armour".into(),
        tags: vec![
            "armour".into(),
            "body_armour".into(),
            "int_armour".into(),
            "default".into(),
        ],
        energy_shield: 180.0,
        ..Default::default()
    };
    let runeforged_dex = CraftBase {
        name: "Runeforged Exquisite Vest".into(),
        item_type: "Body Armour".into(),
        tags: vec![
            "armour".into(),
            "body_armour".into(),
            "dex_armour".into(),
            "default".into(),
        ],
        evasion: 187.0,
        energy_shield: 58.0,
        ..Default::default()
    };
    export.bases.push(vile_robe.clone());
    export.bases.push(runeforged_dex.clone());
    export.mods.push(sample_mod(
        "Strength6",
        &["str_armour", "ring", "default"],
        &[1, 1, 0],
        ModPoolKind::Item,
    ));
    export.mods.push(sample_mod(
        "Dexterity6",
        &["dex_armour", "ring", "default"],
        &[1, 1, 0],
        ModPoolKind::Item,
    ));
    export.mods.push(sample_mod(
        "Intelligence6",
        &["int_armour", "ring", "default"],
        &[1, 1, 0],
        ModPoolKind::Item,
    ));
    let pool = CraftPool::from_export(export);

    let greater_inf = CraftEssence {
        id: "CurrencyGreaterEssenceAttribute".into(),
        name: "Greater Essence of the Infinite".into(),
        tier: "Greater".into(),
        mods: HashMap::from([("Body Armour".into(), "EssenceDisplayAttributes3".into())]),
        ..Default::default()
    };
    assert_eq!(
        EssenceResolver::resolve_with_pool(&greater_inf, &vile_robe, &pool),
        Some(ResolvedEssenceOutcome::GuaranteedMod(
            "Intelligence6".into()
        ))
    );
    assert_eq!(
        EssenceResolver::resolve(&greater_inf, &vile_robe),
        Some(ResolvedEssenceOutcome::GuaranteedMod(
            "Intelligence6".into()
        ))
    );

    let greater_enh = CraftEssence {
        id: "CurrencyGreaterEssenceDefences".into(),
        name: "Greater Essence of Enhancement".into(),
        tier: "Greater".into(),
        mods: HashMap::from([("Body Armour".into(), "EssenceDisplayDefences3".into())]),
        ..Default::default()
    };
    assert_eq!(
        EssenceResolver::resolve(&greater_enh, &runeforged_dex),
        Some(ResolvedEssenceOutcome::GuaranteedMod(
            "LocalIncreasedEvasionRatingPercent5".into()
        ))
    );
}

#[test]
fn eligible_mods_partitions_tier_rank_by_pool_and_rejects_unique_veiled_and_sorts_dup_bases() {
    let mut export = CraftPoolExport::default();
    // Duplicate non-hidden bases: higher req_level (endgame) must win!
    export.bases.push(CraftBase {
        name: "Ascetic Garb".into(),
        item_type: "Body Armour".into(),
        req_level: 16,
        hidden: false,
        ..Default::default()
    });
    export.bases.push(CraftBase {
        name: "Ascetic Garb".into(),
        item_type: "Body Armour".into(),
        req_level: 68,
        hidden: false,
        ..Default::default()
    });
    // Same group name in ModItem (iLv 40, 80) and ModVeiled (iLv 65): ModItem must keep T1=80, T2=40!
    let mut m_item_lo = sample_mod(
        "ItemLife1",
        &["body_armour", "default"],
        &[1, 0],
        ModPoolKind::Item,
    );
    m_item_lo.group = "SharedLife".into();
    m_item_lo.level = 40;
    let mut m_item_hi = sample_mod(
        "ItemLife2",
        &["body_armour", "default"],
        &[1, 0],
        ModPoolKind::Item,
    );
    m_item_hi.group = "SharedLife".into();
    m_item_hi.level = 80;
    let mut m_veiled = sample_mod(
        "VeiledLife",
        &["body_armour", "default"],
        &[1, 0],
        ModPoolKind::Veiled,
    );
    m_veiled.group = "SharedLife".into();
    m_veiled.level = 65;
    let kulemak = sample_mod(
        "UniqueKulemakChaos1",
        &["kulemak_abyss_special_prefix", "default"],
        &[1, 0],
        ModPoolKind::Veiled,
    );
    let watcher = sample_mod(
        "UniqueWatcherVeiledAoe",
        &["watcher_abyss_suffix", "default"],
        &[1, 0],
        ModPoolKind::Veiled,
    );
    export
        .mods
        .extend([m_item_lo, m_item_hi, m_veiled, kulemak, watcher]);

    let pool = CraftPool::from_export(export);
    assert_eq!(pool.find_base("Ascetic Garb").unwrap().req_level, 68);

    let tags: HashSet<&str> = ["body_armour", "default"].into_iter().collect();
    let elig = pool.eligible_mods_for_item(
        &tags,
        82,
        &[ModPoolKind::Item, ModPoolKind::Veiled],
        None,
        true,
    );
    let item_lo = elig.iter().find(|e| e.mod_entry.id == "ItemLife1").unwrap();
    let item_hi = elig.iter().find(|e| e.mod_entry.id == "ItemLife2").unwrap();
    let veiled = elig
        .iter()
        .find(|e| e.mod_entry.id == "VeiledLife")
        .unwrap();
    assert_eq!((item_hi.tier_rank, item_hi.total_tiers_for_base), (1, 2));
    assert_eq!((item_lo.tier_rank, item_lo.total_tiers_for_base), (2, 2));
    assert_eq!((veiled.tier_rank, veiled.total_tiers_for_base), (1, 1));
    assert!(!elig.iter().any(|e| e.mod_entry.id.starts_with("Unique")));
}

#[test]
fn r02_03_08_10_14_warstaff_qualifiers_fists_of_stone_skeleton_and_cap_parens() {
    let mut export = CraftPoolExport::default();
    export
        .renamed_bases
        .insert("Armoured Vest".into(), "Adorned Coat".into());
    export.bases.push(CraftBase {
        name: "Adorned Coat".into(),
        item_type: "Body Armour".into(),
        max_prefixes: 3,
        max_suffixes: 3,
        ..Default::default()
    });
    export.bases.push(CraftBase {
        name: "Fists of Stone".into(),
        item_type: "Gloves".into(),
        max_prefixes: 3,
        max_suffixes: 3,
        ..Default::default()
    });
    export.bases.push(CraftBase {
        name: "Slicing Quarterstaff".into(),
        item_type: "Staff".into(),
        sub_type: "Warstaff".into(),
        tags: vec!["weapon".into(), "warstaff".into(), "two_hand_weapon".into()],
        max_prefixes: 3,
        max_suffixes: 3,
        ..Default::default()
    });
    export.bases.push(CraftBase {
        name: "Voltaic Staff".into(),
        item_type: "Staff".into(),
        sub_type: String::new(),
        tags: vec!["staff".into(), "twohand".into()],
        max_prefixes: 3,
        max_suffixes: 3,
        ..Default::default()
    });
    let pool = CraftPool::from_export(export);

    // R02-03: Staff with sub_type == "Warstaff" / tag "warstaff" maps to "Warstaff"
    let qstaff = pool.find_base("Slicing Quarterstaff").unwrap();
    let caster_staff = pool.find_base("Voltaic Staff").unwrap();
    assert_eq!(
        EssenceResolver::essence_slot_key_with_pool(qstaff, Some(&pool)),
        "Warstaff"
    );
    assert_eq!(
        EssenceResolver::essence_slot_key_with_pool(caster_staff, Some(&pool)),
        "Staff"
    );

    // R02-08: Leading Superior / Exceptional / Socketed stripped in find_base
    assert_eq!(
        pool.find_base("Superior Adorned Coat").unwrap().name,
        "Adorned Coat"
    );
    assert_eq!(
        pool.find_base("Exceptional Armoured Vest").unwrap().name,
        "Adorned Coat"
    );
    assert_eq!(
        pool.find_base("Socketed Fists of Stone").unwrap().name,
        "Fists of Stone"
    );

    // R02-10: Right-to-left " of " split & span for "Fists of Stone" and renamed bases
    let magic_fists = "Bully's Fists of Stone of the Lizard";
    let (b_fists, s, e) = pool.find_base_span_in_magic_name(magic_fists).unwrap();
    assert_eq!(b_fists.name, "Fists of Stone");
    assert_eq!(&magic_fists[s..e], "Fists of Stone");
    assert_eq!(magic_fists[..s].trim(), "Bully's");
    assert_eq!(magic_fists[e..].trim(), "of the Lizard");

    let magic_ren = "Superior Bully's Armoured Vest of the Lizard";
    let (b_ren, rs, re) = pool.find_base_span_in_magic_name(magic_ren).unwrap();
    assert_eq!(b_ren.name, "Adorned Coat");
    assert_eq!(&magic_ren[rs..re], "Armoured Vest");

    // R02-14: normalize_stat_skeleton strips (unscalable) and normalizes negative ranges
    assert_eq!(
        normalize_stat_skeleton("+3(3) to Level of all Spell Skills (unscalable) (fractured)"),
        "+# to level of all spell skills"
    );
    assert_eq!(
        normalize_stat_skeleton("Curse Skills have (-50-30)% reduced Skill Effect Duration"),
        normalize_stat_skeleton("Curse Skills have -20(-50-30)% reduced Skill Effect Duration")
    );
    assert_eq!(
        normalize_stat_skeleton("Curse Skills have (-50-30)% reduced Skill Effect Duration"),
        normalize_stat_skeleton("Curse Skills have -20% reduced Skill Effect Duration")
    );
    // Alt+Ctrl+C `(1)` / `(-1)` cap annotations parse cleanly!
    assert_eq!(
        parse_base_affix_caps_from_implicits(
            "Dusk Ring",
            "Ring",
            &[
                "+1(1) Prefix Modifier allowed".into(),
                "-1(-1) Suffix Modifier allowed".into(),
            ]
        ),
        (4, 2)
    );
}
