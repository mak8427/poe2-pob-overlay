use super::moves_bones::{evaluate_full_rare_bones_profit, evaluate_unveil_echoes_profit};
use super::moves_chaos_ops::{evaluate_whittling_and_erasure_profit, fracture_mod_in_v3_extract};
use super::orchestrator::{abyssal_bone_names_for_category, resolve_mats_cost};
use super::strata::{
    DeferredStratumProbe, MarketMod, SideStrata, build_market_mods, compute_group_max_levels,
    eval_v3_raw_point_batch, stratum_distribution_for_roll,
};
use super::v3_mutate::{
    BaseMutateContext, LocalPctKind, StrippedExtsCache, apply_mod_to_v3_extract,
    line_matches_local_pct, remove_mod_from_v3_extract, sum_existing_pct,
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

#[test]
fn r8_1_unveil_echoes_exact_bellman_and_dual_side_probe_prob() {
    let item = CraftItemState::parse(
        "Item Class: Rings\nRarity: Rare\nTest Ring\nRuby Ring\n--------\nItem Level: 82\n--------\n+50 to maximum Life\n",
        None,
    );
    let make_mod = |id: &str, affix: &str| CraftMod {
        id: id.into(),
        pool: ModPoolKind::Item,
        affix: affix.into(),
        name: id.into(),
        group: id.into(),
        level: 60,
        stats: vec![format!("+10 to {id}")],
        weight_keys: vec![],
        weight_vals: vec![],
        mod_tags: vec![],
        added_tags: vec![],
        trade_hashes: vec![],
    };
    let p0 = make_mod("PJackpot", "Prefix");
    let p1 = make_mod("PMid", "Prefix");
    let p2 = make_mod("PFiller", "Prefix");
    let s0 = make_mod("SJackpot", "Suffix");
    let s1 = make_mod("SFiller", "Suffix");
    let ems = [
        EligibleMod {
            mod_entry: &p0,
            tier_rank: 1,
            total_tiers_for_base: 1,
        },
        EligibleMod {
            mod_entry: &p1,
            tier_rank: 1,
            total_tiers_for_base: 1,
        },
        EligibleMod {
            mod_entry: &p2,
            tier_rank: 1,
            total_tiers_for_base: 1,
        },
        EligibleMod {
            mod_entry: &s0,
            tier_rank: 1,
            total_tiers_for_base: 1,
        },
        EligibleMod {
            mod_entry: &s1,
            tier_rank: 1,
            total_tiers_for_base: 1,
        },
    ];
    let mods = vec![
        MarketMod {
            em: &ems[0],
            slot: AffixSlot::Prefix,
            mkt_score: 0.9,
            stratum: 0,
            w_mid: 1.0,
            prov: WeightProvenance::CalibratedEst,
        },
        MarketMod {
            em: &ems[1],
            slot: AffixSlot::Prefix,
            mkt_score: 0.5,
            stratum: 1,
            w_mid: 3.0,
            prov: WeightProvenance::CalibratedEst,
        },
        MarketMod {
            em: &ems[2],
            slot: AffixSlot::Prefix,
            mkt_score: 0.1,
            stratum: 3,
            w_mid: 6.0,
            prov: WeightProvenance::CalibratedEst,
        },
        MarketMod {
            em: &ems[3],
            slot: AffixSlot::Suffix,
            mkt_score: 0.9,
            stratum: 0,
            w_mid: 2.0,
            prov: WeightProvenance::CalibratedEst,
        },
        MarketMod {
            em: &ems[4],
            slot: AffixSlot::Suffix,
            mkt_score: 0.1,
            stratum: 3,
            w_mid: 8.0,
            prov: WeightProvenance::CalibratedEst,
        },
    ];
    let gmax = compute_group_max_levels(&mods);
    let make_probe = |px: f64, lbl: &str| DeferredStratumProbe {
        sim_ext: V3RawExtract {
            category: "accessory.ring".into(),
            ilvl: 82,
            ..Default::default()
        },
        forced_mod_lines: vec![lbl.into()],
        ml_probe_price_ex: px,
        probe_label: lbl.into(),
    };
    let strata = SideStrata {
        prices: [
            Some(100.0),
            Some(20.0),
            None,
            Some(5.0),
            Some(40.0),
            None,
            None,
            Some(10.0),
        ],
        samples: std::array::from_fn(|_| None),
        sigmas: [0.3; 8],
        iqrs: [1.0; 8],
        probes: [
            Some(make_probe(100.0, "PJackpot")),
            Some(make_probe(20.0, "PMid")),
            None,
            Some(make_probe(5.0, "PFiller")),
            Some(make_probe(40.0, "SJackpot")),
            None,
            None,
            Some(make_probe(10.0, "SFiller")),
        ],
    };
    let wallet = WalletState::default();
    let current_ex = 10.0;

    // Prefix-only exact check:
    // dist = [(0.6, 5.0), (0.3, 20.0), (0.1, 100.0)]
    // d3: p(5)=0.6^3=0.216, p(20)=0.9^3-0.6^3=0.513, p(100)=1-0.9^3=0.271
    // ev1 = 0.216*5 + 0.513*20 + 0.271*100 = 1.08 + 10.26 + 27.1 = 38.44
    // ev_with_echoes = (0.216 + 0.513)*38.44 + 0.271*100 = 28.02276 + 27.1 = 55.12276
    // (Old without-replacement bug returned 100.0 because 3 strata drew all 3!)
    let rec_p = evaluate_unveil_echoes_profit(
        &item,
        "Unveil + Echoes",
        &[],
        &mods,
        &gmax,
        &strata,
        &[AffixSlot::Prefix],
        None,
        current_ex,
        &wallet,
        None,
        100.0,
    )
    .expect("prefix echoes");
    let expected_ev1 = 0.216 * 5.0 + 0.513 * 20.0 + 0.271 * 100.0;
    let expected_ev = (0.216 + 0.513) * expected_ev1 + 0.271 * 100.0;
    assert!(
        (rec_p.expected_post_price_ex - expected_ev).abs() < 1e-6,
        "Expected exact Bellman EV {expected_ev:.6}, got {:.6}",
        rec_p.expected_post_price_ex
    );
    // Under optimal EV policy (reroll below 38.44, including 20.0 > 10.0!):
    // p_win_1 = 0.513 + 0.271 = 0.784, p_keep_win = 0.271, p_reroll = 0.729
    // exact p_win = 0.271 + 0.729 * 0.784 = 0.842536 (NOT 1 - 0.216^2 = 0.953344!)
    let expected_p_win = 0.271 + 0.729 * 0.784;
    assert!(
        (rec_p.profit_prob - expected_p_win).abs() < 1e-6,
        "Expected exact policy win prob {expected_p_win:.6}, got {:.6}",
        rec_p.profit_prob
    );
    let p_single_probe = rec_p.verify_probe.as_ref().unwrap().probe_stratum_prob;

    // Dual-side check: probe_stratum_prob MUST be scaled by 0.5!
    let rec_both = evaluate_unveil_echoes_profit(
        &item,
        "Unveil + Echoes",
        &[],
        &mods,
        &gmax,
        &strata,
        &[AffixSlot::Prefix, AffixSlot::Suffix],
        None,
        current_ex,
        &wallet,
        None,
        100.0,
    )
    .expect("dual-side echoes");
    let p_dual_probe = rec_both.verify_probe.as_ref().unwrap().probe_stratum_prob;
    assert!(
        (p_dual_probe - 0.5 * p_single_probe).abs() < 1e-6,
        "Dual-side probe_stratum_prob ({p_dual_probe:.6}) must be 0.5 * single ({p_single_probe:.6})"
    );
}

#[test]
fn r8_2_reanchor_additive_base_retention_and_idempotency() {
    let mk_move = |label: &str, post: f64, up: f64, probe_px: f64| ProfitMoveRecommendation {
        action_label: label.to_string(),
        expected_post_price_ex: post,
        expected_value_gain_ex: post - 10.0,
        cost_ex: 1.0,
        cost_label: "1 Ex".to_string(),
        net_profit_ex: post - 11.0,
        profit_prob: 0.5,
        upside_price_ex: up,
        verdict: ProfitCraftVerdict::Marginal,
        owned_all: true,
        missing_mats: vec![],
        summary: String::new(),
        risk_note: String::new(),
        provenance: WeightProvenance::CalibratedEst,
        verification: ProfitVerificationState::MlEstimate,
        ood_reason: None,
        ml_post_price_ex: post,
        post_family_sigma: 0.3,
        post_iqr_ln: 1.0,
        verified_comp_count: None,
        verified_total_matches: None,
        verified_trade_url: None,
        verify_probe: Some(ProfitVerifyProbe {
            post_clipboard: String::new(),
            forced_mod_lines: vec![],
            is_anchor_ratio: true,
            is_deterministic_mod: false,
            ml_probe_price_ex: probe_px,
            probe_stratum_prob: 0.2,
            probe_label: label.to_string(),
            category: "accessory.ring".to_string(),
            base_name: "Ruby Ring".to_string(),
            ilvl: 82,
        }),
    };
    let base_report = ProfitCraftReport {
        current_price_ex: 10.0,
        current_q25_ex: 8.0,
        current_q75_ex: 12.0,
        verdict: ProfitCraftVerdict::Profitable,
        verdict_summary: String::new(),
        moves: vec![
            mk_move("Identity", 10.0, 12.0, 11.0),
            mk_move("Gain", 14.0, 22.0, 20.0),
            mk_move("Loss", 6.0, 8.0, 7.0),
        ],
        current_price_live: false,
        ml_current_price_ex: 10.0,
        live_divine_ex: 350.0,
        item_ilvl: 82,
        ..Default::default()
    };

    let mut direct = base_report.clone();
    assert!(reanchor_profit_report_to_live_price(
        &mut direct,
        100.0,
        80.0,
        120.0,
        350.0
    ));
    let scale = 10.0f64;
    let damped = (scale.ln() / (1.0 + scale.ln() / 3.0)).exp();

    fn find<'a>(r: &'a ProfitCraftReport, lbl: &str) -> &'a ProfitMoveRecommendation {
        r.moves.iter().find(|m| m.action_label == lbl).unwrap()
    }
    // 1. Immutable ml_post_price_ex preserved; identity stays anchored at 100.0;
    //    gain adds damped_scale * delta; loss preserves fractional retention!
    let m_id = find(&direct, "Identity");
    assert!((m_id.ml_post_price_ex - 10.0).abs() < 1e-9);
    assert!((m_id.expected_post_price_ex - 100.0).abs() < 1e-6);

    let m_gain = find(&direct, "Gain");
    assert!((m_gain.ml_post_price_ex - 14.0).abs() < 1e-9);
    assert!((m_gain.expected_post_price_ex - (100.0 + 4.0 * damped)).abs() < 1e-6);
    assert!((m_gain.upside_price_ex - (100.0 + 12.0 * damped)).abs() < 1e-6);
    assert!(
        (m_gain.verify_probe.as_ref().unwrap().ml_probe_price_ex - (100.0 + 10.0 * damped)).abs()
            < 1e-6
    );

    let m_loss = find(&direct, "Loss");
    assert!((m_loss.ml_post_price_ex - 6.0).abs() < 1e-9);
    assert!((m_loss.expected_post_price_ex - 60.0).abs() < 1e-6);
    assert!((m_loss.upside_price_ex - 80.0).abs() < 1e-6);
    assert!((m_loss.verify_probe.as_ref().unwrap().ml_probe_price_ex - 70.0).abs() < 1e-6);

    // 2. Idempotency across repeated re-anchors: 10 -> 50 -> 200 -> 100 == 10 -> 100!
    let mut multi = base_report.clone();
    assert!(reanchor_profit_report_to_live_price(
        &mut multi, 50.0, 40.0, 60.0, 350.0
    ));
    assert!(reanchor_profit_report_to_live_price(
        &mut multi, 200.0, 160.0, 240.0, 350.0
    ));
    assert!(reanchor_profit_report_to_live_price(
        &mut multi, 100.0, 80.0, 120.0, 350.0
    ));
    for lbl in ["Identity", "Gain", "Loss"] {
        let a = find(&direct, lbl);
        let b = find(&multi, lbl);
        assert!((a.expected_post_price_ex - b.expected_post_price_ex).abs() < 1e-6);
        assert!((a.ml_post_price_ex - b.ml_post_price_ex).abs() < 1e-9);
        assert!((a.upside_price_ex - b.upside_price_ex).abs() < 1e-6);
        assert!(
            (a.verify_probe.as_ref().unwrap().ml_probe_price_ex
                - b.verify_probe.as_ref().unwrap().ml_probe_price_ex)
                .abs()
                < 1e-6
        );
    }
}

