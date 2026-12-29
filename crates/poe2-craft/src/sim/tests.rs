use super::*;
use crate::solver::tests::{build_m3_test_economy, build_m3_test_pool};
use crate::solver::{CraftSolverConfig, CraftTargetSpec, solve_min_ev};

#[test]
fn artificial_gap_gt_10pct_triggers_gap_warning() {
    let pool = build_m3_test_pool();
    let eco = build_m3_test_economy();
    let weights = WeightTable::builtin_clean_room();
    let wallet = WalletState::default();
    let item = CraftItemState::parse(
        "Item Class: Rings\nRarity: Magic\nRuby Ring of the Whelpling\n--------\nItem Level: 82\n--------\n{ Suffix Modifier \"of the Whelpling\" (Tier: 3) }\n+8% to Fire Resistance\n",
        Some(&pool),
    );
    let targets = vec![CraftTargetSpec {
        group: "IncreasedLife".into(),
        label: "T2+ Life".into(),
        affix_type: AffixSlot::Prefix,
        min_tier: 2,
        min_ilvl: 54,
        essence_mod_id: Some("IncreasedLife7".into()),
        trade_hashes: vec!["3299347043".into()],
        min_roll_floor: Some(100.0),
    }];
    let mut pol = solve_min_ev(
        &pool,
        &item,
        &targets,
        &weights,
        &wallet,
        Some(&eco),
        &CraftSolverConfig::default(),
    );
    // Inject artificial 25% underestimate in abstract_ev_ex -> gap warning MUST fire!
    pol.abstract_ev_ex = 5.0; // real Greater Essence cost is 8.0 Ex -> 37.5% gap!
    let mc = verify_policy_mc(
        &pol,
        &item,
        &pool,
        &weights,
        &wallet,
        Some(&eco),
        10_000,
        99,
    );
    assert!(mc.abstract_vs_concrete_gap_pct > 10.0);
    assert!(
        mc.gap_warning.is_some(),
        "gap_warning must fire whenever |mean - abstract_ev| / max(1, mean) > 10%"
    );

    // And check threshold helper directly at 9% (no warning) vs 11% (warning)
    let (pct9, w9) = evaluate_mc_gap_warning(100.0, 91.0);
    assert!((pct9 - 9.0).abs() < 1e-6);
    assert!(w9.is_none());
    let (pct11, w11) = evaluate_mc_gap_warning(100.0, 89.0);
    assert!((pct11 - 11.0).abs() < 1e-6);
    assert!(w11.is_some());
}

#[test]
fn virtual_bench_actions_undo_cap_reset_and_clipboard_roundtrip() {
    let pool = build_m3_test_pool();
    let eco = build_m3_test_economy();
    let weights = WeightTable::builtin_clean_room();

    let item = CraftItemState::parse(
        "Item Class: Rings\nRarity: Normal\nBreach Ring\n--------\nItem Level: 82\n--------\n+20% to Maximum Quality (implicit)\n",
        Some(&pool),
    );
    let mut bench = VirtualBenchState::from_item(item, 2026);
    assert_eq!(bench.item.max_quality, 40);

    // 1. Transmute -> Magic
    let r1 = bench
        .apply_action(&CraftPlanAction::Transmute, &pool, &weights, Some(&eco))
        .expect("transmute should succeed");
    assert_eq!(bench.item.rarity, ItemRarity::Magic);
    assert_eq!(bench.item.explicit_mods.len(), 1);
    assert!(r1.cost_ex > 0.0);

    // 2. Augment -> 2-mod Magic
    bench
        .apply_action(&CraftPlanAction::Augment, &pool, &weights, Some(&eco))
        .expect("augment should succeed");
    assert_eq!(bench.item.explicit_mods.len(), 2);

    // 3. Regal -> 3-mod Rare
    bench
        .apply_action(&CraftPlanAction::Regal, &pool, &weights, Some(&eco))
        .expect("regal should succeed");
    assert_eq!(bench.item.rarity, ItemRarity::Rare);
    assert_eq!(bench.item.explicit_mods.len(), 3);

    // 4. Stage unrevealed Desecrated -> 4 mods -> Fracture Orb (1/3 trick!)
    bench
        .apply_action(
            &CraftPlanAction::DesecrateStageUnrevealed {
                bone_tier: AbyssalBoneTier::Preserved,
                necro: None,
            },
            &pool,
            &weights,
            Some(&eco),
        )
        .expect("staging unrevealed desecrated should succeed");
    assert_eq!(bench.item.explicit_mods.len(), 4);
    assert!(bench.item.has_unrevealed_desecrated());

    let r_frac = bench
        .apply_action(&CraftPlanAction::FractureOrb, &pool, &weights, Some(&eco))
        .expect("fracture orb on 3 normal + 1 unrevealed desecrated must succeed");
    assert!(r_frac.summary.contains("33.3%"));
    assert!(bench.item.has_fractured());
    assert!(
        !bench
            .item
            .explicit_mods
            .iter()
            .any(|m| m.is_unrevealed_desecrated && m.is_fractured),
        "Unrevealed Desecrated mod must NEVER be fractured!"
    );

    // 5. Catalyst quality on Breach Ring respects 40% cap + Clipboard text roundtrips cleanly!
    bench.set_catalyst(Some("Life and Mana".to_string()), 40);
    assert_eq!(bench.catalyst_quality, 40);
    let clip = bench.to_pob_clipboard_text();
    assert!(clip.contains("Quality (Life and Mana Modifiers): +40% (augmented)"));
    assert!(clip.contains("(fractured)"));
    assert!(clip.contains("Desecrated Prefix") || clip.contains("Desecrated Suffix"));

    let reparsed = CraftItemState::parse(&clip, Some(&pool));
    assert_eq!(reparsed.base_name, "Breach Ring");
    assert_eq!(reparsed.rarity, ItemRarity::Rare);
    assert_eq!(reparsed.quality, 40);
    assert!(reparsed.has_fractured());
    assert!(reparsed.has_unrevealed_desecrated());
    assert_eq!(reparsed.explicit_mods.len(), 4);

    // 6. Undo restores previous catalyst + fracture state accurately
    assert!(bench.undo());
    assert_eq!(bench.catalyst_quality, 0);
    assert!(bench.undo());
    assert!(!bench.item.has_fractured());

    // 7. Reset restores exact initial Normal Breach Ring and clears spent ledger
    bench.reset();
    assert_eq!(bench.item.rarity, ItemRarity::Normal);
    assert!(bench.item.explicit_mods.is_empty());
    assert_eq!(bench.total_spent_ex, 0.0);
    assert!(bench.undo_stack.is_empty());
    assert!(!bench.undo());

    // 8. Undo stack cap strictly enforced at 50 entries!
    for i in 0..65u8 {
        bench.set_catalyst(Some("Life".to_string()), i % 40);
    }
    assert_eq!(bench.undo_stack.len(), MAX_UNDO_STACK);
}

