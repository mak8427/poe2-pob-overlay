use super::orchestrator::{abyssal_bone_names_for_category, resolve_mats_cost};
use super::strata::{
    MarketMod, SideStrata, compute_group_max_levels, stratum_distribution_for_roll,
};
use super::v3_mutate::{
    LocalPctKind, apply_mod_to_v3_extract, line_matches_local_pct, remove_mod_from_v3_extract,
    sum_existing_pct,
};
use super::verify::{apply_ood_and_no_arbitrage_gate, classify_profit_verdict};
use super::*;
use crate::data::{AffixSlot, CraftMod, ModPoolKind};
use crate::item_state::ResolvedCraftMod;
use crate::solver::tests::{build_m3_test_economy, build_m3_test_pool};
use crate::wallet::WalletValuationMode;
use poe2_price::model_v3::V3RawExtract;

#[test]
fn profit_advisor_flags_low_ilvl_magic_chest_honestly() {
    let pool = build_m3_test_pool();
    let eco = build_m3_test_economy();
    let wallet = WalletState::default();
    let weights = WeightTable::builtin_clean_room();
    let raw = "\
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
    let item = CraftItemState::parse(raw, Some(&pool));
    let tag_refs = item.effective_tag_refs();
    let elig = pool.eligible_mods_for_item(&tag_refs, 28, &[ModPoolKind::Item], None, true);
    let rep = recommend_profit_moves(
        raw,
        &pool,
        &item,
        &weights,
        &wallet,
        Some(&eco),
        &RulesConfig::default(),
        &elig,
    );
    assert!(rep.current_price_ex > 0.0 && rep.current_price_ex.is_finite());
    assert_ne!(rep.verdict, ProfitCraftVerdict::Unavailable);
    assert!(
        !rep.moves.is_empty(),
        "Should still show legal moves even when EV is negative so players see why"
    );
    // Sorted strictly descending by net_profit_ex
    for pair in rep.moves.windows(2) {
        assert!(pair[0].net_profit_ex >= pair[1].net_profit_ex);
    }
    // Check build worth assessment flags low-iLv downgrade clearly
    let hint = crate::evaluate_base_craft_hint(&item, Some(&pool));
    let bworth = assess_build_craft_worth(
        &item,
        &hint,
        true,
        Some("downgrade"),
        Some(0.0),
        Some(-18.6),
    );
    assert_eq!(bworth.worth, BuildCraftWorth::CautionLowBase);
    assert!(bworth.headline.contains("iLv 28"));
}

#[test]
fn profit_advisor_evaluates_rare_ring_and_respects_unpriced_uniques() {
    let pool = build_m3_test_pool();
    let eco = build_m3_test_economy();
    let wallet = WalletState::default();
    let weights = WeightTable::builtin_clean_room();
    let rare_ring = "\
Item Class: Rings
Rarity: Rare
Storm Coil
Ruby Ring
--------
Item Level: 82
--------
+28% to Fire Resistance (implicit)
--------
+95 to maximum Life
+42% to Cold Resistance
+38% to Lightning Resistance
";
    let item = CraftItemState::parse(rare_ring, Some(&pool));
    let tag_refs = item.effective_tag_refs();
    let elig = pool.eligible_mods_for_item(
        &tag_refs,
        82,
        &[ModPoolKind::Item, ModPoolKind::Veiled],
        None,
        true,
    );
    let rep = recommend_profit_moves(
        rare_ring,
        &pool,
        &item,
        &weights,
        &wallet,
        Some(&eco),
        &RulesConfig::default(),
        &elig,
    );
    assert!(rep.current_price_ex > 0.0);
    assert!(!rep.moves.is_empty());
    for mv in &rep.moves {
        assert!(mv.expected_post_price_ex.is_finite());
        assert!(mv.net_profit_ex.is_finite());
        assert!((0.0..=1.0).contains(&mv.profit_prob));
        assert!((mv.net_profit_ex - (mv.expected_value_gain_ex - mv.cost_ex)).abs() < 1e-6);
    }

    // Unique items must cleanly return Unavailable
    let uniq = "\
Item Class: Rings
Rarity: Unique
Dream Fragments
Sapphire Ring
--------
Item Level: 82
--------
20% increased maximum Mana
";
    let u_item = CraftItemState::parse(uniq, Some(&pool));
    let u_rep = recommend_profit_moves(
        uniq,
        &pool,
        &u_item,
        &weights,
        &wallet,
        Some(&eco),
        &RulesConfig::default(),
        &[],
    );
    assert_eq!(u_rep.verdict, ProfitCraftVerdict::Unavailable);
}

#[test]
fn classify_profit_verdict_enforces_noise_margin() {
    // +0.10 Ex on a 2.0 Ex item is inside the noise margin (max(0.30, 0.40, 0.10) = 0.40 Ex)
    assert_eq!(
        classify_profit_verdict(0.10, 0.80, 2.0, 0.40),
        ProfitCraftVerdict::Marginal
    );
    // -0.05 Ex is always NegativeEv
    assert_eq!(
        classify_profit_verdict(-0.05, 0.25, 2.0, 0.40),
        ProfitCraftVerdict::NegativeEv
    );
    // +5.0 Ex on a 10.0 Ex item with 40% win prob is genuinely Profitable
    assert_eq!(
        classify_profit_verdict(5.0, 0.40, 10.0, 2.0),
        ProfitCraftVerdict::Profitable
    );
}