#[test]
fn r8_3_reanchor_no_snap_for_multi_outcome_deterministic_and_verified_demotion() {
    let make_mv = |label: &str,
                   post: f64,
                   up: f64,
                   prob: f64,
                   verif: ProfitVerificationState,
                   probe: Option<ProfitVerifyProbe>| ProfitMoveRecommendation {
        action_label: label.to_string(),
        expected_post_price_ex: post,
        expected_value_gain_ex: post - 10.0,
        cost_ex: 2.0,
        cost_label: "2 Ex".to_string(),
        net_profit_ex: post - 12.0,
        profit_prob: prob,
        upside_price_ex: up,
        verdict: ProfitCraftVerdict::Profitable,
        owned_all: true,
        missing_mats: vec![],
        summary: "stale summary".to_string(),
        risk_note: String::new(),
        provenance: WeightProvenance::Deterministic,
        verification: verif,
        ood_reason: None,
        ml_post_price_ex: post,
        post_family_sigma: 0.3,
        post_iqr_ln: 1.0,
        verified_comp_count: None,
        verified_total_matches: None,
        verified_trade_url: None,
        verify_probe: probe,
    };

    let mk_probe = |is_anchor: bool, is_det: bool, ml_px: f64, prob: f64| ProfitVerifyProbe {
        post_clipboard: String::new(),
        forced_mod_lines: vec![],
        is_anchor_ratio: is_anchor,
        is_deterministic_mod: is_det,
        ml_probe_price_ex: ml_px,
        probe_stratum_prob: prob,
        probe_label: String::new(),
        category: "accessory.ring".to_string(),
        base_name: "Ruby Ring".to_string(),
        ilvl: 82,
    };

    let mut rep = ProfitCraftReport {
        current_price_ex: 10.0,
        current_q25_ex: 8.0,
        current_q75_ex: 12.0,
        verdict: ProfitCraftVerdict::Profitable,
        verdict_summary: String::new(),
        moves: vec![
            // Multi-outcome Fracturing Orb (must NOT snap to 1.0 or 0.0!)
            make_mv(
                "Fracturing Orb",
                14.0,
                30.0,
                0.25,
                ProfitVerificationState::MlEstimate,
                Some(mk_probe(true, false, 30.0, 0.25)),
            ),
            // Multi-outcome Perfect Essence (must NOT snap to 1.0 or 0.0!)
            make_mv(
                "Perfect Essence of Battle",
                15.0,
                28.0,
                0.50,
                ProfitVerificationState::MlEstimate,
                Some(mk_probe(true, true, 28.0, 1.0)),
            ),
            // Multi-outcome plain Annulment (must NOT snap to 1.0 or 0.0!)
            make_mv(
                "Orb of Annulment",
                13.0,
                25.0,
                0.33,
                ProfitVerificationState::MlEstimate,
                None,
            ),
            // Truly single-outcome Magic Essence (DOES snap to 1.0 / 0.0!)
            make_mv(
                "Greater Essence of Speed",
                18.0,
                20.0,
                1.0,
                ProfitVerificationState::MlEstimate,
                Some(mk_probe(false, true, 18.0, 1.0)),
            ),
            // TradeVerified move that turns NegativeEv after live baseline rises to 25 Ex
            make_mv(
                "Verified Move",
                20.0,
                22.0,
                0.90,
                ProfitVerificationState::TradeVerified,
                None,
            ),
        ],
        current_price_live: false,
        ml_current_price_ex: 10.0,
        live_divine_ex: 350.0,
        item_ilvl: 82,
        ..Default::default()
    };

    assert!(reanchor_profit_report_to_live_price(
        &mut rep, 25.0, 20.0, 30.0, 350.0
    ));
    let find = |lbl: &str| rep.moves.iter().find(|m| m.action_label == lbl).unwrap();

    for multi_lbl in [
        "Fracturing Orb",
        "Perfect Essence of Battle",
        "Orb of Annulment",
    ] {
        let m = find(multi_lbl);
        assert!(
            m.profit_prob > 0.0 && m.profit_prob < 1.0,
            "{multi_lbl} is a multi-outcome gamble and must NOT snap profit_prob to 0/1, got {}",
            m.profit_prob
        );
    }
    assert_eq!(find("Greater Essence of Speed").profit_prob, 1.0);

    let ver = find("Verified Move");
    assert_eq!(ver.verdict, ProfitCraftVerdict::NegativeEv);
    assert_eq!(ver.verification, ProfitVerificationState::TradeDisproved);
    assert_eq!(ver.profit_prob, 0.0);
    assert!(ver.summary.contains("Trade2 disproved"));
    assert!(ver.summary.contains("25.0 Ex"));
    assert_eq!(rep.probes_disproved, 1);
}