#[test]
fn what_if_mod_editor_add_edit_roll_remove_and_error_guards() {
    let pool = build_m3_test_pool();
    let item = CraftItemState::parse(
        "Item Class: Rings\nRarity: Rare\nTest Loop\nRuby Ring\n--------\nItem Level: 82\n",
        Some(&pool),
    );
    let mut bench = VirtualBenchState::from_item(item, 77);

    // Add T1 Life at min roll (0.0 -> +140)
    bench
        .add_what_if_mod("IncreasedLife9", 0.0, &pool)
        .expect("add T1 Life");
    assert_eq!(bench.item.explicit_mods[0].line, "+140 to maximum Life");

    // Edit roll to max (1.0 -> +159) and mid (0.5 -> +150)
    bench
        .edit_what_if_roll(0, 1.0, &pool)
        .expect("edit to max roll");
    assert_eq!(bench.item.explicit_mods[0].line, "+159 to maximum Life");

    bench
        .edit_what_if_roll(0, 0.5, &pool)
        .expect("edit to mid roll");
    assert_eq!(bench.item.explicit_mods[0].line, "+150 to maximum Life");

    // Duplicate group rejected cleanly
    assert!(bench.add_what_if_mod("IncreasedLife7", 1.0, &pool).is_err());

    // Remove mod cleanly
    bench.remove_what_if_mod(0).expect("remove mod 0");
    assert!(bench.item.explicit_mods.is_empty());
    assert!(bench.remove_what_if_mod(0).is_err());

    // Corrupted item refuses virtual actions cleanly (zero panics!)
    let corr = CraftItemState::parse(
        "Item Class: Rings\nRarity: Rare\nDead Band\nRuby Ring\n--------\nItem Level: 82\n--------\n+40 to maximum Life\n--------\nCorrupted\n",
        Some(&pool),
    );
    let mut c_bench = VirtualBenchState::from_item(corr, 1);
    assert!(
        c_bench
            .apply_action(
                &CraftPlanAction::Exalt,
                &pool,
                &WeightTable::builtin_clean_room(),
                None
            )
            .is_err()
    );
}

#[test]
fn bench_10k_concrete_mc_only() {
    let pool = build_m3_test_pool();
    let eco = build_m3_test_economy();
    let weights = WeightTable::builtin_clean_room();
    let wallet = WalletState::default();
    let item = CraftItemState::parse(
        "Item Class: Rings\nRarity: Normal\nRuby Ring\n--------\nItem Level: 82\n",
        Some(&pool),
    );
    let targets = vec![
        CraftTargetSpec {
            group: "IncreasedLife".into(),
            label: "T2+ Life".into(),
            affix_type: AffixSlot::Prefix,
            min_tier: 2,
            min_ilvl: 54,
            essence_mod_id: Some("IncreasedLife7".into()),
            trade_hashes: vec!["3299347043".into()],
            min_roll_floor: Some(100.0),
        },
        CraftTargetSpec {
            group: "FireResistance".into(),
            label: "T1 Fire Res".into(),
            affix_type: AffixSlot::Suffix,
            min_tier: 1,
            min_ilvl: 80,
            essence_mod_id: None,
            trade_hashes: vec!["3372524247".into()],
            min_roll_floor: Some(41.0),
        },
    ];
    let pol = solve_min_ev(
        &pool,
        &item,
        &targets,
        &weights,
        &wallet,
        Some(&eco),
        &CraftSolverConfig::default(),
    );
    let mc = verify_policy_mc(
        &pol,
        &item,
        &pool,
        &weights,
        &wallet,
        Some(&eco),
        10_000,
        1337,
    );
    println!(
        "[bench_10k_concrete_mc_only] trials={} elapsed={:.2}ms mean={:.2}Ex p50={:.2}Ex p90={:.2}Ex gap={:.2}%",
        mc.trials, mc.elapsed_ms, mc.mean_ex, mc.p50_ex, mc.p90_ex, mc.abstract_vs_concrete_gap_pct
    );
    assert_eq!(mc.trials, 10_000);
    assert!(mc.success_rate > 0.99);
    #[cfg(not(debug_assertions))]
    assert!(
        mc.elapsed_ms < 25.0,
        "10k Concrete MC took {:.2} ms in release (expected < 25 ms)!",
        mc.elapsed_ms
    );
}

#[test]
fn virtual_bench_error_rollback_jewel_bone_guard_and_perfect_essence_dup_group_guard() {
    let pool = build_m3_test_pool();
    let eco = build_m3_test_economy();
    let weights = WeightTable::builtin_clean_room();

    // 1. PerfectEssence duplicate group guard + full undo rollback preserves removed mod!
    let ring_with_life = CraftItemState::parse(
        "Item Class: Rings\nRarity: Rare\nVital Band\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Vigorous\" (Tier: 1) }\n+150 to maximum Life (fractured)\n{ Suffix Modifier \"of the Whelpling\" (Tier: 3) }\n+8% to Fire Resistance\n",
        Some(&pool),
    );
    let mut bench = VirtualBenchState::from_item(ring_with_life, 42);
    let before_mods: Vec<String> = bench
        .item
        .explicit_mods
        .iter()
        .map(|m| m.line.clone())
        .collect();
    let err = bench.apply_action(
        &CraftPlanAction::PerfectEssence {
            essence_id: "Metadata/Items/Currency/CurrencyPerfectEssenceLife".into(),
            target_idx: 0,
            crystallisation: Some(AffixSlot::Suffix),
        },
        &pool,
        &weights,
        Some(&eco),
    );
    assert!(
        err.is_err(),
        "PerfectEssence must reject duplicate mod group 'IncreasedLife'"
    );
    let after_mods: Vec<String> = bench
        .item
        .explicit_mods
        .iter()
        .map(|m| m.line.clone())
        .collect();
    assert_eq!(
        after_mods, before_mods,
        "Mid-action error must roll back cleanly and preserve the previously removed suffix mod!"
    );
    assert_eq!(bench.total_spent_ex, 0.0);
    assert!(bench.step_log.is_empty());
    assert!(bench.undo_stack.is_empty());

    // 2. DesecrateBone & DesecrateStageUnrevealed reject Jewels cleanly!
    let mut jewel = CraftItemState::parse(
        "Item Class: Jewels\nRarity: Rare\nCrimson Jewel\n--------\nItem Level: 82\n--------\n+10% to Fire Resistance\n",
        Some(&pool),
    );
    jewel.item_type = "Jewel".to_string();
    let mut j_bench = VirtualBenchState::from_item(jewel, 99);
    assert!(
        j_bench
            .apply_action(
                &CraftPlanAction::DesecrateBone {
                    bone_tier: AbyssalBoneTier::Preserved,
                    necro: None,
                    echoes: false,
                },
                &pool,
                &weights,
                Some(&eco),
            )
            .is_err(),
        "DesecrateBone must reject Jewels"
    );
    assert!(
        j_bench
            .apply_action(
                &CraftPlanAction::DesecrateStageUnrevealed {
                    bone_tier: AbyssalBoneTier::Preserved,
                    necro: None,
                },
                &pool,
                &weights,
                Some(&eco),
            )
            .is_err(),
        "DesecrateStageUnrevealed must reject Jewels"
    );
    assert_eq!(j_bench.item.explicit_mods.len(), 1);
}