#[test]
fn r03_02_r03_04_r03_14_r03_15_r03_24_profit_p1_regressions() {
    // 1. R03-02: Quiver maps to Jawbone (NOT Rib!)
    assert_eq!(
        abyssal_bone_names_for_category("armour.quiver", "Quiver"),
        ("Preserved Jawbone", "Ancient Jawbone")
    );
    assert_eq!(
        abyssal_bone_names_for_category("armour.chest", "Body Armour"),
        ("Preserved Rib", "Ancient Rib")
    );

    // 2. R03-14 + R03-04: Hybrid armour defence, Sceptre Spirit, Shield Block,
    //    non-local weapon exclusion, Desecrated removal, and Alt+Ctrl+C range-stripped inversion!
    let mut ar_ext = V3RawExtract {
        category: "armour.chest".into(),
        armour: 200.0,  // base 100 * (1 + 100%)
        evasion: 200.0, // base 100 * (1 + 100%)
        frac_mods: vec!["100% increased Armour and Evasion".into()],
        ..Default::default()
    };
    assert!((sum_existing_pct(&ar_ext, LocalPctKind::Armour) - 100.0).abs() < 1e-6);
    assert!((sum_existing_pct(&ar_ext, LocalPctKind::Evasion) - 100.0).abs() < 1e-6);
    let hybrid_cm = CraftMod {
        id: "Hyb50".into(),
        pool: ModPoolKind::Item,
        affix: "Prefix".into(),
        name: "Hyb".into(),
        group: "LocalArmourAndEvasion".into(),
        level: 50,
        stats: vec!["50% increased Armour and Evasion".into()],
        weight_keys: vec![],
        weight_vals: vec![],
        mod_tags: vec![],
        added_tags: vec![],
        trade_hashes: vec![],
    };
    let after_add = apply_mod_to_v3_extract(&ar_ext, None, &hybrid_cm, true);
    assert!(after_add.desecrated);
    assert_eq!(after_add.desec_mods.len(), 1);
    assert!((after_add.armour - 250.0).abs() < 1e-6);
    assert!((after_add.evasion - 250.0).abs() < 1e-6);
    // Simulate Alt+Ctrl+C range-annotated removal of the Desecrated mod!
    let rem_rcm = ResolvedCraftMod {
        index: 0,
        mod_id: Some("Hyb50".into()),
        group: "LocalArmourAndEvasion".into(),
        slot: AffixSlot::Prefix,
        affix_name: None,
        tier_rank: Some(1),
        tier_ilvl: Some(50),
        is_fractured: false,
        is_desecrated: true,
        is_unrevealed_desecrated: false,
        is_bloodmarked: false,
        grants_skill: false,
        mod_tags: vec![],
        added_tags: vec![],
        line: "50(45-55)% increased Armour and Evasion (desecrated)".into(),
    };
    let after_rem = remove_mod_from_v3_extract(&after_add, &rem_rcm);
    assert!(
        !after_rem.desecrated,
        "desecrated flag must clear when desec_mods empties"
    );
    assert!(after_rem.desec_mods.is_empty());
    assert!((after_rem.armour - 200.0).abs() < 1e-6);
    assert!((after_rem.evasion - 200.0).abs() < 1e-6);

    // Sceptre Spirit & non-local Allies/Minion guard + Shield Block + Weapon Crit
    let scep_ext = V3RawExtract {
        category: "weapon.sceptre".into(),
        prop_spirit: 100.0,
        aps: 1.2,
        ..Default::default()
    };
    let scep_cm = CraftMod {
        id: "ScepMod".into(),
        pool: ModPoolKind::Item,
        affix: "Prefix".into(),
        name: "Spirit".into(),
        group: "LocalIncreasedSpiritPercent".into(),
        level: 60,
        stats: vec![
            "50% increased Spirit".into(),
            "Allies in your Presence have 20% increased Attack Speed".into(),
        ],
        weight_keys: vec![],
        weight_vals: vec![],
        mod_tags: vec![],
        added_tags: vec![],
        trade_hashes: vec![],
    };
    let scep_after = apply_mod_to_v3_extract(&scep_ext, None, &scep_cm, false);
    assert!((scep_after.prop_spirit - 150.0).abs() < 1e-6);
    assert!(
        (scep_after.aps - 1.2).abs() < 1e-6,
        "Allies in your Presence attack speed must NOT scale local weapon APS"
    );

    let sh_ext = V3RawExtract {
        category: "armour.shield".into(),
        block: 25.0,
        ..Default::default()
    };
    let blk_cm = CraftMod {
        id: "Blk".into(),
        pool: ModPoolKind::Item,
        affix: "Prefix".into(),
        name: "Blk".into(),
        group: "LocalIncreasedBlockPercentage".into(),
        level: 60,
        stats: vec!["40% increased Block chance".into()],
        weight_keys: vec![],
        weight_vals: vec![],
        mod_tags: vec![],
        added_tags: vec![],
        trade_hashes: vec![],
    };
    let sh_after = apply_mod_to_v3_extract(&sh_ext, None, &blk_cm, false);
    assert!((sh_after.block - 35.0).abs() < 1e-6);

    // Suppress unused warning on ar_ext
    let _ = &mut ar_ext;

    // 3. R03-15: resolve_mats_cost under OwnedFree STILL charges market opportunity cost!
    let eco = build_m3_test_economy();
    let mut owned_free = WalletState::new("Conquerors of Wraeclast");
    owned_free.valuation = WalletValuationMode::OwnedFree;
    owned_free.add_to_stack("Chaos Orb", 10);
    let (cost_ex, _, owned_all, _) =
        resolve_mats_cost(&[("Chaos Orb", 1)], &owned_free, Some(&eco), 100.0)
            .expect("owned Chaos Orb permitted");
    assert!(owned_all);
    assert!(
        cost_ex > 1.0,
        "For Profit mode MUST price owned currency at full market opportunity cost, got {cost_ex}"
    );

    // 4. R03-24: iLv 77 large downgrade without keepers & !worth_crafting -> CautionLowBase!
    let item77 = CraftItemState::parse(
        "Item Class: Rings\nRarity: Rare\nBad Ring\nRuby Ring\n--------\nItem Level: 77\n--------\n+10 to maximum Life\n",
        None,
    );
    let hint77 = poe2_core::types::BaseCraftHint {
        worth_crafting: false,
        ..Default::default()
    };
    let bw = assess_build_craft_worth(
        &item77,
        &hint77,
        true,
        Some("downgrade"),
        Some(-15.0),
        Some(-10.0),
    );
    assert_eq!(bw.worth, BuildCraftWorth::CautionLowBase);
}