#[test]
fn r8_4_assess_build_craft_worth_decision_vocab() {
    let hint = poe2_core::types::BaseCraftHint {
        worth_crafting: false,
        ..Default::default()
    };
    let item77 = CraftItemState::parse(
        "Item Class: Rings\nRarity: Rare\nTest\nRuby Ring\n--------\nItem Level: 77\n--------\n+10 to maximum Life\n",
        None,
    );
    for bad_dec in ["downgrade", "bad", "unusable"] {
        let res =
            assess_build_craft_worth(&item77, &hint, true, Some(bad_dec), Some(-12.0), Some(-5.0));
        assert_eq!(
            res.worth,
            BuildCraftWorth::CautionLowBase,
            "decision={bad_dec} with big loss must trigger CautionLowBase"
        );
    }

    let item55 = CraftItemState::parse(
        "Item Class: Rings\nRarity: Rare\nTest\nRuby Ring\n--------\nItem Level: 55\n--------\n+10 to maximum Life\n",
        None,
    );
    for good_dec in ["upgrade", "sidegrade", "good", "massive", "analyze"] {
        let res = assess_build_craft_worth(&item55, &hint, true, Some(good_dec), Some(3.0), None);
        assert_eq!(
            res.worth,
            BuildCraftWorth::WorthCrafting,
            "iLv 55 with decision={good_dec} must be WorthCrafting"
        );
    }
}