#[test]
fn trade_owned_free_mc_charges_base_cost_on_restart_fresh_base() {
    let pool = build_m3_test_pool();
    let eco = build_m3_test_economy();
    let weights = WeightTable::builtin_clean_room();

    // Start on a permanently bricked Rare Ruby Ring with FRACTURED low-tier Life (`IncreasedLife1`,
    // iLv 1 < 54): since `IncreasedLife` is fractured at low tier, NO orb can ever remove it or
    // roll T2+ Life on this base, so `RestartFreshBase` is uniquely optimal on Step 0!
    let bricked_ring = CraftItemState::parse(
        "Item Class: Rings\nRarity: Rare\nBroken Band\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Hale\" (Tier: 4) }\n+10 to maximum Life (fractured)\n",
        Some(&pool),
    );
    let targets = vec![CraftTargetSpec {
        group: "IncreasedLife".into(),
        label: "T2+ Life".into(),
        affix_type: AffixSlot::Prefix,
        min_tier: 2,
        min_ilvl: 54,
        essence_mod_id: Some("IncreasedLife7".into()),
        trade_hashes: vec!["3299347043".into()],
        min_roll_floor: None,
    }];
    let mut trade_owned_free = WalletState::new("Conquerors of Wraeclast");
    trade_owned_free.mode = BudgetMode::TradeLiquid;
    trade_owned_free.valuation = WalletValuationMode::OwnedFree;
    trade_owned_free.budget_ex = Some(500.0);
    // Own plenty of Transmutes + Greater Transmutes + Greater Essences so ONLY restarting
    // onto a fresh base costs Exalts!
    trade_owned_free.add_to_stack("Orb of Transmutation", 50);
    trade_owned_free.add_to_stack("Greater Orb of Transmutation", 50);
    trade_owned_free.add_to_stack("Orb of Augmentation", 50);
    trade_owned_free.add_to_stack("Greater Essence of the Body", 50);

    let cfg = CraftSolverConfig {
        base_cost_ex: 25.0,
        base_stock_ssf: 3,
        ..CraftSolverConfig::default()
    };
    let pol = solve_min_ev(
        &pool,
        &bricked_ring,
        &targets,
        &weights,
        &trade_owned_free,
        Some(&eco),
        &cfg,
    );
    assert!(pol.feasible);
    assert_eq!(
        pol.select_action(
            &CraftAbstractState::project_from_concrete(&bricked_ring, &targets),
            true,
            None,
        ),
        Some(&CraftPlanAction::RestartFreshBase),
        "Fractured low-tier Life ring must restart on fresh base"
    );
    let mc = verify_policy_mc(
        &pol,
        &bricked_ring,
        &pool,
        &weights,
        &trade_owned_free,
        Some(&eco),
        500,
        777,
    );
    assert!(mc.success_rate > 0.99);
    assert!(
        mc.mean_ex >= 24.9,
        "Trade OwnedFree MUST charge base_cost_ex (25 Ex) on RestartFreshBase instead of granting 3 free SSF bases, got mean_ex={:.2}",
        mc.mean_ex
    );
}

#[test]
fn virtual_bench_step_log_capped_at_100_across_150_steps_with_clean_undo() {
    let pool = build_m3_test_pool();
    let eco = build_m3_test_economy();
    let weights = WeightTable::builtin_clean_room();
    let item = CraftItemState::parse(
        "Item Class: Rings\nRarity: Normal\nRuby Ring\n--------\nItem Level: 82\n",
        Some(&pool),
    );
    let mut bench = VirtualBenchState::from_item(item, 12345);

    // Execute 150 steps (75 x Transmute + RestartFreshBase pairs)
    for _ in 0..75 {
        bench
            .apply_action(&CraftPlanAction::Transmute, &pool, &weights, Some(&eco))
            .expect("transmute succeeds");
        bench
            .apply_action(
                &CraftPlanAction::RestartFreshBase,
                &pool,
                &weights,
                Some(&eco),
            )
            .expect("restart succeeds");
    }
    assert_eq!(bench.step_log.len(), MAX_STEP_LOG);
    assert_eq!(bench.step_log.first().unwrap().step_num, 51);
    assert_eq!(bench.step_log.last().unwrap().step_num, 150);
    assert_eq!(bench.next_step_num, 151);

    // Undo removes step 150 cleanly and restores monotonic next_step_num = 150
    assert!(bench.undo());
    assert_eq!(bench.step_log.len(), MAX_STEP_LOG - 1);
    assert_eq!(bench.step_log.last().unwrap().step_num, 149);
    assert_eq!(bench.next_step_num, 150);

    // Next action gets step_num 150 again
    bench
        .apply_action(
            &CraftPlanAction::RestartFreshBase,
            &pool,
            &weights,
            Some(&eco),
        )
        .expect("re-applied restart succeeds");
    assert_eq!(bench.step_log.len(), MAX_STEP_LOG);
    assert_eq!(bench.step_log.last().unwrap().step_num, 150);
}