#[test]
fn re_eval_03_local_pct_guards_pool_keyed_group_max_and_point_only_v3() {
    // 1. Defect 2: line_matches_local_pct rejects ES recharge, Spirit reservation, and
    //    conditional Crit Chance (`against ` / `with `) while keeping genuine local % lines.
    assert!(!line_matches_local_pct(
        "45% increased energy shield recharge rate",
        LocalPctKind::EnergyShield
    ));
    assert!(line_matches_local_pct(
        "80% increased energy shield",
        LocalPctKind::EnergyShield
    ));
    assert!(line_matches_local_pct(
        "60% increased evasion and energy shield",
        LocalPctKind::EnergyShield
    ));

    assert!(!line_matches_local_pct(
        "15% increased spirit reservation efficiency",
        LocalPctKind::Spirit
    ));
    assert!(line_matches_local_pct(
        "40% increased spirit",
        LocalPctKind::Spirit
    ));

    assert!(!line_matches_local_pct(
        "30% increased critical hit chance against blinded enemies",
        LocalPctKind::CritChance
    ));
    assert!(!line_matches_local_pct(
        "25% increased critical hit chance with attacks",
        LocalPctKind::CritChance
    ));
    assert!(line_matches_local_pct(
        "25% increased critical hit chance",
        LocalPctKind::CritChance
    ));

    // Verify apply_mod_to_v3_extract does not inflate local headers for guarded lines.
    let es_ext = V3RawExtract {
        category: "armour.chest".into(),
        prop_es: 200.0,
        ..Default::default()
    };
    let recharge_cm = CraftMod {
        id: "ESRecharge".into(),
        pool: ModPoolKind::Item,
        affix: "Suffix".into(),
        name: "of Recharging".into(),
        group: "EnergyShieldRecharge".into(),
        level: 60,
        stats: vec!["50% increased Energy Shield Recharge Rate".into()],
        weight_keys: vec![],
        weight_vals: vec![],
        mod_tags: vec![],
        added_tags: vec![],
        trade_hashes: vec![],
    };
    let es_after = apply_mod_to_v3_extract(&es_ext, None, &recharge_cm, false);
    assert!((es_after.prop_es - 200.0).abs() < 1e-6);

    let scep_ext = V3RawExtract {
        category: "weapon.sceptre".into(),
        prop_spirit: 100.0,
        crit_base: 5.0,
        ..Default::default()
    };
    let non_local_cm = CraftMod {
        id: "SpiritResvCrit".into(),
        pool: ModPoolKind::Item,
        affix: "Suffix".into(),
        name: "of Efficiency".into(),
        group: "SpiritReservation".into(),
        level: 60,
        stats: vec![
            "20% increased Spirit Reservation Efficiency".into(),
            "30% increased Critical Hit Chance against Chilled Enemies".into(),
            "25% increased Critical Hit Chance with Attacks".into(),
        ],
        weight_keys: vec![],
        weight_vals: vec![],
        mod_tags: vec![],
        added_tags: vec![],
        trade_hashes: vec![],
    };
    let scep_after = apply_mod_to_v3_extract(&scep_ext, None, &non_local_cm, false);
    assert!((scep_after.prop_spirit - 100.0).abs() < 1e-6);
    assert!((scep_after.crit_base - 5.0).abs() < 1e-6);

    // 2. Defect 6: compute_group_max_levels keys by (pool, group, slot) so a high-level Item
    //    mod does NOT shadow a lower-level Veiled mod's max tier under Ancient Bone floor 40.
    let item_mod = CraftMod {
        id: "ItemLife80".into(),
        pool: ModPoolKind::Item,
        affix: "Prefix".into(),
        name: "Prime".into(),
        group: "SharedLifeGroup".into(),
        level: 80,
        stats: vec!["+(200-220) to maximum Life".into()],
        weight_keys: vec![],
        weight_vals: vec![],
        mod_tags: vec![],
        added_tags: vec![],
        trade_hashes: vec![],
    };
    let veiled_mod = CraftMod {
        id: "VeiledLife35".into(),
        pool: ModPoolKind::Veiled,
        affix: "Prefix".into(),
        name: "Kurgal's".into(),
        group: "SharedLifeGroup".into(),
        level: 35,
        stats: vec!["+(80-100) to maximum Life".into()],
        weight_keys: vec![],
        weight_vals: vec![],
        mod_tags: vec![],
        added_tags: vec![],
        trade_hashes: vec![],
    };
    let item_em = EligibleMod {
        mod_entry: &item_mod,
        tier_rank: 1,
        total_tiers_for_base: 1,
    };
    let veiled_em = EligibleMod {
        mod_entry: &veiled_mod,
        tier_rank: 1,
        total_tiers_for_base: 1,
    };
    let market_mods = vec![
        MarketMod {
            em: &item_em,
            slot: AffixSlot::Prefix,
            mkt_score: 0.9,
            stratum: 3,
            w_mid: 100.0,
            prov: WeightProvenance::CalibratedEst,
        },
        MarketMod {
            em: &veiled_em,
            slot: AffixSlot::Prefix,
            mkt_score: 0.5,
            stratum: 1,
            w_mid: 100.0,
            prov: WeightProvenance::CalibratedEst,
        },
    ];
    let gmax = compute_group_max_levels(&market_mods);
    assert_eq!(
        gmax.get(&(ModPoolKind::Item, "SharedLifeGroup", AffixSlot::Prefix)),
        Some(&80)
    );
    assert_eq!(
        gmax.get(&(ModPoolKind::Veiled, "SharedLifeGroup", AffixSlot::Prefix)),
        Some(&35)
    );
    let strata = SideStrata {
        prices: [None, Some(50.0), None, Some(200.0), None, None, None, None],
        samples: std::array::from_fn(|_| None),
        sigmas: [0.0; 8],
        iqrs: [0.0; 8],
        probes: std::array::from_fn(|_| None),
    };
    let roll =
        stratum_distribution_for_roll(&market_mods, &gmax, &strata, &[AffixSlot::Prefix], Some(40));
    let dist = roll.dist;
    assert_eq!(
        dist.len(),
        2,
        "Veiled level-35 max-tier mod must survive Ancient Bone floor=40 despite Item level-80 mod in same group: {dist:?}"
    );
    assert!((dist[0].0 - 0.5).abs() < 1e-9 && (dist[1].0 - 0.5).abs() < 1e-9);
}