#[test]
fn r8_5_summary_profit_signal_nan_floor_and_scans_past_first_move() {
    let mk_mv = |label: &str,
                 net: f64,
                 prob: f64,
                 verdict: ProfitCraftVerdict,
                 verif: ProfitVerificationState| ProfitMoveRecommendation {
        action_label: label.to_string(),
        expected_post_price_ex: 20.0 + net,
        expected_value_gain_ex: net + 1.0,
        cost_ex: 1.0,
        cost_label: "1 Ex".to_string(),
        net_profit_ex: net,
        profit_prob: prob,
        upside_price_ex: 40.0,
        verdict,
        owned_all: true,
        missing_mats: vec![],
        summary: String::new(),
        risk_note: String::new(),
        provenance: WeightProvenance::CalibratedEst,
        verification: verif,
        ood_reason: None,
        ml_post_price_ex: 20.0 + net,
        post_family_sigma: 0.3,
        post_iqr_ln: 1.0,
        verified_comp_count: None,
        verified_total_matches: None,
        verified_trade_url: None,
        verify_probe: None,
    };

    let rep = ProfitCraftReport {
        current_price_ex: 20.0,
        verdict: ProfitCraftVerdict::Profitable,
        moves: vec![
            // First move has high EV but low win prob (< 0.45) — must be skipped!
            mk_mv(
                "Lottery Move",
                15.0,
                0.25,
                ProfitCraftVerdict::Profitable,
                ProfitVerificationState::TradeVerified,
            ),
            // Second move is offline MlEstimate
            mk_mv(
                "Offline Move",
                10.0,
                0.70,
                ProfitCraftVerdict::Profitable,
                ProfitVerificationState::MlEstimate,
            ),
            // Third move is TradeVerified and passes every guard!
            mk_mv(
                "Verified Winner",
                8.0,
                0.65,
                ProfitCraftVerdict::Profitable,
                ProfitVerificationState::TradeVerified,
            ),
        ],
        ..Default::default()
    };

    assert!(summary_profit_signal_from_report(&rep, f64::NAN, 100.0, true).is_none());
    assert!(summary_profit_signal_from_report(&rep, f64::INFINITY, 100.0, true).is_none());

    // When allow_offline == false, skips move[0] (low prob) and move[1] (MlEstimate), picks move[2]!
    let sig_online = summary_profit_signal_from_report(&rep, 5.0, 100.0, false)
        .expect("must find Verified Winner past moves[0]");
    assert_eq!(sig_online.best_move_name, "Verified Winner");
    assert!(sig_online.verified);

    // When allow_offline == true, skips move[0] (low prob), picks move[1] (MlEstimate)!
    let sig_offline = summary_profit_signal_from_report(&rep, 5.0, 100.0, true)
        .expect("must find Offline Move when allow_offline=true");
    assert_eq!(sig_offline.best_move_name, "Offline Move");
    assert!(!sig_offline.verified);
}

#[test]
fn r8_8_fracture_mod_splits_hybrid_and_subtracts_merged_skeleton() {
    let base = V3RawExtract {
        category: "armour.chest".into(),
        pure_exp_mods: vec![
            "+120 to maximum Life".into(),
            "+32 to Armour".into(),
            "+40% to Fire Resistance".into(),
        ],
        ..Default::default()
    };
    let (sim, forced) = fracture_mod_in_v3_extract(&base, "+45 to maximum Life / +32 to Armour");
    assert!(sim.fractured);
    assert_eq!(
        forced,
        vec![
            "+45 to maximum Life".to_string(),
            "+32 to Armour".to_string()
        ]
    );
    assert_eq!(sim.frac_mods.len(), 2);
    assert!(sim.frac_mods.iter().any(|m| m == "+45 to maximum Life"));
    assert!(sim.frac_mods.iter().any(|m| m == "+32 to Armour"));
    // Merged Life reduced 120 -> 75, exact Armour removed, Fire Res untouched!
    assert_eq!(
        sim.pure_exp_mods,
        vec![
            "+75 to maximum Life".to_string(),
            "+40% to Fire Resistance".to_string()
        ]
    );
}