#[test]
fn bug_hunter_2_sim_and_virtual_bench_regressions() {
    let pool = build_m3_test_pool();
    let eco = build_m3_test_economy();
    let weights = WeightTable::builtin_clean_room();

    // 1. [HIGH #5 + LOW #14] parse_numeric_range / render_mod_stats_at_roll must never panic on
    //    "()", non-ASCII first char, or NaN roll_pct!
    assert_eq!(
        render_mod_stats_at_roll(&["Grants () effect".into()], 0.5),
        "Grants () effect"
    );
    assert_eq!(
        render_mod_stats_at_roll(&["(–10-20)% reduced Cost".into()], 0.5),
        "(–10-20)% reduced Cost"
    );
    let nan_rendered = render_mod_stats_at_roll(&["+(10.0-20.0) to Life".into()], f64::NAN);
    assert!(
        !nan_rendered.contains("NaN"),
        "NaN roll_pct must default to 0.5, got {nan_rendered}"
    );
    assert_eq!(nan_rendered, "+15.0 to Life");

    // 2. [HIGH #8] Withered Wand remove_what_if_mod preserves intrinsic base negative tags!
    let withered = CraftItemState::parse(
        "Item Class: Wands\nRarity: Rare\nChaos Stick\nWithered Wand\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Chaotic\" (Tier: 1) }\n+4 to Level of all Chaos Spell Skills\n",
        Some(&pool),
    );
    let mut w_bench = VirtualBenchState::from_item(withered, 7);
    w_bench
        .remove_what_if_mod(0)
        .expect("remove chaos spell mod");
    assert!(
        w_bench.item.effective_tags.contains("no_fire_spell_mods")
            && w_bench.item.effective_tags.contains("no_cold_spell_mods")
            && w_bench
                .item
                .effective_tags
                .contains("no_lightning_spell_mods")
            && w_bench
                .item
                .effective_tags
                .contains("no_physical_spell_mods"),
        "Withered Wand base tags must survive remove_what_if_mod: {:?}",
        w_bench.item.effective_tags
    );

    // 3. [HIGH #8] RestartFreshBase clears unidentified, hybrid_ambiguous, quality, runes, enchants!
    let mut messy = CraftItemState::parse(
        "Item Class: Rings\nRarity: Rare\nMessy Band\nRuby Ring\n--------\nQuality (Life Modifiers): +20% (augmented)\nSockets: S\n--------\nItem Level: 82\n--------\nAllocates Inspiring Ally (enchant)\n--------\n+12% to Fire Resistance (rune)\n--------\n+150 to maximum Life\n",
        Some(&pool),
    );
    messy.unidentified = true;
    messy.hybrid_ambiguous = true;
    messy.hybrid_warning = Some("ambiguous".into());
    let mut m_bench = VirtualBenchState::from_item(messy, 9);
    m_bench
        .apply_action(
            &CraftPlanAction::RestartFreshBase,
            &pool,
            &weights,
            Some(&eco),
        )
        .expect("restart fresh base should succeed even on unidentified item");
    assert!(!m_bench.item.unidentified);
    assert!(!m_bench.item.hybrid_ambiguous);
    assert!(m_bench.item.hybrid_warning.is_none());
    assert_eq!(m_bench.item.quality, 0);
    assert!(m_bench.item.catalyst_kind.is_none());
    assert_eq!(m_bench.catalyst_quality, 0);
    assert!(m_bench.catalyst_tag.is_none());
    assert_eq!(m_bench.item.sockets, 0);
    assert!(m_bench.item.runes.is_empty());
    assert!(m_bench.item.enchant_lines.is_empty());
    assert!(m_bench.item.anoint.is_none());
    assert!(m_bench.item.is_craftable());

    // 4. [HIGH #8] to_pob_clipboard_text preserves BOTH fractured AND desecrated on roundtrip!
    let frac_desec = CraftItemState::parse(
        "Item Class: Rings\nRarity: Rare\nLocked Band\nRuby Ring\n--------\nItem Level: 82\n--------\n+150 to maximum Life (desecrated) (fractured)\n",
        Some(&pool),
    );
    let fd_bench = VirtualBenchState::from_item(frac_desec, 11);
    let clip = fd_bench.to_pob_clipboard_text();
    assert!(
        clip.contains("(desecrated)") && clip.contains("(fractured)"),
        "clip={clip}"
    );
    let reparsed = CraftItemState::parse(&clip, Some(&pool));
    assert!(reparsed.explicit_mods[0].is_fractured);
    assert!(reparsed.explicit_mods[0].is_desecrated);
}