#[test]
fn ood_no_arbitrage_gate_and_iterative_trade2_disproof_pipeline() {
    // 1. Layer 2 No-Arbitrage + OOD gate catches an "infinite money glitch" Perfect Essence
    //    on a cheap iLv 32 chest (1 Ex -> 47 Ex from a 0.62 Ex click) and NEVER shows green +EV.
    let mut fake_ess = ProfitMoveRecommendation {
        action_label: "Perfect Essence of the Body".to_string(),
        expected_post_price_ex: 46.7,
        expected_value_gain_ex: 45.7,
        cost_ex: 0.62,
        cost_label: "0.62 Ex".to_string(),
        net_profit_ex: 45.08,
        profit_prob: 1.0,
        upside_price_ex: 107.0,
        verdict: ProfitCraftVerdict::Profitable,
        owned_all: false,
        missing_mats: vec!["Perfect Essence of the Body".to_string()],
        summary: String::new(),
        risk_note: "Risky — removes 1 random non-fractured mod (1-in-3)".to_string(),
        provenance: WeightProvenance::Deterministic,
        verification: ProfitVerificationState::MlEstimate,
        ood_reason: None,
        ml_post_price_ex: 46.7,
        post_family_sigma: 0.85,
        post_iqr_ln: 2.3,
        verified_comp_count: None,
        verified_total_matches: None,
        verified_trade_url: None,
        verify_probe: Some(ProfitVerifyProbe {
            post_clipboard: "Item Class: Body Armours\nRarity: Rare\nTest\nVagabond Armour\n--------\nItem Level: 32\n--------\n9% increased maximum Life\n".to_string(),
            forced_mod_lines: vec!["9% increased maximum Life".to_string()],
            is_anchor_ratio: true,
            is_deterministic_mod: true,
            ml_probe_price_ex: 46.7,
            probe_stratum_prob: 1.0,
            probe_label: "9% increased maximum Life".to_string(),
            category: "armour.chest".to_string(),
            base_name: "Vagabond Armour".to_string(),
            ilvl: 32,
        }),
    };
    apply_ood_and_no_arbitrage_gate(&mut fake_ess, 1.0, 32);
    assert_eq!(fake_ess.verdict, ProfitCraftVerdict::NeedsVerify);
    assert_eq!(
        fake_ess.verification,
        ProfitVerificationState::SuspiciousOod
    );
    assert!(fake_ess.ood_reason.is_some());

    // 2. Layer 3 Iterative Trade2 Grounding: probe #1 disproves Perfect Essence of the Body
    //    at a 1.5 Ex flat commodity floor (850 listings), propagates damping to #2, and flips
    //    the overall verdict to NegativeEv once #2 is also disproved!
    let mut fake_exalt = ProfitMoveRecommendation {
        action_label: "Exalted Orb".to_string(),
        expected_post_price_ex: 4.5,
        expected_value_gain_ex: 3.5,
        cost_ex: 1.0,
        cost_label: "1 Ex".to_string(),
        net_profit_ex: 2.5,
        profit_prob: 0.65,
        upside_price_ex: 8.0,
        verdict: ProfitCraftVerdict::Profitable,
        owned_all: true,
        missing_mats: vec![],
        summary: String::new(),
        risk_note: "Safe".to_string(),
        provenance: WeightProvenance::CalibratedEst,
        verification: ProfitVerificationState::MlEstimate,
        ood_reason: None,
        ml_post_price_ex: 4.5,
        post_family_sigma: 0.45,
        post_iqr_ln: 1.5,
        verified_comp_count: None,
        verified_total_matches: None,
        verified_trade_url: None,
        verify_probe: Some(ProfitVerifyProbe {
            post_clipboard: "Item Class: Body Armours\nRarity: Rare\nTest\nVagabond Armour\n--------\nItem Level: 32\n--------\n+25% to Fire Resistance\n".to_string(),
            forced_mod_lines: vec!["+25% to Fire Resistance".to_string()],
            is_anchor_ratio: true,
            is_deterministic_mod: false,
            ml_probe_price_ex: 8.0,
            probe_stratum_prob: 0.12,
            probe_label: "+25% to Fire Resistance".to_string(),
            category: "armour.chest".to_string(),
            base_name: "Vagabond Armour".to_string(),
            ilvl: 32,
        }),
    };
    apply_ood_and_no_arbitrage_gate(&mut fake_exalt, 1.0, 32);

    let mut report = ProfitCraftReport {
        current_price_ex: 1.0,
        current_q25_ex: 0.9,
        current_q75_ex: 1.2,
        verdict: ProfitCraftVerdict::NeedsVerify,
        verdict_summary: String::new(),
        moves: vec![fake_ess, fake_exalt],
        current_price_live: true,
        ml_current_price_ex: 3.25,
        live_divine_ex: 342.0,
        item_ilvl: 32,
        ..Default::default()
    };
    sort_and_summarize_profit_report(&mut report, false);

    // Probe #1 (top ranked)
    let idx1 = select_next_verify_probe_index(&report).expect("probe 1");
    let disproof = apply_trade_probe_result(
        &mut report,
        idx1,
        TradeProbeOutcome::Verified {
            fair_ex: 1.5,
            q25_ex: 1.0,
            q75_ex: 2.0,
            comp_count: 15,
            total_matches: 850,
            trade_url: Some("https://www.pathofexile.com/trade2/search/poe2/test".to_string()),
            live_weight: 0.92,
        },
    );
    assert!(
        disproof.is_some(),
        "30x Trade2 vs ML gap must trigger Layer 4 hard-negative logging"
    );
    // Probe #2 if anything still positive
    if let Some(idx2) = select_next_verify_probe_index(&report) {
        let _ = apply_trade_probe_result(
            &mut report,
            idx2,
            TradeProbeOutcome::Verified {
                fair_ex: 1.2,
                q25_ex: 1.0,
                q75_ex: 1.5,
                comp_count: 18,
                total_matches: 4200,
                trade_url: None,
                live_weight: 0.95,
            },
        );
    }
    assert_eq!(report.verdict, ProfitCraftVerdict::NegativeEv);
    assert!(report.probes_disproved >= 1);
    assert!(report.verdict_summary.contains("Trade2-verified"));
    assert!(select_next_verify_probe_index(&report).is_none());

    // 3. Re-anchoring an unanchored offline report to live Trade2 baseline rescales cleanly.
    let mut unanchored = ProfitCraftReport {
        current_price_ex: 3.25,
        current_q25_ex: 1.3,
        current_q75_ex: 15.0,
        verdict: ProfitCraftVerdict::Profitable,
        verdict_summary: String::new(),
        moves: vec![ProfitMoveRecommendation {
            action_label: "Exalted Orb".to_string(),
            expected_post_price_ex: 5.5,
            expected_value_gain_ex: 2.25,
            cost_ex: 1.0,
            cost_label: "1 Ex".to_string(),
            net_profit_ex: 1.25,
            profit_prob: 0.60,
            upside_price_ex: 9.0,
            verdict: ProfitCraftVerdict::Profitable,
            owned_all: true,
            missing_mats: vec![],
            summary: String::new(),
            risk_note: "Safe".to_string(),
            provenance: WeightProvenance::CalibratedEst,
            verification: ProfitVerificationState::MlEstimate,
            ood_reason: None,
            ml_post_price_ex: 5.5,
            post_family_sigma: 0.4,
            post_iqr_ln: 1.4,
            verified_comp_count: None,
            verified_total_matches: None,
            verified_trade_url: None,
            verify_probe: None,
        }],
        current_price_live: false,
        ml_current_price_ex: 3.25,
        live_divine_ex: 342.0,
        item_ilvl: 32,
        ..Default::default()
    };
    assert!(reanchor_profit_report_to_live_price(
        &mut unanchored,
        1.0,
        0.9,
        1.1,
        342.0
    ));
    assert!(unanchored.current_price_live);
    assert!((unanchored.current_price_ex - 1.0).abs() < 1e-6);
    assert_eq!(
        unanchored.verdict,
        ProfitCraftVerdict::NegativeEv,
        "Re-anchoring from 3.25 Ex offline to 1.0 Ex live should turn 5.5/3.25*1.0 - 1.0 - 1.0 = -0.31 Ex into NegativeEv"
    );

    // 4. Stochastic probe upside MUST scale only by `probe_stratum_prob`, never multiplying
    //    95% filler strata by the jackpot Trade2/ML ratio!
    let mut stoch_rep = ProfitCraftReport {
        current_price_ex: 10.0,
        current_q25_ex: 8.0,
        current_q75_ex: 14.0,
        verdict: ProfitCraftVerdict::NeedsVerify,
        verdict_summary: String::new(),
        moves: vec![ProfitMoveRecommendation {
            action_label: "Exalted Orb".to_string(),
            expected_post_price_ex: 12.0,
            expected_value_gain_ex: 2.0,
            cost_ex: 1.0,
            cost_label: "1 Ex".to_string(),
            net_profit_ex: 1.0,
            profit_prob: 0.20,
            upside_price_ex: 50.0,
            verdict: ProfitCraftVerdict::NeedsVerify,
            owned_all: true,
            missing_mats: vec![],
            summary: String::new(),
            risk_note: "Safe".to_string(),
            provenance: WeightProvenance::CalibratedEst,
            verification: ProfitVerificationState::SuspiciousOod,
            ood_reason: Some("test".to_string()),
            ml_post_price_ex: 12.0,
            post_family_sigma: 0.4,
            post_iqr_ln: 1.5,
            verified_comp_count: None,
            verified_total_matches: None,
            verified_trade_url: None,
            verify_probe: Some(ProfitVerifyProbe {
                post_clipboard: "Item Class: Body Armours\nRarity: Rare\nTest\nVile Robe\n--------\nItem Level: 82\n--------\n+60 to Spirit\n".to_string(),
                forced_mod_lines: vec!["+60 to Spirit".to_string()],
                is_anchor_ratio: true,
                is_deterministic_mod: false,
                ml_probe_price_ex: 50.0,
                probe_stratum_prob: 0.04,
                probe_label: "+60 to Spirit".to_string(),
                category: "armour.chest".to_string(),
                base_name: "Vile Robe".to_string(),
                ilvl: 82,
            }),
        }],
        current_price_live: true,
        ml_current_price_ex: 10.0,
        live_divine_ex: 352.4,
        item_ilvl: 82,
        ..Default::default()
    };
    let _ = apply_trade_probe_result(
        &mut stoch_rep,
        0,
        TradeProbeOutcome::Verified {
            fair_ex: 300.0,
            q25_ex: 220.0,
            q75_ex: 380.0,
            comp_count: 10,
            total_matches: 40,
            trade_url: None,
            live_weight: 0.85,
        },
    );
    // Capped extra_ev = 0.04 * min(250, 125) = +5.0 Ex -> post = 17.0 Ex (NOT 12 * 4 = 48 Ex!)
    assert!(
        stoch_rep.moves[0].expected_post_price_ex <= 18.0,
        "Stochastic jackpot upside must only scale by probe_stratum_prob, got {:.2}",
        stoch_rep.moves[0].expected_post_price_ex
    );

    // 5. `PriceEstimate::is_live_market_price` rejects `"offline-model"` & `"v3-offline"`.
    let mut est = poe2_core::types::PriceEstimate {
        ok: true,
        loading: false,
        source: poe2_core::types::PriceSource::OfflineModel,
        fair_ex: 10.0,
        ..Default::default()
    };
    assert!(!est.is_live_market_price());
    est.source = poe2_core::types::PriceSource::Trade2Comps;
    assert!(est.is_live_market_price());
}