#[test]
fn r8_9_multi_removal_probe_prob_scaled_by_removal_weight() {
    let pool = build_m3_test_pool();
    let eco = build_m3_test_economy();
    let wallet = WalletState {
        budget_ex: None,
        ..Default::default()
    };
    let weights = WeightTable::builtin_clean_room();
    let raw = "\
Item Class: Rings
Rarity: Rare
Full Ring
Ruby Ring
--------
Item Level: 82
--------
+28% to Fire Resistance (implicit)
--------
+105 to maximum Life
+80 to maximum Mana
Adds 28 to 50 Fire Damage to Attacks
+42% to Cold Resistance
+38% to Lightning Resistance
+35% to Fire Resistance
";
    let item = CraftItemState::parse(raw, Some(&pool));
    assert_eq!(item.explicit_mods.len(), 6);
    assert_eq!(item.open_prefixes, 0);
    assert_eq!(item.open_suffixes, 0);

    let base_ext = poe2_price::model_v3::extract_v3_from_clipboard(
        raw,
        "accessory.ring",
        "Rare",
        &item.item_name,
        &item.base_name,
    )
    .expect("v3 extract");
    let base_pred = poe2_price::model_v3::evaluate_v3_raw(&base_ext).expect("v3 pred");
    let base_ctx = BaseMutateContext::from_extract(&base_ext);
    let mut stripped = StrippedExtsCache::new(&base_ext, &base_ctx);

    let tag_refs = item.effective_tag_refs();
    let elig = pool.eligible_mods_for_item(
        &tag_refs,
        82,
        &[ModPoolKind::Item, ModPoolKind::Veiled],
        None,
        true,
    );
    let existing: std::collections::HashSet<&str> = item
        .explicit_mods
        .iter()
        .filter(|m| !m.group.is_empty())
        .map(|m| m.group.as_str())
        .collect();
    let item_mods = build_market_mods(
        elig.iter().filter(|em| {
            em.mod_entry.pool != ModPoolKind::Veiled
                && (em.mod_entry.group.is_empty()
                    || !existing.contains(em.mod_entry.group.as_str()))
        }),
        &weights,
        &item.item_type,
        "accessory",
    );
    let mut bone_pool = item_mods.clone();
    bone_pool.extend(build_market_mods(
        elig.iter().filter(|em| {
            em.mod_entry.pool == ModPoolKind::Veiled
                && (em.mod_entry.group.is_empty()
                    || !existing.contains(em.mod_entry.group.as_str()))
        }),
        &weights,
        &item.item_type,
        "accessory",
    ));
    let bone_max = compute_group_max_levels(&bone_pool);

    let mut bone_out = Vec::new();
    evaluate_full_rare_bones_profit(
        &mut stripped,
        base_pred,
        &item,
        &bone_pool,
        &bone_max,
        "Preserved Collarbone",
        "Ancient Collarbone",
        50.0,
        5000.0,
        &wallet,
        Some(&eco),
        350.0,
        &RulesConfig::default(),
        &mut bone_out,
    );
    let plain_bone = bone_out
        .iter()
        .find(|m| m.action_label == "Preserved Collarbone")
        .expect("Preserved Collarbone move");
    let bone_p = plain_bone
        .verify_probe
        .as_ref()
        .expect("bone probe")
        .probe_stratum_prob;
    assert!(
        bone_p <= (1.0 / 6.0) + 1e-6,
        "6-mod full rare bone probe_stratum_prob must be scaled by 1/6, got {bone_p}"
    );

    let mut chaos_out = Vec::new();
    evaluate_whittling_and_erasure_profit(
        &mut stripped,
        base_pred,
        &pool,
        &item,
        &elig,
        &item_mods,
        &existing,
        &weights,
        "accessory",
        50.0,
        5000.0,
        &wallet,
        Some(&eco),
        350.0,
        &RulesConfig::default(),
        &mut chaos_out,
    );
    let sin_erasure = chaos_out
        .iter()
        .find(|m| m.action_label == "Chaos + Omen of Sinistral Erasure")
        .expect("Chaos + Sinistral Erasure");
    let erasure_p = sin_erasure
        .verify_probe
        .as_ref()
        .expect("erasure probe")
        .probe_stratum_prob;
    assert!(
        erasure_p <= (1.0 / 3.0) + 1e-6,
        "3-prefix Sinistral Erasure probe_stratum_prob must be scaled by 1/3, got {erasure_p}"
    );
}