#[test]
fn r03_10_r03_11_r03_18_r03_19_r03_20_r03_21_r03_22_r03_25_sim_regressions() {
    let mut export = crate::data::CraftPoolExport::default();
    export.bases.push(CraftBase {
        name: "Ruby Ring".into(),
        item_type: "Ring".into(),
        tags: vec!["ring".into(), "default".into()],
        implicit: "+(20-30)% to Fire Resistance".into(),
        max_prefixes: 3,
        max_suffixes: 3,
        ..Default::default()
    });
    export.bases.push(CraftBase {
        name: "Ultimate Life Flask".into(),
        item_type: "Flask".into(),
        tags: vec!["flask".into(), "life_flask".into(), "default".into()],
        max_prefixes: 1,
        max_suffixes: 1,
        ..Default::default()
    });
    export.mods.push(CraftMod {
        id: "FlaskPre1".into(),
        pool: ModPoolKind::Flask,
        affix: "Prefix".into(),
        name: "Saturated".into(),
        group: "FlaskRecovery".into(),
        level: 10,
        stats: vec!["(40-50)% more Recovery".into()],
        weight_keys: vec!["life_flask".into(), "default".into()],
        weight_vals: vec![1, 0],
        mod_tags: vec![],
        added_tags: vec![],
        trade_hashes: vec![],
    });
    export.mods.push(CraftMod {
        id: "FlaskPre2".into(),
        pool: ModPoolKind::Flask,
        affix: "Prefix".into(),
        name: "Bubbling".into(),
        group: "FlaskInstant".into(),
        level: 15,
        stats: vec!["50% of Recovery applied Instantly".into()],
        weight_keys: vec!["life_flask".into(), "default".into()],
        weight_vals: vec![1, 0],
        mod_tags: vec![],
        added_tags: vec![],
        trade_hashes: vec![],
    });
    export.mods.push(CraftMod {
        id: "Veiled1".into(),
        pool: ModPoolKind::Veiled,
        affix: "Prefix".into(),
        name: "Ulaman's".into(),
        group: "VeiledG1".into(),
        level: 65,
        stats: vec!["+(50-60) to maximum Life".into()],
        weight_keys: vec!["ring".into(), "default".into()],
        weight_vals: vec![1, 0],
        mod_tags: vec![],
        added_tags: vec![],
        trade_hashes: vec![],
    });
    export.mods.push(CraftMod {
        id: "Veiled2".into(),
        pool: ModPoolKind::Veiled,
        affix: "Suffix".into(),
        name: "Kurgal's".into(),
        group: "VeiledG2".into(),
        level: 65,
        stats: vec!["+(15-20)% to Fire Resistance".into()],
        weight_keys: vec!["ring".into(), "default".into()],
        weight_vals: vec![1, 0],
        mod_tags: vec![],
        added_tags: vec![],
        trade_hashes: vec![],
    });
    export.mods.push(CraftMod {
        id: "Blood1".into(),
        pool: ModPoolKind::Bloodmarked,
        affix: "Suffix".into(),
        name: "of Blood".into(),
        group: "BloodG1".into(),
        level: 65,
        stats: vec!["+10 to Strength".into()],
        weight_keys: vec!["ring".into(), "default".into()],
        weight_vals: vec![1, 0],
        mod_tags: vec![],
        added_tags: vec![],
        trade_hashes: vec![],
    });
    export.mods.push(CraftMod {
        id: "Blood2".into(),
        pool: ModPoolKind::Bloodmarked,
        affix: "Suffix".into(),
        name: "of Gore".into(),
        group: "BloodG2".into(),
        level: 65,
        stats: vec!["+10 to Dexterity".into()],
        weight_keys: vec!["ring".into(), "default".into()],
        weight_vals: vec![1, 0],
        mod_tags: vec![],
        added_tags: vec![],
        trade_hashes: vec![],
    });
    export.mods.push(CraftMod {
        id: "CorruptedImp".into(),
        pool: ModPoolKind::Corrupted,
        affix: "Corrupted".into(),
        name: "Vaal".into(),
        group: "CorrG".into(),
        level: 1,
        stats: vec!["+1% to maximum Fire Resistance".into()],
        weight_keys: vec!["ring".into(), "default".into()],
        weight_vals: vec![1, 0],
        mod_tags: vec![],
        added_tags: vec![],
        trade_hashes: vec![],
    });
    let db = CraftPool::from_export(export);
    let weights = WeightTable::builtin_clean_room();

    // 1. R03-10 & R03-11: Flask Transmute uses ModPoolKind::Flask; Flask rejects Alchemy & Regal!
    let flask_item = CraftItemState::parse(
        "Item Class: Life Flasks\nRarity: Normal\nUltimate Life Flask\n--------\nItem Level: 80\n",
        Some(&db),
    );
    let mut f_bench = VirtualBenchState::from_item_with_db(flask_item, 10, Some(&db));
    assert!(
        f_bench
            .apply_action(&CraftPlanAction::Alchemy, &db, &weights, None)
            .is_err()
    );
    f_bench
        .apply_action(&CraftPlanAction::Transmute, &db, &weights, None)
        .expect("Flask Transmute must roll from ModPoolKind::Flask");
    assert_eq!(f_bench.item.rarity, ItemRarity::Magic);
    assert!(
        f_bench
            .apply_action(&CraftPlanAction::Regal, &db, &weights, None)
            .is_err()
    );

    // R03-21: What-If on Magic Flask cannot promote to Rare or exceed 1 Prefix!
    assert!(
        f_bench.add_what_if_mod("FlaskPre1", 0.5, &db).is_err()
            || f_bench.add_what_if_mod("FlaskPre2", 0.5, &db).is_err()
    );
    assert_eq!(f_bench.item.rarity, ItemRarity::Magic);

    // R03-11: Alchemy on Normal Ring with ZERO Item mods in pool returns Err!
    let empty_ring = CraftItemState::parse(
        "Item Class: Rings\nRarity: Normal\nRuby Ring\n--------\nItem Level: 82\n",
        Some(&db),
    );
    let mut empty_alch = VirtualBenchState::from_item_with_db(empty_ring, 11, Some(&db));
    assert!(
        empty_alch
            .apply_action(&CraftPlanAction::Alchemy, &db, &weights, None)
            .is_err()
    );
    assert_eq!(empty_alch.item.rarity, ItemRarity::Normal);

    // 2. R03-18: Rejected action at MAX_UNDO_STACK (50) must NOT evict oldest history!
    let ring = CraftItemState::parse(
        "Item Class: Rings\nRarity: Rare\nTest Band\nRuby Ring\n--------\nItem Level: 82\n",
        Some(&db),
    );
    let mut bench = VirtualBenchState::from_item_with_db(ring, 22, Some(&db));
    for i in 0..MAX_UNDO_STACK {
        bench.set_catalyst(Some("Life".into()), (i % 20) as u8);
    }
    assert_eq!(bench.undo_stack.len(), MAX_UNDO_STACK);
    let oldest_q = bench.undo_stack[0].catalyst_quality;
    assert!(
        bench
            .apply_action(&CraftPlanAction::Transmute, &db, &weights, None)
            .is_err()
    );
    assert_eq!(bench.undo_stack.len(), MAX_UNDO_STACK);
    assert_eq!(bench.undo_stack[0].catalyst_quality, oldest_q);

    // 3. R03-21: add_what_if_mod enforces Prefix|Suffix only, max-1 Desecrated, max-1 Bloodmarked!
    assert!(bench.add_what_if_mod("CorruptedImp", 0.5, &db).is_err());
    bench
        .add_what_if_mod("Veiled1", 0.5, &db)
        .expect("first Veiled ok");
    assert!(bench.add_what_if_mod("Veiled2", 0.5, &db).is_err());
    bench
        .add_what_if_mod("Blood1", 0.5, &db)
        .expect("first Bloodmarked ok");
    assert!(bench.add_what_if_mod("Blood2", 0.5, &db).is_err());

    // 4. R03-19: hybrid_ambiguous clears in recompute_item_bookkeeping once unresolved mod is removed!
    bench.item.hybrid_ambiguous = true;
    bench.item.hybrid_warning = Some("ambig".into());
    bench
        .remove_what_if_mod_with_db(0, Some(&db))
        .expect("remove mod 0");
    assert!(!bench.item.hybrid_ambiguous);
    assert!(bench.item.hybrid_warning.is_none());

    // 5. R03-22: to_pob_clipboard_text splits newline-separated multi-line mods with suffix tags!
    bench.item.explicit_mods[0].line = "Line One\nLine Two".into();
    bench.item.explicit_mods[0].is_fractured = true;
    let clip = bench.to_pob_clipboard_text();
    assert!(
        clip.contains("Line One (fractured)\nLine Two (fractured)\n"),
        "clip={clip}"
    );

    // 6. R03-25: RestartFreshBase resets corrupted implicit_lines from db.find_base!
    bench.item.implicit_lines = vec!["+1% to maximum Cold Resistance (corrupted)".into()];
    bench
        .apply_action(&CraftPlanAction::RestartFreshBase, &db, &weights, None)
        .expect("restart fresh base");
    assert_eq!(
        bench.item.implicit_lines,
        vec!["+25% to Fire Resistance".to_string()]
    );

    // 7. R03-20: from_item_with_db(..., None) preserves element-locked tags on Volatile Wand & Gelid Staff!
    let mut gelid = CraftItemState::parse(
        "Item Class: Staves\nRarity: Rare\nFrost Rod\nGelid Staff\n--------\nItem Level: 82\n--------\n+5 to Level of all Cold Spell Skills\n",
        None,
    );
    gelid.explicit_mods[0].added_tags = vec![
        "no_chaos_spell_mods".into(),
        "no_fire_spell_mods".into(),
        "no_lightning_spell_mods".into(),
        "no_physical_spell_mods".into(),
    ];
    let mut g_bench = VirtualBenchState::from_item_with_db(gelid, 33, None);
    g_bench
        .remove_what_if_mod(0)
        .expect("remove cold spell mod");
    assert!(g_bench.item.effective_tags.contains("no_fire_spell_mods"));
    assert!(
        g_bench
            .item
            .effective_tags
            .contains("no_lightning_spell_mods")
    );
}