#[test]
#[ignore = "live Trade2 network diagnostic for Layers 1-3 OOD & Profit grounding"]
fn live_trade2_profit_grounding_benchmark() {
    let cache = poe2_core::config::cache_dir();
    let mut pool_files: Vec<_> = std::fs::read_dir(&cache)
        .expect("cache dir")
        .flatten()
        .filter(|e| {
            let n = e.file_name();
            let s = n.to_string_lossy();
            s.starts_with("craft_pool_") && s.ends_with(".json")
        })
        .collect();
    pool_files.sort_by_key(|e| e.metadata().and_then(|m| m.modified()).ok());
    let pool_path = pool_files.pop().expect("cached craft_pool json").path();
    let bytes = std::fs::read(&pool_path).expect("read craft_pool");
    let export: crate::CraftPoolExport = serde_json::from_slice(&bytes).expect("parse craft_pool");
    let pool = CraftPool::from_export(export);
    let weights = WeightTable::load_default();
    let wallet = WalletState::default();
    let cfg = poe2_core::config::PriceConfig::default();
    let price_svc = poe2_price::PriceService::new(&cfg);
    let league = price_svc.effective_league("Conquerors of Wraeclast");
    let eco = price_svc.cached_snapshot(&league);

    let items = [
        (
            "Armageddon Salvation (iLv 32, exact screenshot item)",
            "\
Item Class: Body Armours
Rarity: Rare
Armageddon Salvation
Vagabond Armour
--------
Quality: +9% (augmented)
Armour: 111 (augmented)
Evasion Rating: 95 (augmented)
--------
Requirements:
Level: 17
--------
Item Level: 32
--------
23% increased Armour and Evasion (fractured)
+85 to maximum Life (fractured)
+16 to Strength
+11% to Fire Resistance
1.1 Life Regeneration per second",
        ),
        (
            "Endgame iLv 82 Vile Robe (2P/2S, strong T1 ES + Res, open P & S)",
            "\
Item Class: Body Armours
Rarity: Rare
Dusk Shroud
Vile Robe
--------
Quality: +20% (augmented)
Energy Shield: 620 (augmented)
--------
Sockets: S S
--------
Item Level: 82
--------
+135 to maximum Energy Shield
95% increased Energy Shield
+42% to Fire Resistance
+39% to Cold Resistance",
        ),
        (
            "Endgame iLv 82 Magic Boots (35% Movement Speed — Regal / Greater Essence candidate)",
            "\
Item Class: Boots
Rarity: Magic
Sprinter's Sekhema Sandals
--------
Energy Shield: 112
--------
Item Level: 82
--------
35% increased Movement Speed",
        ),
    ];

    for (label, raw) in items {
        println!("\n==========================================================");
        println!("ITEM: {label}");
        let item = CraftItemState::parse(raw, Some(&pool));
        let tag_refs = item.effective_tag_refs();
        let ilvl = if item.ilvl > 0 { item.ilvl } else { 82 };
        let elig = pool.eligible_mods_for_item(
            &tag_refs,
            ilvl,
            &[ModPoolKind::Item, ModPoolKind::Veiled],
            None,
            true,
        );
        // Also show pure cold/offline Phase 1 (before live Price tab arrives)
        let cold_rep = recommend_profit_moves_with_live_price(
            raw,
            &pool,
            &item,
            &weights,
            &wallet,
            eco.as_deref(),
            &RulesConfig::default(),
            &elig,
            None,
        );
        println!(
            "  [Cold Offline — No Live Price Yet] verdict={:?} | {}",
            cold_rep.verdict, cold_rep.verdict_summary
        );
        let live_now =
            price_svc.price_item_live(raw, &league, poe2_core::types::PriceQueryOptions::default());
        println!(
            "  Live Price tab: fair={:.2} Ex (band {:.2}-{:.2}, src={}, comps={}, total={})",
            live_now.fair_ex,
            live_now.quick_sell_ex,
            live_now.patient_ex,
            live_now.source,
            live_now.comp_count,
            live_now.total_matches
        );
        let live_tuple = live_now.is_live_market_price().then_some((
            live_now.fair_ex,
            live_now.quick_sell_ex,
            live_now.patient_ex,
        ));

        let mut rep = recommend_profit_moves_with_live_price(
            raw,
            &pool,
            &item,
            &weights,
            &wallet,
            eco.as_deref(),
            &RulesConfig::default(),
            &elig,
            live_tuple,
        );
        println!(
            "  [Phase 1 — Layers 1+2 Offline] verdict={:?} | {} (ml_now={:.2} Ex, cur={:.2} Ex, live={})",
            rep.verdict,
            rep.verdict_summary,
            rep.ml_current_price_ex,
            rep.current_price_ex,
            rep.current_price_live
        );
        for (i, mv) in rep.moves.iter().enumerate() {
            println!(
                "    #{}: {:32} | net={:+7.2} Ex | post={:6.2} (ml={:6.2}) | cost={:5.2} | sig={:.2} iqr={:.2} | {:?} / {:?}",
                i + 1,
                mv.action_label,
                mv.net_profit_ex,
                mv.expected_post_price_ex,
                mv.ml_post_price_ex,
                mv.cost_ex,
                mv.post_family_sigma,
                mv.post_iqr_ln,
                mv.verdict,
                mv.verification
            );
            if let Some(ref r) = mv.ood_reason {
                println!("        OOD: {r}");
            }
        }

        let mut step = 0usize;
        verify_profit_report_iterative(
            &price_svc,
            &mut rep,
            &league,
            3,
            || false,
            |snap| {
                step += 1;
                if !snap.verification_in_progress {
                    println!(
                        "  [Phase 2 — Layer 3 Trade2 Final (step {step})] verdict={:?} | {} (probes={}, disproved={})",
                        snap.verdict,
                        snap.verdict_summary,
                        snap.probes_completed,
                        snap.probes_disproved
                    );
                }
            },
        );
        for (i, mv) in rep.moves.iter().enumerate() {
            println!(
                "    #{}: {:32} | net={:+7.2} Ex | post={:6.2} (ml={:6.2}) | cost={:5.2} | comps={:?}/{:?} | {:?} / {:?}",
                i + 1,
                mv.action_label,
                mv.net_profit_ex,
                mv.expected_post_price_ex,
                mv.ml_post_price_ex,
                mv.cost_ex,
                mv.verified_comp_count,
                mv.verified_total_matches,
                mv.verdict,
                mv.verification
            );
            println!("        {}", mv.summary);
            if let Some(ref ood) = mv.ood_reason {
                println!("        NOTE: {ood}");
            }
        }
    }
}