#[test]
fn r8_10_desecrated_merged_subtraction_and_sceptre_crit_scaling() {
    // 1. Desecrated merged same-skeleton subtraction fallback runs even when is_desecrated=true
    let ext = V3RawExtract {
        category: "armour.chest".into(),
        pure_exp_mods: vec!["+140 to maximum Life".into()],
        desecrated: true,
        ..Default::default()
    };
    let rem = ResolvedCraftMod {
        index: 0,
        mod_id: None,
        group: "IncreasedLife".into(),
        slot: AffixSlot::Prefix,
        affix_name: None,
        tier_rank: None,
        tier_ilvl: None,
        is_fractured: false,
        is_desecrated: true,
        is_unrevealed_desecrated: false,
        is_bloodmarked: false,
        grants_skill: false,
        mod_tags: vec![],
        added_tags: vec![],
        line: "+50 to maximum Life (desecrated)".into(),
    };
    let after = remove_mod_from_v3_extract(&ext, &rem);
    assert_eq!(after.pure_exp_mods, vec!["+90 to maximum Life".to_string()]);

    // 2. Sceptre flat Spirit scales by * qual_mult in both apply and remove
    let scep = V3RawExtract {
        category: "weapon.sceptre".into(),
        quality: 20.0,
        prop_spirit: 180.0,
        pure_exp_mods: vec!["50% increased Spirit".into()],
        ..Default::default()
    };
    let flat_spirit_cm = CraftMod {
        id: "FlatSpirit".into(),
        pool: ModPoolKind::Item,
        affix: "Prefix".into(),
        name: "Spirit".into(),
        group: "LocalSpirit".into(),
        level: 60,
        stats: vec!["+40 to Spirit".into()],
        weight_keys: vec![],
        weight_vals: vec![],
        mod_tags: vec![],
        added_tags: vec![],
        trade_hashes: vec![],
    };
    let scep_added = apply_mod_to_v3_extract(&scep, None, &flat_spirit_cm, false);
    // 40 * (1 + 0.50) * (1 + 0.20) = 72.0 -> 180 + 72 = 252
    assert!((scep_added.prop_spirit - 252.0).abs() < 1e-6);
    let rem_spirit = ResolvedCraftMod {
        line: "+40 to Spirit".into(),
        is_desecrated: false,
        ..rem.clone()
    };
    let scep_restored = remove_mod_from_v3_extract(&scep_added, &rem_spirit);
    assert!((scep_restored.prop_spirit - 180.0).abs() < 1e-6);

    // 3. Weapon flat Crit scales by * (1 + local_crit_pct / 100) in both apply and remove
    let weap = V3RawExtract {
        category: "weapon.bow".into(),
        crit_base: 7.5,
        pure_exp_mods: vec!["50% increased Critical Hit Chance".into()],
        ..Default::default()
    };
    let flat_crit_cm = CraftMod {
        id: "FlatCrit".into(),
        pool: ModPoolKind::Item,
        affix: "Suffix".into(),
        name: "Crit".into(),
        group: "LocalCriticalStrikeChance".into(),
        level: 60,
        stats: vec!["+2% to Critical Hit Chance".into()],
        weight_keys: vec![],
        weight_vals: vec![],
        mod_tags: vec![],
        added_tags: vec![],
        trade_hashes: vec![],
    };
    let weap_added = apply_mod_to_v3_extract(&weap, None, &flat_crit_cm, false);
    // 2.0 * 1.5 = 3.0 -> 7.5 + 3.0 = 10.5
    assert!((weap_added.crit_base - 10.5).abs() < 1e-6);
    let rem_crit = ResolvedCraftMod {
        line: "+2% to Critical Hit Chance".into(),
        is_desecrated: false,
        ..rem
    };
    let weap_restored = remove_mod_from_v3_extract(&weap_added, &rem_crit);
    assert!((weap_restored.crit_base - 7.5).abs() < 1e-6);
}

#[test]
fn r8_11_verification_note_recomputes_across_probes_and_handles_inconclusive() {
    let mk_mv = |label: &str| ProfitMoveRecommendation {
        action_label: label.to_string(),
        expected_post_price_ex: 20.0,
        expected_value_gain_ex: 10.0,
        cost_ex: 1.0,
        cost_label: "1 Ex".to_string(),
        net_profit_ex: 9.0,
        profit_prob: 0.8,
        upside_price_ex: 25.0,
        verdict: ProfitCraftVerdict::NeedsVerify,
        owned_all: true,
        missing_mats: vec![],
        summary: String::new(),
        risk_note: String::new(),
        provenance: WeightProvenance::CalibratedEst,
        verification: ProfitVerificationState::SuspiciousOod,
        ood_reason: Some("test".into()),
        ml_post_price_ex: 20.0,
        post_family_sigma: 0.4,
        post_iqr_ln: 1.2,
        verified_comp_count: None,
        verified_total_matches: None,
        verified_trade_url: None,
        verify_probe: Some(ProfitVerifyProbe {
            post_clipboard: String::new(),
            forced_mod_lines: vec![],
            is_anchor_ratio: false,
            is_deterministic_mod: true,
            ml_probe_price_ex: 20.0,
            probe_stratum_prob: 1.0,
            probe_label: label.to_string(),
            category: "accessory.ring".to_string(),
            base_name: "Ruby Ring".to_string(),
            ilvl: 82,
        }),
    };
    let mut rep = ProfitCraftReport {
        current_price_ex: 10.0,
        verdict: ProfitCraftVerdict::NeedsVerify,
        moves: vec![mk_mv("M1"), mk_mv("M2"), mk_mv("M3")],
        current_price_live: true,
        ml_current_price_ex: 10.0,
        live_divine_ex: 350.0,
        item_ilvl: 82,
        ..Default::default()
    };

    // Probe 1: Inconclusive -> must NOT claim "Trade2 verified"!
    let _ = apply_trade_probe_result(
        &mut rep,
        0,
        TradeProbeOutcome::Inconclusive {
            note: "Too few listings".into(),
        },
    );
    assert_eq!(
        rep.verification_note.as_deref(),
        Some("Trade2 checked 1 move(s) (inconclusive).")
    );

    // Probe 2: Verified +EV -> must recompute note!
    let idx2 = rep
        .moves
        .iter()
        .position(|m| m.action_label == "M2")
        .unwrap();
    let _ = apply_trade_probe_result(
        &mut rep,
        idx2,
        TradeProbeOutcome::Verified {
            fair_ex: 22.0,
            q25_ex: 19.0,
            q75_ex: 25.0,
            comp_count: 10,
            total_matches: 30,
            trade_url: None,
            live_weight: 0.9,
        },
    );
    assert_eq!(
        rep.verification_note.as_deref(),
        Some("Trade2 verified (2 check(s)).")
    );

    // Probe 3: Disproved -> must recompute note again!
    let idx3 = rep
        .moves
        .iter()
        .position(|m| m.action_label == "M3")
        .unwrap();
    let _ = apply_trade_probe_result(
        &mut rep,
        idx3,
        TradeProbeOutcome::Verified {
            fair_ex: 8.0,
            q25_ex: 7.0,
            q75_ex: 9.0,
            comp_count: 12,
            total_matches: 50,
            trade_url: None,
            live_weight: 0.9,
        },
    );
    assert_eq!(
        rep.verification_note.as_deref(),
        Some("Trade2 checked 3 move(s) and disproved 1 inflated offline estimate(s).")
    );
}