#[test]
fn re_eval_03_04_hybrid_pair_parity_desec_frac_junk_and_restart_base_implicits() {
    let mk_rcm = |idx: usize, line: &str, slot: AffixSlot| ResolvedCraftMod {
        index: idx,
        mod_id: Some(format!("Mod{idx}")),
        group: format!("Grp{idx}"),
        slot,
        affix_name: Some("Test".into()),
        tier_rank: Some(1),
        tier_ilvl: Some(60),
        is_fractured: false,
        is_desecrated: false,
        is_unrevealed_desecrated: false,
        is_bloodmarked: false,
        grants_skill: false,
        mod_tags: vec![],
        added_tags: vec![],
        line: line.into(),
    };

    // 1. Defect 3a: Expanded classic hybrid pair families (`% increased Evasion` dual-defence,
    //    flat defence, Sceptre Spirit+Mana, Acc/ManaRegen+Light Radius).
    let ev_es_pair = vec![
        mk_rcm(
            0,
            "65% increased Evasion and Energy Shield",
            AffixSlot::Prefix,
        ),
        mk_rcm(1, "+45 to Evasion Rating", AffixSlot::Prefix),
    ];
    assert!(has_untouched_initial_hybrid_pair(&ev_es_pair, &ev_es_pair));
    assert!(!has_untouched_initial_hybrid_pair(
        &ev_es_pair[..1],
        &ev_es_pair
    ));

    let sceptre_pair = vec![
        mk_rcm(0, "40% increased Spirit", AffixSlot::Prefix),
        mk_rcm(1, "+60 to maximum Mana", AffixSlot::Prefix),
    ];
    assert!(has_untouched_initial_hybrid_pair(
        &sceptre_pair,
        &sceptre_pair
    ));

    let light_radius_pair = vec![
        mk_rcm(0, "+120 to Accuracy Rating", AffixSlot::Suffix),
        mk_rcm(1, "15% increased Light Radius", AffixSlot::Suffix),
    ];
    assert!(has_untouched_initial_hybrid_pair(
        &light_radius_pair,
        &light_radius_pair
    ));

    // 2. Defect 3b: A single 2-line hybrid mod must NOT self-match across its own sublines!
    let merged_plus_pair = vec![
        mk_rcm(
            0,
            "100% increased Physical Damage / +120 to Accuracy Rating",
            AffixSlot::Prefix,
        ),
        mk_rcm(1, "80% increased Armour", AffixSlot::Prefix),
        mk_rcm(2, "+20 to Stun Threshold", AffixSlot::Suffix),
    ];
    assert!(has_untouched_initial_hybrid_pair(
        &merged_plus_pair,
        &merged_plus_pair
    ));
    // Once mod 2 (Stun Threshold) is removed, the single 2-line hybrid mod 0 must NOT self-match!
    assert!(
        !has_untouched_initial_hybrid_pair(&merged_plus_pair[..2], &merged_plus_pair),
        "single 2-line hybrid mod must not self-match on entries[i].0 == entries[j].0"
    );

    // 3. Defect 3c: `plain_slot_ambiguous` (no classic hybrid pair in initial_item) preserves
    //    `hybrid_ambiguous` while an initial non-fractured mod remains untouched, and clears once removed.
    let mut export = crate::data::CraftPoolExport::default();
    export.bases.push(crate::data::CraftBase {
        name: "Ruby Ring".into(),
        item_type: "Ring".into(),
        tags: vec!["ring".into(), "default".into()],
        implicit: "+(20-30)% to Fire Resistance".into(),
        max_prefixes: 3,
        max_suffixes: 3,
        ..Default::default()
    });
    export.bases.push(crate::data::CraftBase {
            name: "Lament Amulet".into(),
            item_type: "Amulet".into(),
            tags: vec!["amulet".into(), "default".into()],
            implicit: "-1 Prefix Modifier allowed\n{variant:1}Grants Skill: Level (1-20) Arctic Armour\n{variant:2}Grants Skill: Level (1-20) Herald of Ash".into(),
            max_prefixes: 2,
            max_suffixes: 3,
            ..Default::default()
        });
    export.bases.push(crate::data::CraftBase {
            name: "Fists of Stone".into(),
            item_type: "Gloves".into(),
            tags: vec!["gloves".into(), "armour".into(), "default".into()],
            implicit: "{unscalable}Has +(2-4) to Evasion Rating per 2 player levels\n{unscalable}Has +1 to maximum Energy Shield per 2 player levels".into(),
            max_prefixes: 3,
            max_suffixes: 3,
            ..Default::default()
        });
    export.mods.push(CraftMod {
        id: "RingLife1".into(),
        pool: ModPoolKind::Item,
        affix: "Prefix".into(),
        name: "Vigorous".into(),
        group: "IncreasedLife".into(),
        level: 68,
        stats: vec!["+(80-90) to maximum Life".into()],
        weight_keys: vec!["ring".into(), "default".into()],
        weight_vals: vec![1, 0],
        mod_tags: vec!["life".into()],
        added_tags: vec![],
        trade_hashes: vec![],
    });
    let db = crate::data::CraftPool::from_export(export);
    let weights = WeightTable::builtin_clean_room();

    let mut plain_ambig = CraftItemState::parse(
        "Item Class: Rings\nRarity: Rare\nLucky Band\nRuby Ring\n--------\nItem Level: 82\n",
        Some(&db),
    );
    plain_ambig.explicit_mods.push(mk_rcm(
        0,
        "22% increased Rarity of Items found",
        AffixSlot::Prefix,
    ));
    plain_ambig.hybrid_ambiguous = true;
    plain_ambig.hybrid_warning = Some("plain slot ambiguous".into());
    let mut plain_bench = VirtualBenchState::from_item_with_db(plain_ambig, 41, Some(&db));
    plain_bench
        .add_what_if_mod("RingLife1", 0.5, &db)
        .expect("add resolved life mod");
    assert!(
        plain_bench.item.hybrid_ambiguous,
        "plain_slot_ambiguous must stay true while initial non-fractured mod remains untouched"
    );
    plain_bench
        .remove_what_if_mod_with_db(0, Some(&db))
        .expect("remove initial ambiguous rarity mod");
    assert!(
        !plain_bench.item.hybrid_ambiguous,
        "hybrid_ambiguous must clear once all initial non-fractured mods are removed"
    );

    // 4. Defect 4 (Cross-Boundary): SimItem::project_abstract sets desec_frac_junk(k) for
    //    fractured revealed desecrated junk (matching solver/types.rs::project_concrete_internal).
    let sp = ConcreteSimPool {
        mods: vec![],
        base_neg_mask: 0,
        target_blocker_masks: [0; MAX_TARGETS],
        slices: vec![],
        max_p: 3,
        max_s: 3,
        magic_max_p: 1,
        magic_max_s: 1,
        k: 2,
        l_min: 70,
        has_elem_lock: false,
        alchemy_splits: vec![],
    };
    for slot in [AffixSlot::Prefix, AffixSlot::Suffix] {
        let mut si = SimItem::empty(2);
        si.push(SimModInst::new(
            1,
            u16::MAX,
            slot,
            50,
            -1,
            0,
            true,
            true,
            false,
            0,
        ));
        let abs = si.project_abstract(&sp);
        assert_eq!(
            abs.desec_state,
            CraftAbstractState::desec_frac_junk(sp.k),
            "fractured revealed desecrated junk ({slot:?}) must project to desec_frac_junk(k)"
        );
        assert!(
            abs.has_desecrated(),
            "has_desecrated() must be true so MC never attempts a 2nd Abyssal Bone"
        );
        assert_eq!(
            abs.frac_slot,
            if slot == AffixSlot::Suffix {
                CraftAbstractState::frac_junk_s(sp.k)
            } else {
                CraftAbstractState::frac_junk_p(sp.k)
            }
        );
    }

    // 5. Defect 5: RestartFreshBase skips `{variant:` lines, preserves existing non-corrupted
    //    `Grants Skill:` implicit, drops `(corrupted)` Grants Skill, and strips `{unscalable}`.
    let mut lament = CraftItemState::parse(
        "Item Class: Amulets\nRarity: Rare\nVoice of Ash\nLament Amulet\n--------\nItem Level: 82\n--------\n-1 Prefix Modifier allowed (implicit)\nGrants Skill: Level 18 Herald of Ash\nGrants Skill: Level 10 Bogus (corrupted)\n",
        Some(&db),
    );
    lament.implicit_lines = vec![
        "-1 Prefix Modifier allowed".into(),
        "Grants Skill: Level 18 Herald of Ash".into(),
        "Grants Skill: Level 10 Bogus (corrupted)".into(),
    ];
    let mut l_bench = VirtualBenchState::from_item_with_db(lament, 52, Some(&db));
    l_bench
        .apply_action(&CraftPlanAction::RestartFreshBase, &db, &weights, None)
        .expect("restart fresh Lament Amulet");
    assert_eq!(
        l_bench.item.implicit_lines,
        vec![
            "-1 Prefix Modifier allowed".to_string(),
            "Grants Skill: Level 18 Herald of Ash".to_string(),
        ],
        "Lament Amulet RestartFreshBase must skip {{variant:}} lines and preserve non-corrupted Grants Skill"
    );

    let fists = CraftItemState::parse(
        "Item Class: Gloves\nRarity: Rare\nStone Grip\nFists of Stone\n--------\nItem Level: 82\n",
        Some(&db),
    );
    let mut f_bench = VirtualBenchState::from_item_with_db(fists, 53, Some(&db));
    f_bench
        .apply_action(&CraftPlanAction::RestartFreshBase, &db, &weights, None)
        .expect("restart fresh Fists of Stone");
    assert_eq!(
        f_bench.item.implicit_lines,
        vec![
            "Has +3 to Evasion Rating per 2 player levels".to_string(),
            "Has +1 to maximum Energy Shield per 2 player levels".to_string(),
        ],
        "Fists of Stone RestartFreshBase must strip leading {{unscalable}} tags before interpolation"
    );
}