#[test]
fn phoenix_grasp_ilvl11_ood_gate_and_trade2_floor_disproof() {
    // Exact scenario from live playtest: iLv 11 Rope Cuffs (1 Ex live) with 0P/1S open.
    // 1. Low-iLv < 60 positive ML claim MUST be flagged SuspiciousOod (NeedsVerify), never
    //    silently stamped green +EV.
    let mut mv = ProfitMoveRecommendation {
        action_label: "Exalted Orb".to_string(),
        expected_post_price_ex: 4.5,
        expected_value_gain_ex: 3.5,
        cost_ex: 1.0,
        cost_label: "1 Ex".to_string(),
        net_profit_ex: 2.5,
        profit_prob: 1.0,
        upside_price_ex: 12.0,
        verdict: ProfitCraftVerdict::Profitable,
        owned_all: true,
        missing_mats: Vec::new(),
        summary: String::new(),
        risk_note: "Safe".to_string(),
        provenance: WeightProvenance::Deterministic,
        verification: ProfitVerificationState::MlEstimate,
        ood_reason: None,
        ml_post_price_ex: 4.5,
        post_family_sigma: 0.4,
        post_iqr_ln: 1.2,
        verified_comp_count: None,
        verified_total_matches: None,
        verified_trade_url: None,
        verify_probe: Some(ProfitVerifyProbe {
            post_clipboard: "Item Class: Gloves\nRarity: Rare\nPhoenix Grasp\nRope Cuffs\n--------\nItem Level: 11\n--------\n+1 to Level of all Melee Skills\n".to_string(),
            forced_mod_lines: vec!["+16% of Armour also applies to Elemental Damage".to_string()],
            is_anchor_ratio: true,
            is_deterministic_mod: false,
            ml_probe_price_ex: 10.0,
            probe_stratum_prob: 0.08,
            probe_label: "Armour applies to Elemental".to_string(),
            category: "armour.gloves".to_string(),
            base_name: "Rope Cuffs".to_string(),
            ilvl: 11,
        }),
    };
    apply_ood_and_no_arbitrage_gate(&mut mv, 1.0, 11);
    assert_eq!(mv.verification, ProfitVerificationState::SuspiciousOod);
    assert_eq!(mv.verdict, ProfitCraftVerdict::NeedsVerify);

    // 2. When Trade2 returns raw 1 Ex comps (3082 listings at the 1 Ex commodity floor),
    //    apply_trade_probe_result MUST disprove it (net <= 0, profit_prob == 0.0) and damp
    //    remaining unverified moves (like Preserved Rib) too!
    let mut rep = ProfitCraftReport {
        current_price_ex: 1.0,
        current_q25_ex: 0.9,
        current_q75_ex: 1.1,
        verdict: ProfitCraftVerdict::NeedsVerify,
        verdict_summary: String::new(),
        moves: vec![
            mv.clone(),
            ProfitMoveRecommendation {
                action_label: "Preserved Rib".to_string(),
                expected_post_price_ex: 11.9,
                expected_value_gain_ex: 10.9,
                cost_ex: 5.0,
                net_profit_ex: 5.9,
                profit_prob: 0.9,
                verdict: ProfitCraftVerdict::NeedsVerify,
                verification: ProfitVerificationState::SuspiciousOod,
                ..mv
            },
        ],
        current_price_live: true,
        ml_current_price_ex: 1.0,
        live_divine_ex: 342.0,
        item_ilvl: 11,
        ..Default::default()
    };
    apply_trade_probe_result(
        &mut rep,
        0,
        TradeProbeOutcome::Verified {
            fair_ex: 1.0,
            q25_ex: 1.0,
            q75_ex: 1.0,
            comp_count: 18,
            total_matches: 3082,
            trade_url: None,
            live_weight: 0.85,
        },
    );
    let ex_mv = rep
        .moves
        .iter()
        .find(|m| m.action_label == "Exalted Orb")
        .unwrap();
    assert_eq!(ex_mv.verification, ProfitVerificationState::TradeDisproved);
    assert_eq!(ex_mv.verdict, ProfitCraftVerdict::NegativeEv);
    assert_eq!(ex_mv.profit_prob, 0.0);
    assert!(ex_mv.net_profit_ex < 0.0);
    let rib_mv = rep
        .moves
        .iter()
        .find(|m| m.action_label == "Preserved Rib")
        .unwrap();
    assert!(
        rib_mv.summary.contains("Dampened"),
        "damped move must refresh summary: {}",
        rib_mv.summary
    );
    assert!(summary_profit_signal_from_report(&rep, 3.0, 342.0, true).is_none());
}