#[test]
fn r1_2_utf8_mod_line_merge_and_r1_3_open_rare_slots_fallback_and_p6_2_batch() {
    // R1-2: Multi-byte UTF-8 characters must survive same-skeleton numeric merge uncorrupted!
    let base = V3RawExtract {
        category: "accessory.ring".into(),
        pure_exp_mods: vec!["+20 to maximum Life — «tier»".into()],
        ..Default::default()
    };
    let cm = CraftMod {
        id: "Utf8Life".into(),
        pool: ModPoolKind::Item,
        affix: "Prefix".into(),
        name: "Life".into(),
        group: "IncreasedLife".into(),
        level: 50,
        stats: vec!["+35 to maximum Life — «tier»".into()],
        weight_keys: vec![],
        weight_vals: vec![],
        mod_tags: vec![],
        added_tags: vec![],
        trade_hashes: vec![],
    };
    let merged = apply_mod_to_v3_extract(&base, None, &cm, false);
    assert_eq!(
        merged.pure_exp_mods,
        vec!["+55 to maximum Life — «tier»".to_string()]
    );

    // R1-3: Magic item with unset rare_max_* falls back to max_prefixes/max_suffixes!
    let mut magic_item = CraftItemState::parse(
        "Item Class: Rings\nRarity: Magic\nHealthy Ruby Ring\n--------\nItem Level: 82\n--------\n+50 to maximum Life\n",
        None,
    );
    magic_item.rare_max_prefixes = 0;
    magic_item.rare_max_suffixes = 0;
    magic_item.max_prefixes = 3;
    magic_item.max_suffixes = 3;
    let slots = magic_item.open_rare_affix_slots();
    assert!(slots.contains(&AffixSlot::Prefix));
    assert!(slots.contains(&AffixSlot::Suffix));

    // P6-2: Parallel batch evaluation (>= 6 items) is bit-identical to sequential evaluation!
    let sample_raw = "\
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
";
    let base_v3 = poe2_price::model_v3::extract_v3_from_clipboard(
        sample_raw,
        "accessory.ring",
        "Rare",
        "Storm Coil",
        "Ruby Ring",
    )
    .expect("extract");
    let mut batch_in = Vec::new();
    for i in 0..8 {
        let mut e = base_v3.clone();
        e.pure_exp_mods
            .push(format!("+{}% to Fire Resistance", 10 + i * 5));
        batch_in.push(e);
    }
    let batch_out = eval_v3_raw_point_batch(&batch_in);
    assert_eq!(batch_out.len(), batch_in.len());
    for (ext, b_pred) in batch_in.iter().zip(batch_out.iter()) {
        let seq_pred = poe2_price::model_v3::evaluate_v3_raw_mode(
            ext,
            poe2_price::model_v3::V3EvalMode::RawPointOnly,
        );
        assert_eq!(
            b_pred.map(|p| p.q50_ln.to_bits()),
            seq_pred.map(|p| p.q50_ln.to_bits())
        );
    }
}