#[test]
fn craft_sim_error_display_and_variant_matching() {
    let locked = CraftSimError::ItemLocked {
        reason: "Item is Corrupted.".to_string(),
    };
    assert_eq!(locked.to_string(), "Item is Corrupted.");

    let rarity = CraftSimError::InvalidRarity {
        detail: "Exalted Orb only works on Rare items.",
    };
    assert_eq!(rarity.to_string(), "Exalted Orb only works on Rare items.");

    let not_found = CraftSimError::ModNotFound {
        mod_id: "MissingMod1".to_string(),
    };
    assert_eq!(
        not_found.to_string(),
        "Modifier 'MissingMod1' not found in database."
    );

    let oob = CraftSimError::IndexOutOfBounds { index: 7 };
    assert_eq!(oob.to_string(), "Mod index 7 out of bounds.");

    let trade = CraftSimError::InvalidTradeTarget {
        detail: "No target modifiers selected for Trade2 buy check.".to_string(),
    };
    assert!(matches!(trade, CraftSimError::InvalidTradeTarget { .. }));
    assert!(trade.to_string().contains("Trade2"));
}

#[test]
fn r7_3_unveil_pick_best_avoids_wrong_elem_ahead_of_blocking_unhit_target() {
    // Construct a minimal ConcreteSimPool with 2 unveiled Prefix choices:
    //   mod 0: wrong-element blocker (`adds_neg_mask` matches `target_blocker_masks[0]`)
    //   mod 1: low-tier mod blocking unhit target 0's group (`blocks_target_mask = 1`)
    // When both appear in a 3-choice unveil batch (only 2 mods in pool), `pick_best_from_batch`
    // MUST pick mod 1 (blocking unhit target) over mod 0 (wrong_elem)!
    let mods = vec![
        SimMod {
            group_id: 10,
            slot: AffixSlot::Prefix,
            level: 75,
            weight: 1000.0,
            target_idx: -1,
            blocks_target_mask: 0,
            blocked_by_neg_mask: 0,
            adds_neg_mask: 1u32,
            homog_tag_mask: 0,
        },
        SimMod {
            group_id: 20,
            slot: AffixSlot::Prefix,
            level: 10,
            weight: 1000.0,
            target_idx: -1,
            blocks_target_mask: 1u8,
            blocked_by_neg_mask: 0,
            adds_neg_mask: 0,
            homog_tag_mask: 0,
        },
    ];
    let mut slices: Vec<Option<FloorSlice>> = vec![None; 24];
    slices[sim_slice_idx(false, true, FloorBucket::None)] = Some(FloorSlice::from_weighted(
        vec![0, 1],
        &[1000.0, 1000.0],
        2000.0,
    ));

    let sim_pool = ConcreteSimPool {
        mods,
        base_neg_mask: 0,
        target_blocker_masks: [1u32, 0, 0, 0],
        slices,
        max_p: 3,
        max_s: 3,
        magic_max_p: 1,
        magic_max_s: 1,
        k: 1,
        l_min: 1,
        has_elem_lock: true,
        alchemy_splits: Vec::new(),
    };

    let empty_rare = SimItem::empty(2);
    let mut rng = SplitMix64::new(12345);
    for _ in 0..32 {
        let picked = sim_pool
            .sample_unveil_on_side(
                &empty_rare,
                AffixSlot::Prefix,
                FloorBucket::None,
                false,
                &mut rng,
            )
            .expect("should unveil one of the 2 mods");
        assert_eq!(
            picked.sim_idx, 1,
            "R7-3: pick_best_from_batch must avoid is_wrong_elem (sim_idx 0) ahead of is_blocking_unhit_target (sim_idx 1)"
        );
    }
}

#[test]
fn r7_4_fallback_starting_mod_populates_adds_neg_mask_and_homog_tag_mask() {
    let pool = crate::solver::tests::build_m3_test_pool();
    let eco = crate::solver::tests::build_m3_test_economy();
    let weights = WeightTable::builtin_clean_room();
    let wallet = WalletState::default();

    // Parse a Rare Attuned Wand and inject an unindexed custom explicit mod carrying
    // `added_tags: ["no_fire_spell_skills"]` and `mod_tags: ["cold", "elemental"]`.
    let mut wand = CraftItemState::parse(
        "Item Class: Wands\nRarity: Rare\nFrost Branch\nAttuned Wand\n--------\nItem Level: 82\n--------\n{ Suffix Modifier \"of the Sage\" (Tier: 1) }\n+30 to Intelligence\n",
        Some(&pool),
    );
    wand.explicit_mods.push(ResolvedCraftMod {
        index: wand.explicit_mods.len(),
        line: "+3 to Level of Custom Cold Skills".into(),
        slot: AffixSlot::Prefix,
        mod_id: Some("CustomUnindexedColdMod".into()),
        group: "CustomUnindexedCold".into(),
        affix_name: Some("Custom".into()),
        tier_rank: Some(1),
        tier_ilvl: Some(75),
        mod_tags: vec!["cold".into(), "elemental".into()],
        added_tags: vec!["no_fire_spell_mods".into()],
        is_fractured: false,
        is_desecrated: false,
        is_unrevealed_desecrated: false,
        is_bloodmarked: false,
        grants_skill: false,
    });

    let targets = vec![CraftTargetSpec {
        group: "GlobalIncreaseFireSpellSkillGemLevelWeapon".into(),
        label: "+4 Fire Spell".into(),
        affix_type: AffixSlot::Prefix,
        min_tier: 1,
        min_ilvl: 75,
        essence_mod_id: None,
        trade_hashes: vec!["2442523699".into()],
        min_roll_floor: Some(4.0),
    }];
    let mut cfg = CraftSolverConfig::default();
    cfg.rules_config.allow_legacy_standard_omens = true;
    let pol =
        crate::solver::solve_min_ev(&pool, &wand, &targets, &weights, &wallet, Some(&eco), &cfg);
    let (sim_pool, initial_sim, _) = ConcreteSimPool::build(&pol, &wand, &pool, &weights);

    let fb_inst = initial_sim
        .mods
        .iter()
        .take(initial_sim.len as usize)
        .find(|m| m.slot() == AffixSlot::Prefix)
        .expect("fallback custom Prefix mod must be in initial_sim");
    assert!(
        (fb_inst.adds_neg_mask & sim_pool.target_blocker_masks[0]) != 0,
        "R7-4: fallback starting mod must populate adds_neg_mask matching Fire target blocker mask"
    );
    assert_ne!(
        fb_inst.sim_idx,
        u16::MAX,
        "R7-4: fallback starting mod with mod_tags must be registered in sim_pool.mods when legacy omens enabled"
    );
    assert_ne!(
        sim_pool.mods[fb_inst.sim_idx as usize].homog_tag_mask, 0,
        "R7-4: fallback starting mod must populate non-zero homog_tag_mask from m.mod_tags"
    );
}