#[test]
fn r8_new_1_live_created_report_matches_none_plus_reanchor_without_double_scaling() {
    let pool = build_m3_test_pool();
    let eco = build_m3_test_economy();
    let wallet = WalletState::default();
    let weights = WeightTable::builtin_clean_room();
    let raw = "\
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
    let item = CraftItemState::parse(raw, Some(&pool));
    let tag_refs = item.effective_tag_refs();
    let elig = pool.eligible_mods_for_item(
        &tag_refs,
        82,
        &[ModPoolKind::Item, ModPoolKind::Veiled],
        None,
        true,
    );

    let cold = recommend_profit_moves_with_live_price(
        raw,
        &pool,
        &item,
        &weights,
        &wallet,
        Some(&eco),
        &RulesConfig::default(),
        &elig,
        None,
    );
    assert!(
        !cold.moves.is_empty(),
        "Rare ring should yield profit moves"
    );
    assert!(!cold.current_price_live);
    let ml_cur = cold.ml_current_price_ex;
    let div = cold.live_divine_ex;
    assert!(ml_cur.is_finite() && ml_cur > 0.0);

    let assert_reports_match = |ctx: &str, a: &ProfitCraftReport, b: &ProfitCraftReport| {
        assert_eq!(a.verdict, b.verdict, "{ctx}: verdict mismatch");
        assert_eq!(
            a.current_price_live, b.current_price_live,
            "{ctx}: current_price_live mismatch"
        );
        assert!(
            (a.current_price_ex - b.current_price_ex).abs() < 1e-6,
            "{ctx}: current_price_ex {} vs {}",
            a.current_price_ex,
            b.current_price_ex
        );
        assert!(
            (a.ml_current_price_ex - b.ml_current_price_ex).abs() < 1e-9,
            "{ctx}: ml_current_price_ex {} vs {}",
            a.ml_current_price_ex,
            b.ml_current_price_ex
        );
        assert_eq!(a.moves.len(), b.moves.len(), "{ctx}: move count mismatch");
        for (ma, mb) in a.moves.iter().zip(b.moves.iter()) {
            assert_eq!(ma.action_label, mb.action_label, "{ctx}: ranking mismatch");
            assert!(
                (ma.ml_post_price_ex - mb.ml_post_price_ex).abs() < 1e-9,
                "{ctx} ({}): ml_post_price_ex {} vs {}",
                ma.action_label,
                ma.ml_post_price_ex,
                mb.ml_post_price_ex
            );
            assert!(
                (ma.expected_post_price_ex - mb.expected_post_price_ex).abs() < 1e-5,
                "{ctx} ({}): expected_post_price_ex {} vs {}",
                ma.action_label,
                ma.expected_post_price_ex,
                mb.expected_post_price_ex
            );
            assert!(
                (ma.expected_value_gain_ex - mb.expected_value_gain_ex).abs() < 1e-5,
                "{ctx} ({}): expected_value_gain_ex {} vs {}",
                ma.action_label,
                ma.expected_value_gain_ex,
                mb.expected_value_gain_ex
            );
            assert!(
                (ma.net_profit_ex - mb.net_profit_ex).abs() < 1e-5,
                "{ctx} ({}): net_profit_ex {} vs {}",
                ma.action_label,
                ma.net_profit_ex,
                mb.net_profit_ex
            );
            assert!(
                (ma.profit_prob - mb.profit_prob).abs() < 1e-6,
                "{ctx} ({}): profit_prob {} vs {}",
                ma.action_label,
                ma.profit_prob,
                mb.profit_prob
            );
            assert!(
                (ma.upside_price_ex - mb.upside_price_ex).abs() < 1e-5,
                "{ctx} ({}): upside_price_ex {} vs {}",
                ma.action_label,
                ma.upside_price_ex,
                mb.upside_price_ex
            );
            assert_eq!(
                ma.verdict, mb.verdict,
                "{ctx} ({}): move verdict mismatch",
                ma.action_label
            );
            assert_eq!(
                ma.verification, mb.verification,
                "{ctx} ({}): verification mismatch",
                ma.action_label
            );
            assert_eq!(
                ma.ood_reason, mb.ood_reason,
                "{ctx} ({}): ood_reason mismatch",
                ma.action_label
            );
            match (&ma.verify_probe, &mb.verify_probe) {
                (Some(pa), Some(pb)) => assert!(
                    (pa.ml_probe_price_ex - pb.ml_probe_price_ex).abs() < 1e-5,
                    "{ctx} ({}): probe price {} vs {}",
                    ma.action_label,
                    pa.ml_probe_price_ex,
                    pb.ml_probe_price_ex
                ),
                (None, None) => {}
                _ => panic!("{ctx} ({}): probe presence mismatch", ma.action_label),
            }
        }
    };

    // Test BOTH lf1 > ml_cur (4.0x) AND lf1 < ml_cur (0.25x, clamped >= 0.5 Ex)
    let lf1_hi = ml_cur * 4.0 + 5.0;
    let lf1_lo = (ml_cur * 0.25).max(0.5);
    let lf2_hi = ml_cur * 2.5 + 3.0;
    let lf2_lo = (ml_cur * 0.45).max(0.75);

    for (tag, lf1) in [("lf1 > ml_cur", lf1_hi), ("lf1 < ml_cur", lf1_lo)] {
        let live_created = recommend_profit_moves_with_live_price(
            raw,
            &pool,
            &item,
            &weights,
            &wallet,
            Some(&eco),
            &RulesConfig::default(),
            &elig,
            Some((lf1, lf1 * 0.8, lf1 * 1.25)),
        );
        // Direct equivalence: Some(lf1) == None + reanchor(lf1)
        let mut from_none_lf1 = cold.clone();
        assert!(reanchor_profit_report_to_live_price(
            &mut from_none_lf1,
            lf1,
            lf1 * 0.8,
            lf1 * 1.25,
            div,
        ));
        assert_reports_match(&format!("{tag} direct"), &live_created, &from_none_lf1);

        // Immutable raw ML post price preserved on live-created report
        for mv in &live_created.moves {
            let cold_mv = cold
                .moves
                .iter()
                .find(|m| m.action_label == mv.action_label)
                .expect("move exists in cold report");
            assert!(
                (mv.ml_post_price_ex - cold_mv.ml_post_price_ex).abs() < 1e-9,
                "{tag} ({}): ml_post_price_ex must stay unanchored ({} vs {})",
                mv.action_label,
                mv.ml_post_price_ex,
                cold_mv.ml_post_price_ex
            );
        }

        // Re-anchor equivalence: Some(lf1) + reanchor(lf2) == None + reanchor(lf2)
        for (tag2, lf2) in [("-> lf2_hi", lf2_hi), ("-> lf2_lo", lf2_lo)] {
            let mut from_live = live_created.clone();
            assert!(reanchor_profit_report_to_live_price(
                &mut from_live,
                lf2,
                lf2 * 0.8,
                lf2 * 1.25,
                div,
            ));
            let mut from_none = cold.clone();
            assert!(reanchor_profit_report_to_live_price(
                &mut from_none,
                lf2,
                lf2 * 0.8,
                lf2 * 1.25,
                div,
            ));
            assert_reports_match(&format!("{tag} {tag2}"), &from_live, &from_none);
        }
    }
}

#[test]
fn r8_new_3_fracture_desecrated_strips_tag_from_frac_mods() {
    let base = V3RawExtract {
        category: "accessory.ring".into(),
        rarity: "Rare".into(),
        desecrated: true,
        desec_mods: vec!["+40% to Chaos Resistance (desecrated)".into()],
        pure_exp_mods: vec!["+90 to maximum Life".into()],
        ..Default::default()
    };
    let (sim, forced) = fracture_mod_in_v3_extract(&base, "+40% to Chaos Resistance (desecrated)");
    assert!(sim.fractured);
    assert!(!sim.desecrated);
    assert!(sim.desec_mods.is_empty());
    assert_eq!(sim.frac_mods, vec!["+40% to Chaos Resistance".to_string()]);
    assert_eq!(forced, vec!["+40% to Chaos Resistance".to_string()]);
}
