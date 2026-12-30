use super::features::N_NONLINEAR_FEATS;
use super::market_filter::WeightedInlier;
use super::metric_model::METRIC_KNN_MODEL_JSON;
use super::robust_stats::{
    build_price_histogram_inliers, compute_sellability_metrics, robust_half_mads_scratch,
    two_step_core_theil_sen_slope_scratch,
};
use super::*;
use poe2_core::item_text::{clean_mod_line, parse_item_header_slices};
use serde_json::json;

fn two_step_core_theil_sen_slope(logs: &[f64], quals: &[f64], max_slope: f64, trim_hi: f64) -> f64 {
    let mut order = Vec::with_capacity(logs.len());
    let mut slopes = Vec::new();
    let mut pair_sw = Vec::new();
    two_step_core_theil_sen_slope_scratch(
        logs,
        quals,
        max_slope,
        trim_hi,
        &mut order,
        &mut slopes,
        &mut pair_sw,
    )
}

fn robust_half_mads(res: &[f64], floor: f64) -> (f64, f64, f64, f64) {
    let mut sort_buf = Vec::with_capacity(res.len());
    robust_half_mads_scratch(res, floor, &mut sort_buf)
}

fn sample_boots(ms: f64, life: f64, res: f64, es: f64) -> ItemFeatures {
    ItemFeatures {
        category: "armour.boots".to_string(),
        base_type: "Expert Silk Slippers".to_string(),
        ilvl: 82,
        move_speed: ms,
        life,
        total_ele_res: res,
        es,
        ..Default::default()
    }
}

fn mk_listing(
    price_ex: f64,
    seller: &str,
    is_instant: bool,
    is_afk: bool,
    age_hours: f64,
    features: ItemFeatures,
) -> MarketListing {
    MarketListing {
        price_ex,
        price_display: format_price_ex(price_ex, 100.0),
        seller_hash: seller.to_string(),
        is_instant,
        is_online: true,
        is_afk,
        age_hours,
        age_label: format_age_hours(age_hours),
        summary: features.summarize(),
        features,
        listing_url: None,
    }
}

#[test]
fn bot_swarm_dedup_and_outlier_keeps_price_in_real_band() {
    let target = sample_boots(30.0, 90.0, 75.0, 120.0);
    let mut listings = Vec::new();
    // 1 bot account spamming 10 listings at 1 Ex
    for _ in 0..10 {
        listings.push(mk_listing(
            1.0,
            "bot_account_1",
            false,
            false,
            0.2,
            target.clone(),
        ));
    }
    // 8 real players listing at 40-60 Ex
    for (i, &p) in [40.0, 44.0, 47.0, 50.0, 52.0, 55.0, 57.0, 60.0]
        .iter()
        .enumerate()
    {
        listings.push(mk_listing(
            p,
            &format!("real_player_{i}"),
            true,
            false,
            2.0,
            target.clone(),
        ));
    }

    let out = estimate_market_price(
        &target,
        &listings,
        &CurrencyRates::default(),
        &EstimatorParams::default(),
    );
    assert!(out.ok);
    assert!(
        (40.0..=60.0).contains(&out.fair_ex),
        "fair_ex={} escaped 40..=60",
        out.fair_ex
    );
    assert!(out.quick_sell_ex <= out.fair_ex && out.fair_ex <= out.patient_ex);
    assert_eq!(out.comp_count, 8);
    assert!(out.filtered_outliers >= 1);
    assert!(out.fixer_warning.is_some());
}

#[test]
fn stale_afk_lowball_cartel_is_flagged_and_filtered() {
    let target = sample_boots(30.0, 95.0, 80.0, 140.0);
    let mut listings = Vec::new();
    // 3 distinct cartel accounts (25% of 12) posting stale/AFK lowballs at 15-20 Ex
    listings.push(mk_listing(
        15.0,
        "fixer_1",
        false,
        true,
        0.5,
        target.clone(),
    ));
    listings.push(mk_listing(
        18.0,
        "fixer_2",
        false,
        false,
        4.0,
        target.clone(),
    ));
    listings.push(mk_listing(
        20.0,
        "fixer_3",
        false,
        true,
        6.0,
        target.clone(),
    ));
    // 9 legitimate listings at 80-110 Ex (mix of instant & online in-person)
    for (i, &p) in [80.0, 85.0, 90.0, 92.0, 95.0, 98.0, 102.0, 105.0, 110.0]
        .iter()
        .enumerate()
    {
        listings.push(mk_listing(
            p,
            &format!("seller_{i}"),
            i.is_multiple_of(2),
            false,
            1.5,
            target.clone(),
        ));
    }

    let out = estimate_market_price(
        &target,
        &listings,
        &CurrencyRates::default(),
        &EstimatorParams::default(),
    );
    assert!(out.ok);
    assert_eq!(out.comp_count, 9);
    assert_eq!(out.filtered_outliers, 3);
    assert!(
        out.fixer_warning
            .as_deref()
            .unwrap_or("")
            .contains("price-fixer")
    );
    assert!(
        (85.0..=105.0).contains(&out.fair_ex),
        "fair_ex={}",
        out.fair_ex
    );
    let rejected_fixers = out
        .comps
        .iter()
        .filter(|c| {
            c.rejected_reason
                .as_deref()
                .is_some_and(|r| r.contains("price-fixer"))
        })
        .count();
    assert_eq!(rejected_fixers, 3);
}

#[test]
fn troll_upper_outlier_is_rejected() {
    let target = sample_boots(30.0, 85.0, 70.0, 100.0);
    let mut listings = Vec::new();
    for (i, &p) in [45.0, 48.0, 50.0, 52.0, 55.0, 58.0, 60.0]
        .iter()
        .enumerate()
    {
        listings.push(mk_listing(
            p,
            &format!("p_{i}"),
            true,
            false,
            1.0,
            target.clone(),
        ));
    }
    // Troll listing at 999 Divines (99,900 Ex)
    listings.push(mk_listing(
        99_900.0,
        "troll_1",
        true,
        false,
        1.0,
        target.clone(),
    ));

    let out = estimate_market_price(
        &target,
        &listings,
        &CurrencyRates::default(),
        &EstimatorParams::default(),
    );
    assert!(out.ok);
    assert_eq!(out.comp_count, 7);
    assert_eq!(out.filtered_outliers, 1);
    assert!(
        out.fair_ex < 65.0 && out.patient_ex < 70.0,
        "fair={}",
        out.fair_ex
    );
}

#[test]
fn theil_sen_adjustment_is_monotonic_with_item_quality() {
    // Pool of 8 boots spanning low -> high quality and 30 -> 200 Ex
    let pool_specs = [
        (20.0, 40.0, 30.0, 50.0, 30.0),
        (20.0, 60.0, 45.0, 70.0, 42.0),
        (25.0, 70.0, 55.0, 90.0, 60.0),
        (25.0, 85.0, 70.0, 110.0, 80.0),
        (30.0, 95.0, 80.0, 130.0, 110.0),
        (30.0, 110.0, 95.0, 150.0, 140.0),
        (35.0, 115.0, 105.0, 175.0, 175.0),
        (35.0, 125.0, 120.0, 200.0, 220.0),
    ];
    let listings: Vec<MarketListing> = pool_specs
        .iter()
        .enumerate()
        .map(|(i, &(ms, life, res, es, price))| {
            mk_listing(
                price,
                &format!("s_{i}"),
                true,
                false,
                1.0,
                sample_boots(ms, life, res, es),
            )
        })
        .collect();

    let low_target = sample_boots(20.0, 45.0, 35.0, 60.0);
    let high_target = sample_boots(35.0, 120.0, 115.0, 190.0);
    assert!(high_target.quality_score() > low_target.quality_score() + 0.5);

    let est_low = estimate_market_price(
        &low_target,
        &listings,
        &CurrencyRates::default(),
        &EstimatorParams::default(),
    );
    let est_high = estimate_market_price(
        &high_target,
        &listings,
        &CurrencyRates::default(),
        &EstimatorParams::default(),
    );
    assert!(est_low.ok && est_high.ok);
    assert!(
        est_high.fair_ex > est_low.fair_ex * 1.4,
        "expected high target ({}) >> low target ({})",
        est_high.fair_ex,
        est_low.fair_ex
    );
}

#[test]
fn histogram_bucket_counts_sum_to_inlier_count() {
    let target = sample_boots(30.0, 90.0, 75.0, 120.0);
    let prices = [25.0, 32.0, 40.0, 45.0, 50.0, 58.0, 72.0, 95.0, 130.0, 180.0];
    let listings: Vec<MarketListing> = prices
        .iter()
        .enumerate()
        .map(|(i, &p)| {
            mk_listing(
                p,
                &format!("s_{i}"),
                !i.is_multiple_of(3),
                false,
                1.0,
                target.clone(),
            )
        })
        .collect();

    let out = estimate_market_price(
        &target,
        &listings,
        &CurrencyRates::default(),
        &EstimatorParams::default(),
    );
    assert!(out.ok);
    let total_hist: usize = out.histogram.iter().map(|b| b.count).sum();
    let inst_hist: usize = out.histogram.iter().map(|b| b.instant_count).sum();
    assert_eq!(total_hist, out.comp_count);
    assert_eq!(inst_hist, out.instant_count);
    assert_eq!(out.histogram.len(), 6);
}

#[test]
fn histogram_collapses_discrete_two_and_three_price_markets_without_empty_rows() {
    let make_inlier = |price_ex: f64, is_instant: bool| WeightedInlier {
        ln_price: price_ex.ln(),
        price_ex,
        weight: 1.0,
        evidence_mass: 1.0,
        ceiling_mass: 1.0,
        quality: 1.0,
        h_score: 0.0,
        sim_display: 0.9,
        is_instant,
        is_fresh_or_instant: is_instant,
        is_uncraftable: false,
    };

    // 2 collapsed price points: 1x 0.28 Ex + 19x 1.0 Ex -> 2 clean rows, 0 empty bars
    let mut two_price = vec![make_inlier(0.28, true)];
    for i in 0..19 {
        two_price.push(make_inlier(1.0, i < 18));
    }
    let h2 = build_price_histogram_inliers(&two_price, 345.0);
    assert_eq!(h2.len(), 2, "expected 2 discrete bars, got {:?}", h2);
    assert_eq!(h2[0].count, 1);
    assert_eq!(h2[0].instant_count, 1);
    assert_eq!(h2[1].count, 19);
    assert_eq!(h2[1].instant_count, 18);
    assert!(h2.iter().all(|b| b.count > 0));

    // 3 collapsed price points: 1 Ex, 2 Ex, 5 Ex -> 3 clean rows
    let three_price = vec![
        make_inlier(1.0, true),
        make_inlier(2.0, true),
        make_inlier(2.0, false),
        make_inlier(5.0, true),
    ];
    let h3 = build_price_histogram_inliers(&three_price, 345.0);
    assert_eq!(h3.len(), 3, "expected 3 discrete bars, got {:?}", h3);
    assert_eq!(h3.iter().map(|b| b.count).sum::<usize>(), 4);
    assert!(h3.iter().all(|b| b.count > 0));

    // Outlier-gapped spread: 1x 0.3 Ex + spread across 10..25 Ex -> zero dead empty wall
    let gapped: Vec<WeightedInlier> = [0.3, 10.0, 12.0, 15.0, 18.0, 20.0, 22.0, 25.0]
        .into_iter()
        .map(|p| make_inlier(p, true))
        .collect();
    let hg = build_price_histogram_inliers(&gapped, 345.0);
    assert_eq!(hg.iter().map(|b| b.count).sum::<usize>(), gapped.len());
    assert!(
        hg.iter().all(|b| b.count > 0),
        "gapped histogram should not show walls of 0 rows: {:?}",
        hg
    );
    assert!(hg.len() >= 4 && hg.len() <= 6, "got {:?}", hg);
}

#[test]
fn sellability_model_distinguishes_liquid_1ex_from_stale_dominated_floor_and_stale_high_tier() {
    let mk_inlier = |price_ex: f64, quality: f64, h_score: f64| WeightedInlier {
        ln_price: price_ex.ln(),
        price_ex,
        weight: 1.0,
        evidence_mass: 1.0,
        ceiling_mass: 1.0,
        quality,
        h_score,
        sim_display: 0.9,
        is_instant: true,
        is_fresh_or_instant: true,
        is_uncraftable: false,
    };
    let mk_comp = |price_ex: f64, age_hours: f64| ComparableListing {
        price_ex,
        is_instant: true,
        age_hours,
        similarity_pct: 95,
        ..Default::default()
    };
    let target_boots = sample_boots(0.0, 17.0, 15.0, 0.0);

    // 1. Fresh, competitive 1 Ex boots (not dominated, 2h old) -> liquid, WILL sell!
    let in_fresh: Vec<_> = (0..10).map(|_| mk_inlier(1.0, 0.45, 0.0)).collect();
    let co_fresh: Vec<_> = (0..10).map(|_| mk_comp(1.0, 2.0)).collect();
    let s_fresh = compute_sellability_metrics(
        &in_fresh,
        &co_fresh,
        &target_boots,
        0.0,
        0.45,
        false,
        1.0,
        1.1,
        80,
    )
    .expect("fresh sellability");
    assert!(
        s_fresh.sell_prob_24h > 0.90,
        "fresh 1Ex should sell fast: {:?}",
        s_fresh
    );
    assert!(!s_fresh.below_trade_friction);
    assert!((s_fresh.clear_price_ex - 1.0).abs() < 0.05);

    // 2. Saturated stale 1 Ex dump floor (Hale Studded Boots: 8d-12d unsold, 80% stronger
    //    comps at 1 Ex, 10,000 total matches) -> naturally unsellable below 1 Ex trade friction!
    let in_dead: Vec<_> = (0..20)
        .map(|i| {
            mk_inlier(
                1.0,
                if i < 16 { 0.85 } else { 0.15 },
                if i < 16 { 0.5 } else { 0.0 },
            )
        })
        .collect();
    let co_dead: Vec<_> = (0..20)
        .map(|i| mk_comp(1.0, if i < 5 { 48.0 } else { 240.0 }))
        .collect();
    let s_dead = compute_sellability_metrics(
        &in_dead,
        &co_dead,
        &target_boots,
        0.0,
        0.15,
        false,
        1.0,
        1.1,
        10_000,
    )
    .expect("dead floor sellability");
    assert!(
        s_dead.sell_prob_24h < 0.05,
        "dominated 10d floor should have tiny 24h odds: {:?}",
        s_dead
    );
    assert!(s_dead.dominating_share >= 0.75);
    assert!(
        s_dead.clear_price_ex < 0.60,
        "clearing price should fall well below 1 Ex: {:?}",
        s_dead
    );
    assert!(s_dead.below_trade_friction);

    // 3. Stale 20 Ex mid-tier item (7d unsold) -> actionable fast-clear steal price, NOT vendor!
    let in_mid: Vec<_> = (0..12).map(|_| mk_inlier(20.0, 1.1, 3.0)).collect();
    let co_mid: Vec<_> = (0..12).map(|_| mk_comp(20.0, 168.0)).collect();
    let s_mid = compute_sellability_metrics(
        &in_mid,
        &co_mid,
        &target_boots,
        3.0,
        1.1,
        false,
        20.0,
        24.0,
        120,
    )
    .expect("stale mid sellability");
    assert!(
        s_mid.sell_prob_24h < 0.15,
        "7d stale 20Ex should be slow: {:?}",
        s_mid
    );
    assert!(
        s_mid.clear_price_ex > 6.0 && s_mid.clear_price_ex < 15.0,
        "stale 20Ex should have a real steal price: {:?}",
        s_mid
    );
    assert!(!s_mid.below_trade_friction);

    // 4. Scale invariance at 10 Div (3450 Ex) with stronger 8d unsold comps -> discounts cleanly
    let in_hi: Vec<_> = (0..12).map(|_| mk_inlier(3450.0, 2.2, 8.6)).collect();
    let co_hi: Vec<_> = (0..12).map(|_| mk_comp(3450.0, 192.0)).collect();
    let s_hi = compute_sellability_metrics(
        &in_hi,
        &co_hi,
        &target_boots,
        8.0,
        1.5,
        false,
        3450.0,
        4000.0,
        120,
    )
    .expect("dominated 10div sellability");
    assert!(s_hi.sell_prob_24h < 0.05);
    assert!(s_hi.clear_price_ex < 2200.0 && s_hi.clear_price_ex > 500.0);
    assert!(!s_hi.below_trade_friction);
}

#[test]
fn feature_distance_ignores_irrelevant_category_stats() {
    let mut b1 = sample_boots(30.0, 90.0, 70.0, 120.0);
    let mut b2 = b1.clone();
    b1.pdps = 0.0;
    b2.pdps = 999.0; // irrelevant on boots!
    assert!(b1.feature_distance(&b2) < 1e-9);

    let r1 = ItemFeatures {
        category: "accessory.ring".to_string(),
        life: 90.0,
        total_ele_res: 80.0,
        armour: 0.0,
        ..Default::default()
    };
    let mut r2 = r1.clone();
    r2.armour = 1500.0; // irrelevant on rings!
    assert!(r1.feature_distance(&r2) < 1e-9);
}

#[test]
fn clipboard_and_trade_json_extract_matching_features() {
    let clip = "\
Item Class: Boots
Rarity: Rare
Storm Tread
Expert Silk Slippers
--------
Energy Shield: 145 (augmented)
--------
Item Level: 82
--------
30% increased Movement Speed
+92 to maximum Life
+35% to Fire Resistance
+40% to Cold Resistance
+19% to Chaos Resistance
";
    let trade_item = json!({
        "baseType": "Expert Silk Slippers",
        "ilvl": 82,
        "frameType": 2,
        "extended": { "category": "armour", "subcategories": ["boots"], "es": 145.0 },
        "properties": [
            { "name": "Energy Shield", "values": [["145", 1]] }
        ],
        "explicitMods": [
            "30% increased Movement Speed",
            "+92 to maximum Life",
            "+35% to Fire Resistance",
            "+40% to Cold Resistance",
            "+19% to Chaos Resistance"
        ]
    });

    let f_clip = ItemFeatures::from_clipboard(clip);
    let f_json = ItemFeatures::from_trade_json(&trade_item, "armour.boots");
    assert_eq!(f_clip.category, "armour.boots");
    assert_eq!(f_json.category, "armour.boots");
    assert!((f_clip.move_speed - 30.0).abs() < 1e-6);
    assert!((f_json.move_speed - 30.0).abs() < 1e-6);
    assert!((f_clip.life - 92.0).abs() < 1e-6);
    assert!((f_json.life - 92.0).abs() < 1e-6);
    assert!((f_clip.total_ele_res - 75.0).abs() < 1e-6);
    assert!((f_json.total_ele_res - 75.0).abs() < 1e-6);
    assert!((f_clip.chaos_res - 19.0).abs() < 1e-6);
    assert!((f_json.chaos_res - 19.0).abs() < 1e-6);
    assert!(f_clip.feature_distance(&f_json) < 1e-9);
}

#[test]
fn metric_knn_v051_json_parses_cleanly_and_is_compact() {
    assert!(
        METRIC_KNN_MODEL_JSON.len() < 65_536,
        "Embedded model JSON ({} bytes) exceeded 64 KB ceiling",
        METRIC_KNN_MODEL_JSON.len()
    );
    let model = learned_metric_model().expect("metric_knn_v051.json must parse cleanly");
    assert!(model.ref_divine_ex > 10.0 && model.ref_divine_ex.is_finite());
    let fitted_count = model.categories.iter().flatten().count();
    assert!(
        fitted_count >= 25,
        "Expected >=25 fitted categories, got {fitted_count}"
    );
    assert!(
        model.global.metric_norm.iter().copied().sum::<f64>() > 0.0
            && model.global.sigma_res > 0.15
    );
    for (idx, cm) in model
        .categories
        .iter()
        .enumerate()
        .filter_map(|(i, m)| m.as_ref().map(|cm| (i, cm)))
    {
        assert!(
            cm.intercept.is_finite()
                && cm.sigma_res > 0.15
                && cm.metric_norm.iter().copied().sum::<f64>() > 0.0,
            "Invalid category model at index {idx}"
        );
        assert!(cm.beta_raw.iter().all(|v| v.is_finite()));
        assert!(cm.metric_norm.iter().all(|v| v.is_finite() && *v >= 0.0));
    }
    // Verify quarterstaff normalizes cleanly to weapon.warstaff
    let qstaff = model.category_model("weapon.quarterstaff");
    let wstaff = model.category_model("weapon.warstaff");
    assert!((qstaff.intercept - wstaff.intercept).abs() < 1e-12);
}

#[test]
fn nonlinear_feature_vector_matches_python_parity() {
    let sample = ItemFeatures {
        category: "armour.boots".to_string(),
        base_type: "Expert Silk Slippers".to_string(),
        ilvl: 82,
        corrupted: false,
        sockets: 2,
        armour: 0.0,
        evasion: 180.0,
        es: 145.0,
        life: 92.0,
        mana: 45.0,
        total_ele_res: 85.0,
        chaos_res: 22.0,
        move_speed: 30.0,
        total_attrs: 34.0,
        rarity_pct: 18.0,
        open_affixes: 1.0,
        ..Default::default()
    };
    let got = sample.nonlinear_features();
    // Exact 46-dim reference vector produced by `tests/train_pricing_model.py --print-parity-sample`
    let expected: [f64; N_NONLINEAR_FEATS] = [
        0.85,
        1.0,
        2.0,
        1.0,
        0.0,
        0.0,
        0.0,
        5.198497031266,
        4.983606621708,
        0.0,
        0.0,
        0.92,
        3.828641396489,
        0.944444444444,
        0.733333333333,
        1.0,
        0.0,
        0.0,
        0.0,
        0.68,
        0.6,
        1.0,
        0.0,
        0.0,
        0.0,
        0.0,
        0.225,
        0.483333333333,
        1.082352941176,
        0.944444444444,
        0.968421052632,
        0.88,
        0.968421052632,
        0.793725490196,
        0.536842105263,
        0.0,
        0.0,
        0.0,
        0.0,
        0.0,
        0.0,
        0.0,
        0.0,
        1.84484329806,
        2.0,
        2.170403880071,
    ];
    for k in 0..N_NONLINEAR_FEATS {
        assert!(
            (got[k] - expected[k]).abs() < 1e-10,
            "Feature mismatch at index {k}: rust={} vs python={}",
            got[k],
            expected[k]
        );
    }
}

#[test]
fn adversarial_attacks_a_b_c_d_are_crushed() {
    let model = learned_metric_model().expect("learned model must be embedded");
    let cm = model.category_model("armour.boots");
    let target = sample_boots(30.0, 92.0, 80.0, 140.0);
    let rates = CurrencyRates {
        divine_ex: model.ref_divine_ex,
        chaos_ex: 10.8,
    };
    let params = EstimatorParams::default();

    // Build 16 legitimate real-market-style comps anchored around the learned Huber curve
    // so `sl_h <= sl_q`, verifying the Learned-Huber-Metric-kNN path itself is exercised!
    let h_target = cm.score(&target.nonlinear_features());
    let specs = [
        (25.0, 70.0, 60.0, 90.0, -0.22),
        (25.0, 85.0, 75.0, 110.0, -0.14),
        (30.0, 75.0, 65.0, 100.0, -0.09),
        (30.0, 80.0, 70.0, 115.0, -0.05),
        (30.0, 88.0, 76.0, 125.0, -0.02),
        (30.0, 90.0, 78.0, 130.0, 0.01),
        (30.0, 92.0, 80.0, 140.0, 0.04),
        (30.0, 95.0, 82.0, 145.0, 0.06),
        (30.0, 98.0, 86.0, 150.0, -0.03),
        (30.0, 102.0, 90.0, 155.0, 0.08),
        (30.0, 105.0, 92.0, 165.0, 0.11),
        (35.0, 82.0, 72.0, 120.0, -0.06),
        (35.0, 92.0, 84.0, 140.0, 0.05),
        (35.0, 100.0, 95.0, 160.0, 0.12),
        (35.0, 110.0, 100.0, 175.0, 0.15),
        (35.0, 115.0, 105.0, 185.0, 0.18),
    ];
    let clean: Vec<MarketListing> = specs
        .iter()
        .enumerate()
        .map(|(i, &(ms, life, res, es, eps))| {
            let f = sample_boots(ms, life, res, es);
            let h_c = cm.score(&f.nonlinear_features());
            let p = (h_c + eps).clamp(0.5, 10.0).exp().max(20.0);
            mk_listing(
                p,
                &format!("clean_{i}"),
                i % 3 != 0,
                false,
                1.0 + (i as f64) * 0.2,
                f,
            )
        })
        .collect();
    // Verify clean pool's learned residual spread beats quality-score spread (stays in learned kNN!)
    let logs: Vec<f64> = clean.iter().map(|c| c.price_ex.ln()).collect();
    let rh: Vec<f64> = clean
        .iter()
        .map(|c| c.price_ex.ln() - (cm.score(&c.features.nonlinear_features()) - h_target))
        .collect();
    let qs: Vec<f64> = clean.iter().map(|c| c.features.quality_score()).collect();
    let bq = two_step_core_theil_sen_slope(&logs, &qs, 2.5, 0.75);
    let rq: Vec<f64> = logs
        .iter()
        .zip(qs.iter())
        .map(|(&y, &q)| y - bq * (q - target.quality_score()).clamp(-1.25, 1.25))
        .collect();
    let (_, _, sl_h, _) = robust_half_mads(&rh, 0.14);
    let (_, _, sl_q, _) = robust_half_mads(&rq, 0.14);
    assert!(
        !(bq > 0.20 && sl_q < 0.72 * sl_h && sl_q < (0.45 * cm.sigma_res).min(0.88)),
        "test must stay on Learned-Huber-Metric-kNN path (sl_h={sl_h:.3}, sl_q={sl_q:.3})"
    );

    let base_est = estimate_market_price(&target, &clean, &rates, &params);
    assert!(base_est.ok);

    // Attack A: Bot Swarm (1 bot spamming 10 In-Person listings @ 0.10x)
    let mut atk_a = clean.clone();
    for _ in 0..10 {
        atk_a.push(mk_listing(
            (base_est.fair_ex * 0.10).max(0.5),
            "bot_swarm",
            false,
            false,
            3.0,
            target.clone(),
        ));
    }
    let est_a = estimate_market_price(&target, &atk_a, &rates, &params);
    let shift_a = (est_a.fair_ex - base_est.fair_ex).abs() / base_est.fair_ex * 100.0;
    assert!(shift_a < 2.0, "Attack A shift too high: {shift_a:.2}%");

    // Attack B: Coordinated 25% AFK/stale cartel (5 accounts @ 0.25x)
    let mut atk_b = clean.clone();
    for k in 0..5 {
        atk_b.push(mk_listing(
            (base_est.fair_ex * 0.25).max(0.5),
            &format!("cartel_{k}"),
            false,
            k % 2 == 0,
            4.0,
            target.clone(),
        ));
    }
    let est_b = estimate_market_price(&target, &atk_b, &rates, &params);
    let shift_b = (est_b.fair_ex - base_est.fair_ex).abs() / base_est.fair_ex * 100.0;
    assert!(shift_b < 2.0, "Attack B shift too high: {shift_b:.2}%");

    // Attack C: Fresh cloned-feature Instant snipe @ 0.30x
    let mut atk_c = clean.clone();
    atk_c.push(mk_listing(
        (base_est.fair_ex * 0.30).max(0.5),
        "fresh_snipe",
        true,
        false,
        0.05,
        target.clone(),
    ));
    let est_c = estimate_market_price(&target, &atk_c, &rates, &params);
    let shift_c = (est_c.fair_ex - base_est.fair_ex).abs() / base_est.fair_ex * 100.0;
    assert!(shift_c < 8.0, "Attack C shift too high: {shift_c:.2}%");

    // Attack D: 25% Upper Troll Dump Tab (5 accounts @ 20x–45x)
    let mut atk_d = clean.clone();
    for (k, mult) in [20.0, 25.0, 30.0, 40.0, 45.0].iter().enumerate() {
        atk_d.push(mk_listing(
            base_est.fair_ex * mult,
            &format!("troll_{k}"),
            k % 2 == 0,
            false,
            5.0,
            target.clone(),
        ));
    }
    let est_d = estimate_market_price(&target, &atk_d, &rates, &params);
    let shift_d = (est_d.fair_ex - base_est.fair_ex).abs() / base_est.fair_ex * 100.0;
    assert!(shift_d < 3.0, "Attack D shift too high: {shift_d:.2}%");
}

#[test]
fn uniform_2x_live_market_inflation_tracks_at_least_70_percent() {
    let target = sample_boots(30.0, 90.0, 75.0, 120.0);
    let rates = CurrencyRates {
        divine_ex: 297.1,
        chaos_ex: 10.8,
    };
    let params = EstimatorParams::default();

    // Moderate-spread real-regime live pool (240..490 Ex) uniformly doubled to 480..980 Ex
    let prices = [240.0, 270.0, 300.0, 330.0, 360.0, 395.0, 435.0, 490.0];
    let pool_1x: Vec<MarketListing> = prices
        .iter()
        .enumerate()
        .map(|(i, &p)| mk_listing(p, &format!("s_{i}"), true, false, 1.0, target.clone()))
        .collect();
    let pool_2x: Vec<MarketListing> = prices
        .iter()
        .enumerate()
        .map(|(i, &p)| mk_listing(p * 2.0, &format!("s_{i}"), true, false, 1.0, target.clone()))
        .collect();

    let est_1x = estimate_market_price(&target, &pool_1x, &rates, &params);
    let est_2x = estimate_market_price(&target, &pool_2x, &rates, &params);
    assert!(est_1x.ok && est_2x.ok);

    let log_track = (est_2x.fair_ex.ln() - est_1x.fair_ex.ln()) / 2.0f64.ln();
    assert!(
        log_track >= 0.70,
        "Uniform 2x live inflation tracking ({:.1}%) fell below 70%: 1x={:.1}ex -> 2x={:.1}ex",
        log_track * 100.0,
        est_1x.fair_ex,
        est_2x.fair_ex
    );

    // Cross-league Divine-rate normalization check:
    // 1) Stale AFK non-instant single comp (lam=0.0) scales cleanly 4x with divine_ex
    let single_stale = vec![mk_listing(
        100.0,
        "only_stale",
        false,
        true,
        12.0,
        target.clone(),
    )];
    let rates_early = CurrencyRates {
        divine_ex: 75.0,
        chaos_ex: 3.0,
    };
    let rates_late = CurrencyRates {
        divine_ex: 300.0,
        chaos_ex: 12.0,
    };
    let est_early_stale = estimate_market_price(&target, &single_stale, &rates_early, &params);
    let est_late_stale = estimate_market_price(&target, &single_stale, &rates_late, &params);
    assert!(
        est_late_stale.fair_ex > est_early_stale.fair_ex * 3.5,
        "Cross-league Divine normalization failed: early={:.1}ex vs late={:.1}ex",
        est_early_stale.fair_ex,
        est_late_stale.fair_ex
    );

    // 2) Fresh Instant single comp blends lam=0.60 toward the live listing (doesn't discard it!)
    let single_fresh_hi = vec![mk_listing(
        500.0,
        "only_inst",
        true,
        false,
        0.5,
        target.clone(),
    )];
    let est_fresh = estimate_market_price(&target, &single_fresh_hi, &rates_early, &params);
    assert!(
        est_fresh.fair_ex > est_early_stale.fair_ex * 1.5,
        "1-comp fresh instant should blend toward 500ex (got {:.1} vs prior {:.1})",
        est_fresh.fair_ex,
        est_early_stale.fair_ex
    );
}

#[test]
fn stage1_in_person_bait_is_never_promoted_to_instant() {
    let target = sample_boots(30.0, 90.0, 75.0, 120.0);
    let mut listings = Vec::new();
    // Manipulator posts 9 fake In-Person bait listings at 5 Ex + 1 real Instant Buyout at 100 Ex.
    // Stage 1 MUST pick the 100 Ex Instant Buyout as their representative, NEVER 5 Ex marked instant!
    for _ in 0..9 {
        listings.push(mk_listing(
            5.0,
            "hybrid_fixer",
            false,
            false,
            3.0,
            target.clone(),
        ));
    }
    listings.push(mk_listing(
        100.0,
        "hybrid_fixer",
        true,
        false,
        1.0,
        target.clone(),
    ));
    for i in 0..6 {
        listings.push(mk_listing(
            95.0 + (i as f64) * 3.0,
            &format!("honest_{i}"),
            true,
            false,
            1.0,
            target.clone(),
        ));
    }

    let out = estimate_market_price(
        &target,
        &listings,
        &CurrencyRates::default(),
        &EstimatorParams::default(),
    );
    assert!(out.ok);
    let rep = out
        .comps
        .iter()
        .find(|c| c.seller_hash == "hybrid_fixer")
        .expect("hybrid_fixer rep");
    assert!(rep.is_instant);
    assert!(
        (rep.price_ex - 100.0).abs() < 1e-6,
        "bait price {} must never be promoted to instant",
        rep.price_ex
    );
    assert!(
        (85.0..=115.0).contains(&out.fair_ex),
        "fair={}",
        out.fair_ex
    );
}

#[test]
fn stage4_pigeonhole_cap_preserves_weights_for_n_4_to_7() {
    let target = sample_boots(30.0, 90.0, 75.0, 120.0);
    let rates = CurrencyRates::default();
    let params = EstimatorParams::default();
    for n in 4..=7usize {
        let mut listings = Vec::with_capacity(n);
        // 1 fresh Instant Buyout at 175 Ex (comfortably inside Stage 3 Half-MAD inlier band)
        // + (n-1) stale AFK In-Person listings at 222..232 Ex
        listings.push(mk_listing(
            175.0,
            "inst_0",
            true,
            false,
            0.2,
            target.clone(),
        ));
        for i in 1..n {
            listings.push(mk_listing(
                220.0 + (i as f64) * 2.0,
                &format!("afk_{i}"),
                false,
                true,
                48.0,
                target.clone(),
            ));
        }
        let out = estimate_market_price(&target, &listings, &rates, &params);
        assert!(out.ok && out.fair_ex.is_finite());
        assert_eq!(out.comp_count, n, "n={n}: all comps must survive Stage 3");
        // Under the old pigeonhole bug (cap_frac < 1/n), all weights collapsed to uniform
        // 1/n so Q25 on n=5..7 stayed stuck at >= 222 Ex. With pigeonhole-safe cap
        // (1.6/n <= 0.45), the fresh Instant comp retains higher weight, pulling quick_sell down.
        assert!(
            out.quick_sell_ex < 215.0,
            "n={n}: quick_sell={} failed to reflect fresh instant weight",
            out.quick_sell_ex
        );
    }
}

#[test]
fn unique_item_bypasses_rare_prior_shrinkage() {
    let clip = "\
Item Class: Belts
Rarity: Unique
Headhunter
Heavy Belt
--------
Item Level: 82
--------
+45 to Strength
+55 to Dexterity
+60 to maximum Life
";
    let target = ItemFeatures::from_clipboard(clip);
    assert!(target.is_unique);
    assert_eq!(target.category, "accessory.belt");

    let trade_unique = json!({
        "baseType": "Heavy Belt",
        "rarity": "Unique",
        "frameType": 3,
        "ilvl": 82,
        "extended": { "category": "accessory", "subcategories": ["belt"] },
        "explicitMods": ["+45 to Strength", "+60 to maximum Life"]
    });
    assert!(ItemFeatures::from_trade_json(&trade_unique, "accessory.belt").is_unique);

    // Even with 1–3 live comps at 12,000 Ex, Unique MUST NOT be pulled toward Rare belt prior (~5 Ex)!
    let one_comp = vec![mk_listing(12_000.0, "u1", true, false, 0.5, target.clone())];
    let est1 = estimate_market_price(
        &target,
        &one_comp,
        &CurrencyRates {
            divine_ex: 297.1,
            chaos_ex: 10.8,
        },
        &EstimatorParams::default(),
    );
    assert!(est1.ok);
    assert!(
        (11_500.0..=12_500.0).contains(&est1.fair_ex),
        "Unique 1-comp was pulled by Rare prior: fair={}",
        est1.fair_ex
    );

    let three_comps = vec![
        mk_listing(11_000.0, "u1", true, false, 0.5, target.clone()),
        mk_listing(12_000.0, "u2", true, false, 0.5, target.clone()),
        mk_listing(13_000.0, "u3", true, false, 0.5, target.clone()),
    ];
    let est3 = estimate_market_price(
        &target,
        &three_comps,
        &CurrencyRates {
            divine_ex: 297.1,
            chaos_ex: 10.8,
        },
        &EstimatorParams::default(),
    );
    assert!(est3.ok);
    assert!(
        (11_000.0..=13_000.0).contains(&est3.fair_ex),
        "Unique 3-comp was pulled by Rare prior: fair={}",
        est3.fair_ex
    );
}

#[test]
fn clean_mod_line_and_feature_parser_handle_fixed_annotations_dual_res_and_exclusions() {
    assert_eq!(
        clean_mod_line("+3(3) to Level of all Spell Skills"),
        "+3 to Level of all Spell Skills"
    );
    assert_eq!(
        clean_mod_line("35(35)% increased Movement Speed (implicit)"),
        "35% increased Movement Speed"
    );

    let amulet_clip = "\
Item Class: Amulets
Rarity: Rare
Arcane Talisman
Solar Amulet
--------
Item Level: 82
--------
+3(3) to Level of all Spell Skills
+42 to maximum Energy Shield
12% increased Skill Speed
45% increased Critical Spell Chance
+18% to Fire and Chaos Resistances
Minions have 20% increased Movement Speed
Allies in your Presence have +30% to Fire Resistance
-10 to maximum Life
";
    let f = ItemFeatures::from_clipboard(amulet_clip);
    assert!(!f.is_unique);
    assert!((f.plus_skills - 3.0).abs() < 1e-6);
    assert!((f.es - 42.0).abs() < 1e-6, "amulet flat es={}", f.es);
    assert!((f.attack_cast_speed - 12.0).abs() < 1e-6);
    assert!((f.crit - 45.0).abs() < 1e-6);
    assert!(
        (f.total_ele_res - 18.0).abs() < 1e-6,
        "ele_res={}",
        f.total_ele_res
    );
    assert!(
        (f.chaos_res - 18.0).abs() < 1e-6,
        "chaos_res={}",
        f.chaos_res
    );
    assert!(
        (f.move_speed - 0.0).abs() < 1e-6,
        "minion MS must be ignored"
    );
    assert!((f.life - 0.0).abs() < 1e-6, "downside life clamped to 0");

    // NaN age_hours must never poison estimate_market_price
    let nan_listing = vec![
        mk_listing(50.0, "s1", true, false, f64::NAN, f.clone()),
        mk_listing(60.0, "s2", true, false, f64::INFINITY, f.clone()),
    ];
    let out = estimate_market_price(
        &f,
        &nan_listing,
        &CurrencyRates::default(),
        &EstimatorParams::default(),
    );
    assert!(out.ok && out.fair_ex.is_finite() && out.fair_ex > 0.0);
}

#[test]
fn poe2_bracket_markup_in_trade_json_extracts_all_stats() {
    let trade_item = json!({
        "baseType": "Expert Brigand Mace",
        "ilvl": 82,
        "frameType": 2,
        "extended": { "category": "weapon", "subcategories": ["onemace"] },
        "properties": [
            { "name": "[Physical] Damage", "values": [["120-200", 1]] },
            { "name": "[ElementalDamage|Elemental] Damage", "values": [["40-80", 4]] },
            { "name": "Attacks per Second", "values": [["1.50", 1]] }
        ],
        "explicitMods": [
            { "description": "+3 to Level of all [Melee|Melee] Skills" },
            { "description": "+36% to [Resistances|Fire Resistance]" },
            { "description": "+28 to [Intelligence|Intelligence]" },
            { "description": "18% increased [ItemRarity|Rarity of Items] found" }
        ]
    });
    let f = ItemFeatures::from_trade_json(&trade_item, "weapon.onemace");
    assert!((f.pdps - 240.0).abs() < 1e-6, "pdps={}", f.pdps);
    assert!((f.edps - 90.0).abs() < 1e-6, "edps={}", f.edps);
    assert!(
        (f.plus_skills - 3.0).abs() < 1e-6,
        "skills={}",
        f.plus_skills
    );
    assert!(
        (f.total_ele_res - 36.0).abs() < 1e-6,
        "res={}",
        f.total_ele_res
    );
    assert!(
        (f.total_attrs - 28.0).abs() < 1e-6,
        "attrs={}",
        f.total_attrs
    );
    assert!(
        (f.rarity_pct - 18.0).abs() < 1e-6,
        "rarity={}",
        f.rarity_pct
    );
}

#[test]
fn format_price_ex_switches_at_exact_div_rate_and_clipboard_parses_sockets_mirrored_sanctified() {
    assert_eq!(format_price_ex(96.0, 100.0), "96 Ex");
    assert_eq!(format_price_ex(99.0, 100.0), "99 Ex");
    assert_eq!(format_price_ex(100.0, 100.0), "1 Div");

    let clip_sa_j = "\
Item Class: Body Armours
Rarity: Rare
Mirror Plate
Expert Vaal Cuirass
--------
Armour: 620
--------
Sockets: S A J
--------
Item Level: 82
--------
+100 to maximum Life
--------
Mirrored
";
    let f1 = ItemFeatures::from_clipboard(clip_sa_j);
    assert_eq!(f1.sockets, 2, "must count S and A tokens while ignoring J");
    assert!(!f1.corrupted, "Mirrored must NOT set corrupted=true");
    assert!(f1.mirrored, "Mirrored must set mirrored=true");
    assert!(!f1.sanctified);
    assert!(f1.is_uncraftable(), "Mirrored must be uncraftable");
    assert!((f1.nonlinear_features()[23] - 1.0).abs() < 1e-12);

    let clip_jewels_only = "\
Item Class: Belts
Rarity: Unique
Darkness Enthroned
Fine Belt
--------
Sockets: J J
--------
Item Level: 80
--------
50% increased effect of Socketed Items
--------
Sanctified
";
    let f2 = ItemFeatures::from_clipboard(clip_jewels_only);
    assert_eq!(f2.sockets, 0, "jewel-only J sockets must not be counted");
    assert!(!f2.corrupted, "Sanctified must NOT set corrupted=true");
    assert!(f2.sanctified, "Sanctified must set sanctified=true");
    assert!(!f2.mirrored);
    assert!(f2.is_uncraftable(), "Sanctified must be uncraftable");
    assert!((f2.nonlinear_features()[23] - 1.0).abs() < 1e-12);
}

#[test]
fn trade_json_and_clipboard_parity_for_uncraftable_jewel_sockets_and_bonded_mods() {
    // 1. Bonded: and Grants Skill: lines must never inflate life or reduce open_affixes
    let bonded_clip = "\
Item Class: Body Armours
Rarity: Rare
Bonded Vest
Expert Hexer's Robe
--------
Energy Shield: 200
--------
Item Level: 82
--------
Bonded: +40 to maximum Life
[Grants|Grants] Skill: Level 12 Blink
+90 to maximum Life
--------
Twice Corrupted
";
    let f_clip = ItemFeatures::from_clipboard(bonded_clip);
    assert!(
        (f_clip.life - 90.0).abs() < 1e-6,
        "Bonded life must be skipped, got {}",
        f_clip.life
    );
    assert_eq!(
        f_clip.open_affixes, 5.0,
        "Bonded & Grants Skill must not consume explicit affix count"
    );
    assert!(f_clip.corrupted);
    assert!(!f_clip.mirrored && !f_clip.sanctified);
    assert!(f_clip.is_uncraftable());

    // 2. Trade2 JSON doubleCorrupted + Bonded/Grants Skill + jewel socket exclusion
    let trade_double_corr = json!({
        "baseType": "Expert Hexer's Robe",
        "ilvl": 82,
        "frameType": 2,
        "doubleCorrupted": true,
        "sockets": [
            { "group": 0, "type": "rune", "attr": "S" },
            { "group": 1, "type": "jewel", "attr": "J", "sColour": "J" },
            { "group": 2, "attr": "J" },
            { "group": 3, "sColour": "J" },
            { "group": 4, "attr": "A", "sColour": "A" }
        ],
        "extended": { "category": "armour", "subcategories": ["chest"], "es": 200.0 },
        "explicitMods": [
            "Bonded: +40 to maximum Life",
            "Grants Skill: Level 12 Blink",
            "+90 to maximum Life"
        ]
    });
    let f_json = ItemFeatures::from_trade_json(&trade_double_corr, "armour.chest");
    assert!(f_json.corrupted, "doubleCorrupted must set corrupted=true");
    assert!(f_json.is_uncraftable());
    assert_eq!(
        f_json.sockets, 2,
        "jewel sockets (type/attr/sColour) must be excluded"
    );
    assert!(
        (f_json.life - 90.0).abs() < 1e-6,
        "Bonded life must be skipped in trade JSON"
    );
    assert_eq!(f_json.open_affixes, 5.0);

    // 3. Trade2 JSON duplicated/mirrored and sanctified parity with clipboard
    let trade_mirrored = json!({
        "baseType": "Expert Vaal Cuirass",
        "ilvl": 82,
        "frameType": 2,
        "duplicated": true,
        "extended": { "category": "armour", "subcategories": ["chest"], "ar": 620.0 },
        "sockets": [{ "type": "rune" }, { "attr": "A" }, { "type": "jewel" }],
        "explicitMods": ["+100 to maximum Life"]
    });
    let f_tm = ItemFeatures::from_trade_json(&trade_mirrored, "armour.chest");
    assert!(!f_tm.corrupted && f_tm.mirrored && f_tm.is_uncraftable());
    assert_eq!(f_tm.sockets, 2);
    assert!((f_tm.nonlinear_features()[23] - 1.0).abs() < 1e-12);

    let trade_sanctified = json!({
        "baseType": "Expert Vaal Cuirass",
        "ilvl": 82,
        "frameType": 2,
        "sanctified": true,
        "extended": { "category": "armour", "subcategories": ["chest"], "ar": 620.0 },
        "sockets": [{ "type": "rune" }, { "attr": "A" }],
        "explicitMods": ["+100 to maximum Life"]
    });
    let f_ts = ItemFeatures::from_trade_json(&trade_sanctified, "armour.chest");
    assert!(!f_ts.corrupted && f_ts.sanctified && f_ts.is_uncraftable());
    assert!((f_ts.nonlinear_features()[23] - 1.0).abs() < 1e-12);

    // Distance between mirrored and sanctified (both uncraftable) vs craftable
    let mut f_craftable = f_tm.clone();
    f_craftable.mirrored = false;
    assert!(f_tm.feature_distance(&f_ts) < 1e-9);
    assert!(f_tm.feature_distance(&f_craftable) > 0.1);
}

#[test]
fn item_features_parity_block_evasion_ci_foil_unique_sockets_open_affixes_and_unscalable() {
    // 1. Case-insensitive "Block Chance" / "Chance to Block" and "Evasion" / "Evasion Rating"
    let shield_clip = "\
Item Class: Shields
Rarity: Rare
Aegis Wall
Expert Tower Shield
--------
Block Chance: 27%
Evasion: 310 (augmented)
--------
Item Level: 81
--------
+80 to maximum Life
";
    let f_shield_clip = ItemFeatures::from_clipboard(shield_clip);
    assert!(
        (f_shield_clip.block - 27.0).abs() < 1e-6,
        "block={}",
        f_shield_clip.block
    );
    assert!(
        (f_shield_clip.evasion - 310.0).abs() < 1e-6,
        "ev={}",
        f_shield_clip.evasion
    );

    let shield_json = json!({
        "baseType": "Expert Tower Shield",
        "ilvl": 81,
        "frameType": 2,
        "extended": { "category": "armour", "subcategories": ["shield"] },
        "properties": [
            { "name": "Block Chance", "values": [["27%", 0]] },
            { "name": "Evasion", "values": [["310", 1]] }
        ],
        "explicitMods": ["+80 to maximum Life"]
    });
    let f_shield_json = ItemFeatures::from_trade_json(&shield_json, "armour.shield");
    assert!(
        (f_shield_json.block - 27.0).abs() < 1e-6,
        "json block={}",
        f_shield_json.block
    );
    assert!(
        (f_shield_json.evasion - 310.0).abs() < 1e-6,
        "json ev={}",
        f_shield_json.evasion
    );

    // 2. Foil/Relic Unique (`frameType == 9`) maps to `is_unique = true`, `open_affixes = 0.0`
    let foil_unique = json!({
        "baseType": "Heavy Belt",
        "ilvl": 82,
        "frameType": 9,
        "extended": { "category": "accessory", "subcategories": ["belt"] },
        "explicitMods": ["+50 to Strength"]
    });
    let f_foil = ItemFeatures::from_trade_json(&foil_unique, "accessory.belt");
    assert!(
        f_foil.is_unique,
        "frameType=9 Foil/Relic Unique must set is_unique=true"
    );
    assert_eq!(f_foil.open_affixes, 0.0);

    // 3. Unique clipboard `Sockets: S S` section (zero digits!) must NOT be skipped as flavor text
    let unique_sockets_clip = "\
Item Class: Body Armours
Rarity: Unique
Temporalis
Silk Robe
--------
Energy Shield: 350
--------
Sockets: S S
--------
Item Level: 82
--------
+40% to all Elemental Resistances
--------
Time bends to those who dare command it.
";
    let f_uniq = ItemFeatures::from_clipboard(unique_sockets_clip);
    assert!(f_uniq.is_unique);
    assert_eq!(
        f_uniq.sockets, 2,
        "Unique Sockets: S S section must not be skipped by flavor-text filter"
    );

    // 4. `from_trade_json` `open_affixes` parity:
    //    a) `identified: false` -> 0.0
    let unid_rare_json = json!({
        "baseType": "Expert Silk Slippers",
        "ilvl": 82,
        "frameType": 2,
        "identified": false,
        "extended": { "category": "armour", "subcategories": ["boots"] }
    });
    assert_eq!(
        ItemFeatures::from_trade_json(&unid_rare_json, "armour.boots").open_affixes,
        0.0
    );

    //    b) `explicit_count == 0` -> 0.0
    let zero_mods_json = json!({
        "baseType": "Expert Silk Slippers",
        "ilvl": 82,
        "frameType": 2,
        "identified": true,
        "extended": { "category": "armour", "subcategories": ["boots"] },
        "explicitMods": []
    });
    assert_eq!(
        ItemFeatures::from_trade_json(&zero_mods_json, "armour.boots").open_affixes,
        0.0
    );

    //    c) Prefer `extended.prefixes + extended.suffixes` when both present (even with hybrid lines)
    let hybrid_rare_json = json!({
        "baseType": "Expert Silk Slippers",
        "ilvl": 82,
        "frameType": 2,
        "identified": true,
        "extended": {
            "category": "armour",
            "subcategories": ["boots"],
            "prefixes": 3,
            "suffixes": 3
        },
        "explicitMods": [
            "30% increased Movement Speed",
            "+90 to maximum Life",
            "+35% to Fire Resistance",
            "+35% to Cold Resistance",
            "+20% to Chaos Resistance"
        ]
    });
    assert_eq!(
        ItemFeatures::from_trade_json(&hybrid_rare_json, "armour.boots").open_affixes,
        0.0,
        "must prefer extended.prefixes + extended.suffixes (3+3=6 -> 0 open) over 5 lines"
    );

    let partial_rare_json = json!({
        "baseType": "Expert Silk Slippers",
        "ilvl": 82,
        "frameType": 2,
        "identified": true,
        "extended": {
            "category": "armour",
            "subcategories": ["boots"],
            "prefixes": 2,
            "suffixes": 1
        },
        "explicitMods": [
            "30% increased Movement Speed",
            "+90 to maximum Life",
            "+35% to Fire Resistance",
            "+15 to maximum Mana"
        ]
    });
    assert_eq!(
        ItemFeatures::from_trade_json(&partial_rare_json, "armour.boots").open_affixes,
        3.0,
        "must compute 6 - (2+1) = 3 open affixes from extended.prefixes + suffixes"
    );

    // 5. `clean_mod_line` strips `(unscalable)` so Alt+Ctrl+C mods resolve cleanly
    assert_eq!(
        clean_mod_line("+3(3) to Level of all Minion Skills (unscalable)"),
        "+3 to Level of all Minion Skills"
    );
    assert_eq!(
        clean_mod_line("+2 to Level of all Projectile Skills (Unscalable) (fractured)"),
        "+2 to Level of all Projectile Skills"
    );
}

#[test]
fn clean_mod_line_handles_multibyte_utf8_without_panicking() {
    // Multi-byte UTF-8 where `s.len() - tag.len()` lands mid-character (e.g. inside `ü` for `(rune)`).
    assert_eq!(clean_mod_line("Erhöhte Rüstung"), "Erhöhte Rüstung");
    assert_eq!(
        clean_mod_line("Erhöhte Rüstung (implicit)"),
        "Erhöhte Rüstung"
    );
    assert_eq!(clean_mod_line("Erhöhte Rüstung (RUNE)"), "Erhöhte Rüstung");
    assert_eq!(clean_mod_line("Übungss"), "Übungss");
    assert_eq!(
        clean_mod_line("15% erhöhte Bewegungsgeschwindigkeit (10-15) (fractured)"),
        "15% erhöhte Bewegungsgeschwindigkeit"
    );
    assert_eq!(
        clean_mod_line("日本語のモッド (unscalable) (enchant)"),
        "日本語のモッド"
    );

    let german_clip = "\
Item Class: Body Armours
Rarity: Rare
Sturmrüstung
Expert Hexer's Robe
--------
Armour: 420
--------
Item Level: 80
--------
Erhöhte Rüstung
+85 to maximum Life
";
    let feat = ItemFeatures::from_clipboard(german_clip);
    assert_eq!(feat.armour, 420.0);
    assert_eq!(feat.life, 85.0);
}

#[test]
fn estimate_offline_price_orders_bands_preserves_divine_equivariance_and_guards_categories() {
    let boots_good = ItemFeatures::from_clipboard(
        "\
Item Class: Boots
Rarity: Rare
Storm Stride
Expert Silk Slippers
--------
Energy Shield: 210 (augmented)
--------
Item Level: 82
--------
35% increased Movement Speed
+110 to maximum Life
+42% to Fire Resistance
+38% to Cold Resistance
+25% to Chaos Resistance
",
    );
    let boots_weak = ItemFeatures::from_clipboard(
        "\
Item Class: Boots
Rarity: Rare
Mud Treads
Straw Sandals
--------
Energy Shield: 12
--------
Item Level: 12
--------
+12 to maximum Life
",
    );

    let r100 = CurrencyRates {
        divine_ex: 100.0,
        chaos_ex: 3.0,
    };
    let r250 = CurrencyRates {
        divine_ex: 250.0,
        chaos_ex: 7.5,
    };

    let est_good = estimate_offline_price(&boots_good, &r100)
        .expect("rare boots must produce an offline estimate");
    let est_weak = estimate_offline_price(&boots_weak, &r100)
        .expect("weak rare boots must produce an offline estimate");
    assert!(est_good.quick_sell_ex > 0.0);
    assert!(est_good.quick_sell_ex <= est_good.fair_ex);
    assert!(est_good.fair_ex <= est_good.patient_ex);
    assert_eq!(est_good.confidence, PriceConfidence::Low);
    assert!((20..=42).contains(&est_good.confidence_pct));
    assert!(
        est_good.fair_ex > est_weak.fair_ex * 2.0,
        "endgame boots ({}) should outprice low campaign boots ({})",
        est_good.fair_ex,
        est_weak.fair_ex
    );

    // FX elasticity: exact 2.5x equivariance on legacy v4 (`fx_scale == 0`), exact invariance on
    // v6 (`fx_scale < 0`: `fx_mode = "none"`), or smooth monotone regime-elastic scaling on v5
    // (`fx_scale > 0`: higher-value items scale faster than floor).
    let est_250 = estimate_offline_price(&boots_good, &r250).unwrap();
    let v3_good = boots_good.v3_pred.expect("v3_pred present on boots");
    if v3_good.fx_scale == 0.0 {
        assert!(((est_250.fair_ex / est_good.fair_ex) - 2.5).abs() < 1e-6);
        assert!(((est_250.quick_sell_ex / est_good.quick_sell_ex) - 2.5).abs() < 1e-6);
        assert!(((est_250.patient_ex / est_good.patient_ex) - 2.5).abs() < 1e-6);
    } else if v3_good.fx_scale < 0.0 {
        assert!(((est_250.fair_ex / est_good.fair_ex) - 1.0).abs() < 1e-6);
        assert!(((est_250.quick_sell_ex / est_good.quick_sell_ex) - 1.0).abs() < 1e-6);
        assert!(((est_250.patient_ex / est_good.patient_ex) - 1.0).abs() < 1e-6);
        assert!(est_250.quick_sell_ex <= est_250.fair_ex && est_250.fair_ex <= est_250.patient_ex);
    } else {
        let ratio_good = est_250.fair_ex / est_good.fair_ex;
        let est_weak_250 = estimate_offline_price(&boots_weak, &r250).unwrap();
        let ratio_weak = est_weak_250.fair_ex / est_weak.fair_ex;
        assert!(ratio_good > 1.0 && ratio_good <= 2.5 + 1e-6);
        assert!(ratio_weak >= 1.0 && ratio_weak < ratio_good);
        assert!(est_250.quick_sell_ex <= est_250.fair_ex && est_250.fair_ex <= est_250.patient_ex);
    }

    // Strict guards: never fabricate offline prices for Uniques, Currency, Waystones, or empty
    let mut uniq = boots_good.clone();
    uniq.is_unique = true;
    assert!(estimate_offline_price(&uniq, &r100).is_none());

    let currency = ItemFeatures {
        category: "currency".to_string(),
        ..Default::default()
    };
    assert!(estimate_offline_price(&currency, &r100).is_none());

    let waystone = ItemFeatures {
        category: "map.waystone".to_string(),
        ..Default::default()
    };
    assert!(estimate_offline_price(&waystone, &r100).is_none());

    let empty = ItemFeatures::default();
    assert!(estimate_offline_price(&empty, &r100).is_none());
}

#[test]
fn estimator_affix_cap_delegates_to_non_3_3_caps_and_rune_deltas() {
    // Absent Amulet (2P/2S = 4 cap) with 2 explicits -> 2 open affixes (NOT 4!)
    let absent_clip = "\
Item Class: Amulets
Rarity: Rare
Void Chain
Absent Amulet
--------
Item Level: 82
--------
-1 Prefix Modifier allowed (implicit)
-1 Suffix Modifier allowed (implicit)
--------
+80 to maximum Life
+42% to Fire Resistance
";
    let f_absent = ItemFeatures::from_clipboard(absent_clip);
    assert_eq!(f_absent.open_affixes, 2.0);

    // Serle's Triumph (+1 Suffix Modifier allowed (rune)) on Rare Body Armour -> 7 cap!
    let serle_clip = "\
Item Class: Body Armours
Rarity: Rare
Iron Shell
Adorned Coat
--------
Item Level: 82
--------
+1 Suffix Modifier allowed (rune)
--------
+230 to maximum Life
+42% to Fire Resistance
";
    let f_serle = ItemFeatures::from_clipboard(serle_clip);
    assert_eq!(f_serle.open_affixes, 5.0);

    // Unrevealed Desecrated Prefix counts as an explicit mod (6 - 3 = 3 open)
    let desec_clip = "\
Item Class: Rings
Rarity: Rare
Doom Band
Ruby Ring
--------
Item Level: 82
--------
+90 to maximum Life
+42% to Fire Resistance
Desecrated Prefix
";
    let f_desec = ItemFeatures::from_clipboard(desec_clip);
    assert_eq!(f_desec.open_affixes, 3.0);

    // Trade2 JSON Absent Amulet with 2 mods -> 4 - 2 = 2 open
    let absent_json = json!({
        "baseType": "Absent Amulet",
        "ilvl": 82,
        "frameType": 2,
        "identified": true,
        "extended": { "category": "accessory", "subcategories": ["amulet"] },
        "implicitMods": ["-1 Prefix Modifier allowed", "-1 Suffix Modifier allowed"],
        "explicitMods": ["+80 to maximum Life", "+42% to Fire Resistance"]
    });
    assert_eq!(
        ItemFeatures::from_trade_json(&absent_json, "accessory.amulet").open_affixes,
        2.0
    );
}

#[test]
fn post_note_properties_ignored_and_advanced_unrevealed_desecrated_counted() {
    // 1. Post-Note: lines must NEVER set corrupted or overwrite Armour/Evasion/Life!
    let note_clip = "\
Item Class: Body Armours
Rarity: Rare
Iron Plate
Steel Plate
--------
Armour: 420
--------
Item Level: 80
--------
+90 to maximum Life
--------
Note: ~price 2 exalted
Corrupted
Armour: 9999
";
    let f_note = ItemFeatures::from_clipboard(note_clip);
    assert!(!f_note.corrupted, "Corrupted after Note: must be ignored");
    assert!(
        (f_note.armour - 420.0).abs() < 1e-6,
        "Armour after Note: must not overwrite real Armour: {}",
        f_note.armour
    );

    // 2. Alt+Ctrl+C Rare with revealed `{ Prefix/Suffix Modifier ... }` blocks PLUS
    //    unrevealed `Desecrated Prefix` and `{ Desecrated Suffix }` header must count all 4 used!
    let adv_desec = "\
Item Class: Rings
Rarity: Rare
Grim Band
Ruby Ring
--------
Item Level: 82
--------
{ Prefix Modifier \"Vigorous\" (Tier: 1) }
+95(90-109) to maximum Life
{ Suffix Modifier \"of Tzteosh\" (Tier: 1) }
+44(41-45)% to Fire Resistance
Desecrated Prefix
{ Desecrated Suffix }
";
    let f_adv = ItemFeatures::from_clipboard(adv_desec);
    assert_eq!(
        f_adv.open_affixes, 2.0,
        "2 revealed + 2 unrevealed desecrated on 6-cap ring must leave 2 open affixes"
    );

    // 3. Zero-alloc from_trade_json affix-cap fast path handles normal Rare, Magic, Jewel,
    //    uncorrupted Absent Amulet (4 cap), and Corrupted Absent Amulet (6 cap) accurately.
    let rare_ring = json!({
        "baseType": "Ruby Ring",
        "ilvl": 80,
        "frameType": 2,
        "identified": true,
        "extended": { "category": "accessory", "subcategories": ["ring"] },
        "explicitMods": ["+90 to maximum Life", "+40% to Fire Resistance"]
    });
    assert_eq!(
        ItemFeatures::from_trade_json(&rare_ring, "accessory.ring").open_affixes,
        4.0
    );

    let absent_uncorrupted = json!({
        "baseType": "Absent Amulet",
        "ilvl": 80,
        "frameType": 2,
        "identified": true,
        "extended": { "category": "accessory", "subcategories": ["amulet"] },
        "explicitMods": ["+90 to maximum Life", "+40% to Fire Resistance"]
    });
    assert_eq!(
        ItemFeatures::from_trade_json(&absent_uncorrupted, "accessory.amulet").open_affixes,
        2.0
    );

    let absent_corrupted = json!({
        "baseType": "Absent Amulet",
        "ilvl": 80,
        "frameType": 2,
        "identified": true,
        "corrupted": true,
        "extended": { "category": "accessory", "subcategories": ["amulet"] },
        "explicitMods": ["+90 to maximum Life", "+40% to Fire Resistance"]
    });
    assert_eq!(
        ItemFeatures::from_trade_json(&absent_corrupted, "accessory.amulet").open_affixes,
        4.0
    );
}

#[test]
fn offline_v3_wired_and_divine_equivariant() {
    let clip = "\
Item Class: Boots
Rarity: Rare
Dusk Stride
Silk Slippers
--------
Energy Shield: 145
--------
Item Level: 82
--------
30% increased Movement Speed
+92 to maximum Life
+42% to Fire Resistance
+40% to Cold Resistance
+24% to Chaos Resistance";
    let f = ItemFeatures::from_clipboard(clip);
    assert!(
        f.v3_pred.is_some(),
        "v3_pred must populate on valid PoE 2 clipboard"
    );
    let r1 = CurrencyRates {
        divine_ex: 200.0,
        chaos_ex: 10.0,
    };
    let r2 = CurrencyRates {
        divine_ex: 400.0,
        chaos_ex: 20.0,
    };
    let e1 = estimate_offline_price(&f, &r1).expect("offline v3 estimate at 200 Ex/Div");
    let e2 = estimate_offline_price(&f, &r2).expect("offline v3 estimate at 400 Ex/Div");
    assert!(e1.quick_sell_ex <= e1.fair_ex && e1.fair_ex <= e1.patient_ex);
    let ratio = e2.fair_ex / e1.fair_ex;
    let v3 = f.v3_pred.unwrap();
    if v3.fx_scale == 0.0 {
        assert!(
            (ratio - 2.0).abs() < 1e-4,
            "v4 offline estimate must be strictly Divine-equivariant, got ratio={ratio}"
        );
    } else if v3.fx_scale < 0.0 {
        assert!(
            (ratio - 1.0).abs() < 1e-6,
            "v6 no-FX offline estimate must stay invariant to Divine FX rate, got ratio={ratio}"
        );
    } else {
        let exp_ratio =
            (v3.fx_to_live(v3.q50_ln, r2.divine_ex) - v3.fx_to_live(v3.q50_ln, r1.divine_ex)).exp();
        assert!(
            ratio > 1.0 && ratio <= 2.0 + 1e-4 && (ratio - exp_ratio).abs() < 1e-4,
            "v5 offline estimate must match smooth monotone FX elasticity, got ratio={ratio}, expected={exp_ratio}"
        );
    }
}

#[test]
fn live_comp_query_total_gating_protects_v3_prior_from_loose_queries() {
    let clip = "\
Item Class: Wands
Rarity: Rare
Storm Rod
Attuned Wand
--------
Item Level: 82
--------
+4 to Level of all Lightning Spell Skills
24% increased Cast Speed
Gain 28% of Damage as Extra Lightning Damage
+140 to maximum Mana";
    let target = ItemFeatures::from_clipboard(clip);
    let rates = CurrencyRates {
        divine_ex: 315.0,
        chaos_ex: 12.0,
    };
    let off = estimate_offline_price(&target, &rates).unwrap();
    // Realistic loose-query scenario: 8 inferior junk wands at 5 Ex pulled by an over-broad
    // 10,000-match query must NOT drag down a high-end +4 Lightning Wand's v3 prior!
    let junk_clip = "\
Item Class: Wands
Rarity: Rare
Cracked Twig
Attuned Wand
--------
Item Level: 45
--------
+24 to maximum Mana
11% increased Spell Damage";
    let junk_feat = ItemFeatures::from_clipboard(junk_clip);
    let junk_comps: Vec<MarketListing> = (0..8)
        .map(|i| {
            mk_listing(
                5.0,
                &format!("seller_{i}"),
                true,
                false,
                1.0,
                junk_feat.clone(),
            )
        })
        .collect();
    let tight = estimate_market_price(
        &target,
        &junk_comps,
        &rates,
        &EstimatorParams {
            query_total: Some(12),
            ..Default::default()
        },
    );
    let loose = estimate_market_price(
        &target,
        &junk_comps,
        &rates,
        &EstimatorParams {
            query_total: Some(10_000),
            ..Default::default()
        },
    );
    assert!(tight.ok && loose.ok);
    assert!(
        (loose.fair_ex.ln() - off.fair_ex.ln()).abs()
            < (tight.fair_ex.ln() - off.fair_ex.ln()).abs() * 0.50,
        "loose 10,000-match query with inferior junk comps must preserve v3 prior (off={:.1} loose={:.1} tight={:.1})",
        off.fair_ex,
        loose.fair_ex,
        tight.fair_ex
    );
}

#[test]
fn flooded_1ex_commodity_floor_is_never_overpriced_or_false_fixer_stripped() {
    let rates = CurrencyRates {
        divine_ex: 342.3,
        chaos_ex: 13.4,
    };
    // Exact real-world item #1: iLv 11 Rope Cuffs (+1 Melee Skills, +23 Life) with 16 comps
    // ALL at 1.0 Ex (including strictly better +44..+140 Life +1 Melee gloves!) in 10,000 matches.
    let gloves_clip = "\
Item Class: Gloves
Rarity: Rare
Phoenix Grasp
Rope Cuffs
--------
Armour: 14 (augmented)
Energy Shield: 7 (augmented)
--------
Requires: Level 8
--------
Item Level: 11
--------
9% increased Armour and Energy Shield
Adds 2 to 3 Fire damage to Attacks
+23 to maximum Life
+1 to Level of all Melee Skills
+12 to Dexterity";
    let target = ItemFeatures::from_clipboard(gloves_clip);
    let comp_life_vals = [
        26, 28, 30, 33, 34, 37, 38, 44, 53, 76, 102, 125, 140, 29, 25, 30,
    ];
    let comps: Vec<MarketListing> = comp_life_vals
        .iter()
        .enumerate()
        .map(|(i, &life)| {
            let c_clip = format!(
                "Item Class: Gloves\nRarity: Rare\nComp {i}\nLinen Wraps\n--------\nItem Level: 35\n--------\n+{life} to maximum Life\n+1 to Level of all Melee Skills\n"
            );
            let f = ItemFeatures::from_clipboard(&c_clip);
            mk_listing(1.0, &format!("seller_{i}"), i == 7, i == 2, 120.0, f)
        })
        .collect();

    let out = estimate_market_price(
        &target,
        &comps,
        &rates,
        &EstimatorParams {
            query_total: Some(10_000),
            ..Default::default()
        },
    );
    assert!(out.ok);
    assert_eq!(
        out.filtered_outliers, 0,
        "All-1-Ex commodity pool must strip ZERO false fixers/lowballs: {:?}",
        out.fixer_warning
    );
    assert!(
        out.fair_ex <= 2.0 && out.patient_ex <= 3.0,
        "Flooded 1 Ex market with equal-or-better comps must price near 1 Ex, got fair={:.2} patient={:.2} live_w={:.3} target_v3={:?} comp0_v3={:?} comp12_v3={:?}",
        out.fair_ex,
        out.patient_ex,
        out.live_weight,
        target.v3_pred.map(|p| (p.q50_ln, p.nat_q50_ln)),
        comps[0].features.v3_pred.map(|p| (p.q50_ln, p.nat_q50_ln)),
        comps[12].features.v3_pred.map(|p| (p.q50_ln, p.nat_q50_ln)),
    );

    // Exact real-world item #2: iLv 32 Body Armour with 14 Instant Buyouts all at 0.99-1.00 Ex.
    let chest_clip = "\
Item Class: Body Armours
Rarity: Rare
Armageddon Salvation
Vagabond Armour
--------
Armour: 111
Evasion Rating: 95
--------
Item Level: 32
--------
+85 to maximum Life
+31% to Fire Resistance";
    let chest_target = ItemFeatures::from_clipboard(chest_clip);
    let chest_comps: Vec<MarketListing> = (0..15)
        .map(|i| {
            let c_clip = format!(
                "Item Class: Body Armours\nRarity: Rare\nChest {i}\nVagabond Armour\n--------\nItem Level: {}\n--------\n+{} to maximum Life\n+{}% to Fire Resistance\n",
                35 + i * 2,
                70 + i * 5,
                25 + i * 2
            );
            let f = ItemFeatures::from_clipboard(&c_clip);
            let px = if i == 0 { 0.92 } else { 1.0 };
            mk_listing(px, &format!("chest_seller_{i}"), i < 14, false, 18.0, f)
        })
        .collect();
    let out2 = estimate_market_price(
        &chest_target,
        &chest_comps,
        &rates,
        &EstimatorParams {
            query_total: Some(10_000),
            ..Default::default()
        },
    );
    assert!(out2.ok);
    assert_eq!(out2.filtered_outliers, 0);
    assert!(
        out2.fair_ex <= 1.8 && out2.patient_ex <= 2.5,
        "14 Instant Buyouts at 1 Ex must price near 1 Ex, got fair={:.2} patient={:.2}",
        out2.fair_ex,
        out2.patient_ex
    );
}

#[test]
fn r05_02_round_price_non_floor_and_weighted_share_q_gate() {
    let rates = CurrencyRates {
        divine_ex: 300.0,
        chaos_ex: 12.0,
    };
    // Part A: 5 strictly better boots all listed at flat 1 Div (300 Ex -> raw_price_iqr == 0)
    // for a modest ~10 Ex target must NOT damp hedonic beta_use to 0 and overprice at 300 Ex!
    let modest_boots = "\
Item Class: Boots
Rarity: Rare
Plain Tread
Wrapped Sandals
--------
Energy Shield: 35
--------
Item Level: 60
--------
15% increased Movement Speed
+40 to maximum Life
+18% to Fire Resistance";
    let target = ItemFeatures::from_clipboard(modest_boots);
    let better_comps: Vec<MarketListing> = (0..5)
        .map(|i| {
            let c_clip = format!(
                "Item Class: Boots\nRarity: Rare\nGodstep {i}\nSilk Slippers\n--------\nEnergy Shield: {}\n--------\nItem Level: 82\n--------\n35% increased Movement Speed\n+{} to maximum Life\n+42% to Fire Resistance\n+40% to Cold Resistance\n+25% to Chaos Resistance\n",
                140 + i * 25,
                85 + i * 10
            );
            mk_listing(
                300.0,
                &format!("div_seller_{i}"),
                true,
                false,
                2.0,
                ItemFeatures::from_clipboard(&c_clip),
            )
        })
        .collect();
    let out_round = estimate_market_price(
        &target,
        &better_comps,
        &rates,
        &EstimatorParams {
            query_total: Some(25),
            ..Default::default()
        },
    );
    assert!(out_round.ok);
    assert!(
        out_round.fair_ex < 150.0,
        "5 flat 1-Div (300 Ex) better comps must still hedonic-adjust down a modest target, got fair={:.1}",
        out_round.fair_ex
    );

    // Part B: 2 matching Instant comps + 10 junk comps at 5 Ex under query_total=10_000 must NOT
    // unlock q_gate = 1.0 (weighted share < 50% and not a genuine commodity floor).
    let wand_clip = "\
Item Class: Wands
Rarity: Rare
Storm Rod
Attuned Wand
--------
Item Level: 82
--------
+4 to Level of all Lightning Spell Skills
24% increased Cast Speed
Gain 28% of Damage as Extra Lightning Damage
+140 to maximum Mana";
    let wand_target = ItemFeatures::from_clipboard(wand_clip);
    let wand_off = estimate_offline_price(&wand_target, &rates).unwrap();
    let junk_clip = "\
Item Class: Wands
Rarity: Rare
Twig
Attuned Wand
--------
Item Level: 45
--------
+24 to maximum Mana
11% increased Spell Damage";
    let junk_feat = ItemFeatures::from_clipboard(junk_clip);
    let mut mixed_comps: Vec<MarketListing> = (0..10)
        .map(|i| {
            mk_listing(
                5.0,
                &format!("junk_{i}"),
                false,
                false,
                4.0,
                junk_feat.clone(),
            )
        })
        .collect();
    for i in 0..2 {
        mixed_comps.push(mk_listing(
            wand_off.fair_ex * 0.9,
            &format!("match_{i}"),
            true,
            false,
            1.0,
            wand_target.clone(),
        ));
    }
    let out_mixed = estimate_market_price(
        &wand_target,
        &mixed_comps,
        &rates,
        &EstimatorParams {
            query_total: Some(10_000),
            ..Default::default()
        },
    );
    assert!(out_mixed.ok);
    assert!(
        out_mixed.live_weight < 0.70,
        "2 matching comps + 10 junk comps under 10k matches must NOT unlock full q_gate=1.0 (live_weight={:.3})",
        out_mixed.live_weight
    );
}

#[test]
fn r05_03_majority_stale_afk_cartel_and_flat_weaker_comp_protection() {
    let rates = CurrencyRates {
        divine_ex: 300.0,
        chaos_ex: 12.0,
    };
    let ring_clip = "\
Item Class: Rings
Rarity: Rare
Storm Loop
Amethyst Ring
--------
Item Level: 81
--------
+80 to maximum Life
+40% to Fire Resistance
+38% to Cold Resistance
+22% to Chaos Resistance";
    let ring = ItemFeatures::from_clipboard(ring_clip);

    // >50% stale/AFK cartel: 7 AFK stale fixers at 15 Ex + 3 fresh online real sellers at 120 Ex
    // (NO instant buyouts). Stage 2 must anchor on fresh subset `idx_b` (~120 Ex), NOT median of all (15 Ex)!
    let mut cartel: Vec<MarketListing> = (0..7)
        .map(|i| {
            mk_listing(
                15.0,
                &format!("afk_fixer_{i}"),
                false,
                true,
                48.0,
                ring.clone(),
            )
        })
        .collect();
    for i in 0..3 {
        cartel.push(mk_listing(
            115.0 + (i as f64) * 10.0,
            &format!("real_seller_{i}"),
            false,
            false,
            0.5,
            ring.clone(),
        ));
    }
    let out = estimate_market_price(&ring, &cartel, &rates, &EstimatorParams::default());
    assert!(out.ok);
    assert!(
        out.filtered_outliers >= 7,
        "all 7 stale AFK cartel listings must be stripped, got filtered_outliers={}",
        out.filtered_outliers
    );
    assert!(
        out.fair_ex >= 85.0,
        "fresh online sellers (~125 Ex) must anchor price above AFK cartel, got fair={:.1}",
        out.fair_ex
    );

    // Flat 1 Ex pool with a weaker-roll comp also at 1 Ex + one 999-Div troll:
    // weaker 1 Ex comp must NOT be stripped as extreme high listing, while 999-Div troll IS stripped.
    let weaker_clip = "\
Item Class: Gloves
Rarity: Rare
Weak Mitt
Rope Cuffs
--------
Item Level: 10
--------
+10 to maximum Life";
    let target_clip = "\
Item Class: Gloves
Rarity: Rare
Mid Mitt
Rope Cuffs
--------
Item Level: 30
--------
+60 to maximum Life
+1 to Level of all Melee Skills";
    let t_gloves = ItemFeatures::from_clipboard(target_clip);
    let w_gloves = ItemFeatures::from_clipboard(weaker_clip);
    let mut flat_pool: Vec<MarketListing> = (0..8)
        .map(|i| {
            mk_listing(
                1.0,
                &format!("flat_{i}"),
                true,
                false,
                6.0,
                t_gloves.clone(),
            )
        })
        .collect();
    flat_pool.push(mk_listing(1.0, "weak_1ex", true, false, 6.0, w_gloves));
    flat_pool.push(mk_listing(
        999.0 * 300.0,
        "troll_999div",
        false,
        false,
        6.0,
        t_gloves.clone(),
    ));
    let out_flat =
        estimate_market_price(&t_gloves, &flat_pool, &rates, &EstimatorParams::default());
    assert!(out_flat.ok);
    assert_eq!(
        out_flat.filtered_outliers, 1,
        "only the 999-Div troll should be stripped, NOT the weaker 1-Ex comp"
    );
}

#[test]
fn r05_05_06_09_p04_01_live_weight_mixed_v3_bom_and_light() {
    // R05-09: UTF-8 BOM stripped in parse_item_header_slices
    let bom_clip = "\u{feff}Item Class: Rings\nRarity: Rare\nBom Band\nGold Ring\n--------\nItem Level: 80\n--------\n+70 to maximum Life";
    let (cls, rar, name, base) = parse_item_header_slices(bom_clip);
    assert_eq!(cls, "Rings");
    assert_eq!(rar, "Rare");
    assert_eq!(name, "Bom Band");
    assert_eq!(base, "Gold Ring");

    // P04-01: from_clipboard_light skips v3_pred while matching all scalar features
    let full = ItemFeatures::from_clipboard(bom_clip);
    let light = ItemFeatures::from_clipboard_light(bom_clip);
    assert!(full.v3_pred.is_some());
    assert!(light.v3_pred.is_none());
    assert_eq!(full.category, light.category);
    assert_eq!(full.ilvl, light.ilvl);
    assert_eq!(full.life, light.life);

    // R05-05 & R05-06: low-lam confidence cap never inflates, and mixed unidentified/no-v3 comps
    // under a v3 target anchor cleanly without v1-vs-v3 scale subtraction.
    let rates = CurrencyRates {
        divine_ex: 300.0,
        chaos_ex: 12.0,
    };
    let mut unid_comp = light;
    unid_comp.unidentified = true;
    let comps: Vec<MarketListing> = (0..4)
        .map(|i| {
            mk_listing(
                10.0,
                &format!("u_{i}"),
                false,
                false,
                12.0,
                unid_comp.clone(),
            )
        })
        .collect();
    let out = estimate_market_price(
        &full,
        &comps,
        &rates,
        &EstimatorParams {
            query_total: Some(10_000),
            ..Default::default()
        },
    );
    assert!(out.ok);
    assert!(out.fair_ex.is_finite() && out.fair_ex > 0.0);
    assert!(out.live_weight >= 0.0 && out.live_weight <= 1.0);
    if out.live_weight < 0.50 {
        assert!(
            out.confidence_pct <= 70,
            "low live_weight confidence must remain bounded: {}",
            out.confidence_pct
        );
    }
}

#[test]
fn p05_04_high_round_price_1div_retains_hedonic_while_1ex_floor_stays_damped() {
    let rates = CurrencyRates {
        divine_ex: 300.0,
        chaos_ex: 12.0,
    };

    // Part A: High-value (~3+ Div) target with 5 weaker comps ALL listed at flat 1 Div (300 Ex ->
    // raw_price_iqr == 0, raw_price_q50_ln == ln(300) <= h_prior_target + 0.25) and wide hedonic
    // spread (h_iqr >= 0.40) must NOT damp `beta_use` to 0!
    let god_wand_clip = "\
Item Class: Wands
Rarity: Rare
Apocalypse Spire
Siphoning Wand
--------
Item Level: 82
--------
+5 to Level of all Lightning Spell Skills
110% increased Spell Damage
72% increased Lightning Damage
32% increased Cast Speed
Gain 30% of Damage as Extra Lightning Damage
+155 to maximum Mana";
    let god_target = ItemFeatures::from_clipboard(god_wand_clip);
    let god_off = estimate_offline_price(&god_target, &rates).expect("offline wand prior");
    assert!(
        god_off.fair_ex >= 600.0,
        "test target should be multi-Divine, got offline fair={:.1}",
        god_off.fair_ex
    );

    let weaker_clips = [
        "Item Class: Wands\nRarity: Rare\nWeak 1\nAttuned Wand\n--------\nItem Level: 75\n--------\n+2 to Level of all Lightning Spell Skills\n40% increased Spell Damage\n+70 to maximum Mana",
        "Item Class: Wands\nRarity: Rare\nWeak 2\nAttuned Wand\n--------\nItem Level: 77\n--------\n+2 to Level of all Lightning Spell Skills\n55% increased Spell Damage\n14% increased Cast Speed\n+85 to maximum Mana",
        "Item Class: Wands\nRarity: Rare\nWeak 3\nAttuned Wand\n--------\nItem Level: 79\n--------\n+3 to Level of all Lightning Spell Skills\n65% increased Spell Damage\n18% increased Cast Speed\n+100 to maximum Mana",
        "Item Class: Wands\nRarity: Rare\nWeak 4\nAttuned Wand\n--------\nItem Level: 80\n--------\n+3 to Level of all Lightning Spell Skills\n85% increased Spell Damage\n22% increased Cast Speed\nGain 18% of Damage as Extra Lightning Damage\n+115 to maximum Mana",
        "Item Class: Wands\nRarity: Rare\nWeak 5\nAttuned Wand\n--------\nItem Level: 81\n--------\n+4 to Level of all Lightning Spell Skills\n90% increased Spell Damage\n24% increased Cast Speed\nGain 22% of Damage as Extra Lightning Damage\n+125 to maximum Mana",
    ];
    let div_comps: Vec<MarketListing> = weaker_clips
        .iter()
        .enumerate()
        .map(|(i, clip)| {
            mk_listing(
                300.0,
                &format!("flat_1div_{i}"),
                true,
                false,
                1.0,
                ItemFeatures::from_clipboard(clip),
            )
        })
        .collect();

    // Confirm comps truly have hedonic IQR >= 0.40 so the damping branch would have zeroed
    // `beta_use` without the `raw_price_q50_ln <= 2.5_f64.ln()` guard!
    let mut h_scores: Vec<f64> = div_comps
        .iter()
        .map(|c| c.features.v3_pred.as_ref().unwrap().nat_q50_ln)
        .collect();
    h_scores.sort_by(f64::total_cmp);
    assert!(
        h_scores[3] - h_scores[1] >= 0.40,
        "fixture comps must span h_iqr >= 0.40, got {:.3}",
        h_scores[3] - h_scores[1]
    );

    let out_high = estimate_market_price(
        &god_target,
        &div_comps,
        &rates,
        &EstimatorParams {
            query_total: Some(15),
            ..Default::default()
        },
    );
    assert!(out_high.ok);
    assert!(
        out_high.fair_ex > 450.0,
        "3+ Div target with 5 weaker round-price 1-Div comps must retain upward hedonic adjustment, got fair={:.1}",
        out_high.fair_ex
    );

    // Part B: Genuine 1 Ex flat commodity floor stays damped near 1 Ex!
    let floor_target = ItemFeatures::from_clipboard(
        "Item Class: Boots\nRarity: Rare\nFloor Step\nWrapped Sandals\n--------\nEnergy Shield: 35\n--------\nItem Level: 68\n--------\n20% increased Movement Speed\n+55 to maximum Life\n+25% to Fire Resistance",
    );
    let floor_clips = [
        "Item Class: Boots\nRarity: Rare\nF0\nWrapped Sandals\n--------\nItem Level: 40\n--------\n+20 to maximum Life",
        "Item Class: Boots\nRarity: Rare\nF1\nWrapped Sandals\n--------\nItem Level: 45\n--------\n10% increased Movement Speed\n+25 to maximum Life",
        "Item Class: Boots\nRarity: Rare\nF2\nWrapped Sandals\n--------\nItem Level: 55\n--------\n15% increased Movement Speed\n+40 to maximum Life\n+15% to Fire Resistance",
        "Item Class: Boots\nRarity: Rare\nF3\nWrapped Sandals\n--------\nItem Level: 65\n--------\n20% increased Movement Speed\n+55 to maximum Life\n+25% to Fire Resistance",
        "Item Class: Boots\nRarity: Rare\nF4\nWrapped Sandals\n--------\nItem Level: 70\n--------\n25% increased Movement Speed\n+65 to maximum Life\n+30% to Fire Resistance",
        "Item Class: Boots\nRarity: Rare\nF5\nWrapped Sandals\n--------\nItem Level: 72\n--------\n25% increased Movement Speed\n+70 to maximum Life\n+32% to Fire Resistance\n+25% to Cold Resistance",
    ];
    let floor_comps: Vec<MarketListing> = floor_clips
        .iter()
        .enumerate()
        .map(|(i, clip)| {
            mk_listing(
                1.0,
                &format!("floor_1ex_{i}"),
                true,
                false,
                1.0,
                ItemFeatures::from_clipboard(clip),
            )
        })
        .collect();
    let out_floor = estimate_market_price(
        &floor_target,
        &floor_comps,
        &rates,
        &EstimatorParams {
            query_total: Some(500),
            ..Default::default()
        },
    );
    assert!(out_floor.ok);
    assert!(
        out_floor.fair_ex <= 2.5,
        "1 Ex flat commodity floor must stay damped near 1 Ex, got fair={:.2}",
        out_floor.fair_ex
    );
}

#[test]
fn high_value_zero_domain_item_never_crushed_by_1ex_junk() {
    let rates = CurrencyRates {
        divine_ex: 300.0,
        ..Default::default()
    };
    // A high-value Time-Lost / endgame jewel with 0 domain quality_score() coverage,
    // priced >80 Ex by the offline prior, facing 6 junk corrupted 1-Ex comps in a broad query.
    let mut jewel_target = ItemFeatures::from_clipboard(
        "Item Class: Jewels\nRarity: Rare\nMiracle Shard\nTime-Lost Sapphire\n--------\nRadius: Large\n--------\nItem Level: 82\n--------\nSmall Passive Skills in Radius also grant 12% increased Spell Damage\nNotable Passive Skills in Radius also grant 15% increased Elemental Damage\nUpgraded Radius: Medium",
    );
    // Force a realistic high-value prior (~120 Ex) with zero domain quality coverage.
    assert!(
        jewel_target.quality_score() < 0.25,
        "test target must exercise low domain coverage, got q={}",
        jewel_target.quality_score()
    );
    if let Some(ref mut p) = jewel_target.v3_pred {
        p.q50_ln = 120.0_f64.ln();
        p.nat_q50_ln = 120.0_f64.ln();
        p.q25_ln = 70.0_f64.ln();
        p.q75_ln = 200.0_f64.ln();
        p.ref_divine_ex = 300.0;
    }

    let junk_comps: Vec<MarketListing> = (0..6)
        .map(|i| {
            let mut f = ItemFeatures::from_clipboard(
                "Item Class: Jewels\nRarity: Rare\nTrash\nSapphire\n--------\nItem Level: 60\n--------\n6% increased Light Radius\nCorrupted",
            );
            if let Some(ref mut p) = f.v3_pred {
                // Within 1.75 log (~5.75x worse) — previously triggered `dom_equal_or_better`!
                p.q50_ln = 25.0_f64.ln();
                p.nat_q50_ln = 25.0_f64.ln();
                p.ref_divine_ex = 300.0;
            }
            mk_listing(1.0, &format!("junk_1ex_{i}"), true, false, 1.0, f)
        })
        .collect();

    let out = estimate_market_price(
        &jewel_target,
        &junk_comps,
        &rates,
        &EstimatorParams {
            query_total: Some(2000),
            ..Default::default()
        },
    );
    assert!(out.ok);
    assert!(
        out.fair_ex >= 50.0,
        "High-value zero-domain item must NEVER be crushed by 1-Ex junk comps! got fair={:.2}",
        out.fair_ex
    );

    // Tight homogeneous 1-Ex floor (`h_iqr < 0.40`) must stay damped <= 2.0 Ex (not extrapolated to ~5.75 Ex).
    let mut low_target = ItemFeatures::from_clipboard(
        "Item Class: Boots\nRarity: Rare\nPlain Step\nWrapped Sandals\n--------\nItem Level: 62\n--------\n15% increased Movement Speed\n+45 to maximum Life\n+22% to Fire Resistance",
    );
    if let Some(ref mut p) = low_target.v3_pred {
        p.q50_ln = 6.0_f64.ln();
        p.nat_q50_ln = 6.0_f64.ln();
        p.ref_divine_ex = 300.0;
    }
    let tight_comps: Vec<MarketListing> = (0..6)
        .map(|i| {
            let mut f = ItemFeatures::from_clipboard(
                "Item Class: Boots\nRarity: Rare\nFloor Step\nWrapped Sandals\n--------\nItem Level: 62\n--------\n15% increased Movement Speed\n+45 to maximum Life\n+22% to Fire Resistance",
            );
            if let Some(ref mut p) = f.v3_pred {
                // Homogeneous h_score (h_iqr == 0.0 < 0.40) slightly below target's h_score
                p.q50_ln = 2.0_f64.ln();
                p.nat_q50_ln = 2.0_f64.ln();
                p.ref_divine_ex = 300.0;
            }
            mk_listing(1.0, &format!("tight_1ex_{i}"), true, false, 1.0, f)
        })
        .collect();
    let out_tight = estimate_market_price(
        &low_target,
        &tight_comps,
        &rates,
        &EstimatorParams {
            query_total: Some(500),
            ..Default::default()
        },
    );
    assert!(out_tight.ok);
    assert!(
        out_tight.fair_ex <= 2.0,
        "Homogeneous 1-Ex floor with h_iqr < 0.40 must damp beta_use near 1 Ex, got fair={:.2}",
        out_tight.fair_ex
    );
}

#[test]
fn stale_dump_tab_monopolies_and_non_equipment_never_hijack_estimate() {
    let rates = CurrencyRates {
        divine_ex: 350.0,
        chaos_ex: 15.0,
    };
    let mut low_target = ItemFeatures::from_clipboard(
        "Item Class: Body Armours\nRarity: Rare\nCampaign Coat\nVagabond Armour\n--------\nItem Level: 32\n--------\n+75 to maximum Life\n+12% to Fire Resistance",
    );
    if let Some(ref mut p) = low_target.v3_pred {
        p.q50_ln = 2.0_f64.ln();
        p.q25_ln = 1.0_f64.ln();
        p.q75_ln = 4.0_f64.ln();
        p.nat_q50_ln = 2.0_f64.ln();
        p.ref_divine_ex = 350.0;
    }

    // Attack 1: 2 identical 14-day-old AFK 1-Div (350 Ex) dump-tab listings
    let afk_dump = vec![
        mk_listing(350.0, "afk1", false, true, 336.0, low_target.clone()),
        mk_listing(350.0, "afk2", false, true, 336.0, low_target.clone()),
    ];
    let est_afk =
        estimate_market_price(&low_target, &afk_dump, &rates, &EstimatorParams::default());
    assert!(
        est_afk.fair_ex < 8.0,
        "2 stale 14d AFK 1-Div listings must not hijack 2 Ex prior, got {:.2} Ex",
        est_afk.fair_ex
    );

    // Attack 2: 2 identical 10-day-old Instant 50-Ex dump-tab listings
    let inst_dump = vec![
        mk_listing(50.0, "inst1", true, false, 240.0, low_target.clone()),
        mk_listing(50.0, "inst2", true, false, 240.0, low_target.clone()),
    ];
    let est_inst =
        estimate_market_price(&low_target, &inst_dump, &rates, &EstimatorParams::default());
    assert!(
        est_inst.fair_ex < 8.0,
        "2 stale 10d Instant 50-Ex listings must not hijack 2 Ex prior, got {:.2} Ex",
        est_inst.fair_ex
    );

    // Attack 3: 1 stale 15-day Instant 2-Div (700 Ex) twink monopoly
    let mono_dump = vec![mk_listing(
        700.0,
        "twink1",
        true,
        false,
        360.0,
        low_target.clone(),
    )];
    let est_mono =
        estimate_market_price(&low_target, &mono_dump, &rates, &EstimatorParams::default());
    assert!(
        est_mono.fair_ex < 8.0,
        "1 stale 15d 2-Div twink monopoly must not hijack 2 Ex prior, got {:.2} Ex",
        est_mono.fair_ex
    );

    // Non-equipment category (map.waystone) must NOT leak into global Rare-equipment prior (~0.5 Ex)
    let ws_target = ItemFeatures {
        category: "map.waystone".to_string(),
        ilvl: 80,
        ..Default::default()
    };
    let ws_comps: Vec<MarketListing> = (0..4)
        .map(|i| {
            mk_listing(
                15.0 + i as f64,
                &format!("ws_{i}"),
                true,
                false,
                1.0,
                ws_target.clone(),
            )
        })
        .collect();
    let est_ws = estimate_market_price(&ws_target, &ws_comps, &rates, &EstimatorParams::default());
    assert!(
        est_ws.fair_ex >= 14.0 && est_ws.fair_ex <= 19.0,
        "Waystone comps at 15-18 Ex must not shrink toward Rare global prior, got {:.2} Ex",
        est_ws.fair_ex
    );
}

#[test]
fn r5_1_stale_10d_dump_tab_decays_upward_while_cheap_ceiling_binds() {
    let rates = CurrencyRates {
        divine_ex: 100.0,
        chaos_ex: 3.0,
    };
    let mut target = sample_boots(30.0, 95.0, 80.0, 120.0);
    // Synthetic v3 prior anchored cleanly at 50 Ex
    target.v3_pred = Some(crate::model_v3::V3Prediction {
        q10_ln: 18.0_f64.ln(),
        q25_ln: 30.0_f64.ln(),
        q50_ln: 50.0_f64.ln(),
        q75_ln: 80.0_f64.ln(),
        q90_ln: 130.0_f64.ln(),
        nat_q50_ln: 50.0_f64.ln(),
        cat_sigma: 0.45,
        family_sigma: 0.0,
        ref_divine_ex: 100.0,
        lin_h_total: 0.0,
        fx_mu_ln: 0.0,
        fx_scale: 0.0,
    });

    // 1) 4 stale 10-day-old Instant Buyout asks at 500 Ex (10x above prior):
    // With uncapped age_ev = 240h (> 144h), `is_fresh_or_instant == false` and
    // `evidence_mass = exp(-(240-72)/36) ~= 0.0094`, so `live_weight` stays tiny (< 0.05)
    // and the 50 Ex prior is NEVER hijacked upward!
    let stale_upward: Vec<MarketListing> = (0..4)
        .map(|i| {
            mk_listing(
                500.0,
                &format!("stale_hi_{i}"),
                true,
                false,
                240.0,
                target.clone(),
            )
        })
        .collect();
    let est_stale_up =
        estimate_market_price(&target, &stale_upward, &rates, &EstimatorParams::default());
    assert!(est_stale_up.ok);
    assert!(
        est_stale_up.live_weight < 0.05 && est_stale_up.fair_ex < 65.0,
        "4 stale 10d Instant 500 Ex asks must not hijack 50 Ex prior: fair={:.2}, lam={:.4}",
        est_stale_up.fair_ex,
        est_stale_up.live_weight
    );

    // 2) Single stale 10-day-old Instant Buyout ask at 500 Ex (above prior):
    // `n_gate_mass = n_fresh_mass = 0.0` -> zero upward hijack.
    let single_stale_up = vec![mk_listing(
        500.0,
        "single_stale_hi",
        true,
        false,
        240.0,
        target.clone(),
    )];
    let est_single_up = estimate_market_price(
        &target,
        &single_stale_up,
        &rates,
        &EstimatorParams::default(),
    );
    assert!(
        est_single_up.live_weight < 0.01 && est_single_up.fair_ex < 55.0,
        "Single stale 10d Instant ask above prior must get ~0 weight: fair={:.2}, lam={:.4}",
        est_single_up.fair_ex,
        est_single_up.live_weight
    );

    // 3) Single stale 10-day-old Instant Buyout ask at 10 Ex (BELOW 50 Ex prior):
    // Because it is buyable right now (`live_below_prior == true`), `n_gate_mass = n_mass_ceiling`
    // and `is_instant && live_below_prior` holds, so it meaningfully pulls the prior downward!
    let single_stale_down = vec![mk_listing(
        10.0,
        "single_stale_lo",
        true,
        false,
        240.0,
        target.clone(),
    )];
    let est_single_down = estimate_market_price(
        &target,
        &single_stale_down,
        &rates,
        &EstimatorParams::default(),
    );
    assert!(
        est_single_down.live_weight > 0.25 && est_single_down.fair_ex < 35.0,
        "Single stale 10d cheap Instant Buyout below prior must still act as ceiling: fair={:.2}, lam={:.4}",
        est_single_down.fair_ex,
        est_single_down.live_weight
    );
}

#[test]
fn r5_4_unidentified_item_sellability_has_zero_dominating_share() {
    let rates = CurrencyRates::default();
    let unid_target = ItemFeatures {
        category: "armour.boots".to_string(),
        base_type: "Expert Silk Slippers".to_string(),
        ilvl: 82,
        unidentified: true,
        ..Default::default()
    };
    // Comps are high-stat identified boots priced at 10–12 Ex; because target is Unidentified
    // (0 visible mods), sellability must NOT treat identified comps as dominating it.
    let strong_comp = sample_boots(35.0, 120.0, 110.0, 200.0);
    let listings: Vec<MarketListing> = (0..6)
        .map(|i| {
            mk_listing(
                10.0 + (i as f64) * 0.4,
                &format!("s_{i}"),
                true,
                false,
                4.0,
                strong_comp.clone(),
            )
        })
        .collect();
    let est = estimate_market_price(&unid_target, &listings, &rates, &EstimatorParams::default());
    assert!(est.ok);
    let sell = est.sellability.expect("sellability should be populated");
    assert_eq!(
        sell.dominating_front_count, 0,
        "Unidentified item must not have dominating_front_count > 0"
    );
    assert!(
        sell.dominating_share.abs() < 1e-9,
        "Unidentified item must have dominating_share == 0.0, got {}",
        sell.dominating_share
    );
    assert!(
        (est.fair_ex - 11.0).abs() < 2.0,
        "Unidentified item must not run Rare quality extrapolation, got fair={:.2}",
        est.fair_ex
    );
}

#[test]
fn r5_7a_and_r5_9a_trade_json_and_dto_dedup_fractured_desecrated_and_j_socket() {
    let item_val = json!({
        "baseType": "Expert Silk Slippers",
        "frameType": 2,
        "ilvl": 82,
        "identified": true,
        "extended": { "category": "armour", "subcategories": ["boots"] },
        "sockets": [
            { "type": "S" },
            { "type": "J" },
            { "type": "jewel" }
        ],
        "fracturedMods": ["+90 to maximum Life (fractured)"],
        "desecratedMods": ["+35% to Fire Resistance (desecrated)"],
        "explicitMods": [
            "+90 to maximum Life",
            "+35% to Fire Resistance",
            "30% increased Movement Speed"
        ]
    });

    let f_json = ItemFeatures::from_trade_json(&item_val, "armour.boots");
    assert_eq!(
        f_json.sockets, 1,
        "type: J and jewel sockets must be excluded"
    );
    assert!(
        (f_json.life - 90.0).abs() < 1e-6,
        "Fractured life mod duplicated in explicitMods must not double-count, got {}",
        f_json.life
    );
    assert!(
        (f_json.total_ele_res - 35.0).abs() < 1e-6,
        "Desecrated res mod duplicated in explicitMods must not double-count, got {}",
        f_json.total_ele_res
    );
    assert!((f_json.move_speed - 30.0).abs() < 1e-6);
    // 3 unique explicit/fractured/desecrated mods on a 6-affix Rare -> 3 open affixes
    assert!(
        (f_json.open_affixes - 3.0).abs() < 1e-6,
        "Expected 3 open affixes after dedup, got {}",
        f_json.open_affixes
    );

    let dto: crate::model_v3::TradeFetchItemDto =
        serde_json::from_value(item_val).expect("deserialize TradeFetchItemDto");
    let f_dto = ItemFeatures::from_trade_item_dto(&dto, "armour.boots");
    assert_eq!(f_dto.sockets, 1);
    assert!((f_dto.life - 90.0).abs() < 1e-6);
    assert!((f_dto.total_ele_res - 35.0).abs() < 1e-6);
    assert!((f_dto.move_speed - 30.0).abs() < 1e-6);
    assert!((f_dto.open_affixes - 3.0).abs() < 1e-6);
}

#[test]
fn r5_8_unrevealed_desecrated_adv_header_not_double_counted() {
    // Advanced copy (`Ctrl+Alt+C`) emits `{ Desecrated Prefix Modifier }` immediately above
    // `Desecrated Prefix` — must count as 1 used affix, NOT 2!
    let adv_clip = "\
Item Class: Boots
Rarity: Rare
Grim Stride
Expert Silk Slippers
--------
Item Level: 82
--------
{ Prefix Modifier \"Cheetah's\" (Tier: 1) }
30% increased Movement Speed
{ Prefix Modifier \"Vigorous\" (Tier: 2) }
+85 to maximum Life
{ Desecrated Prefix Modifier }
Desecrated Prefix
{ Suffix Modifier \"of the Magma\" (Tier: 2) }
+38% to Fire Resistance
";
    let feat = ItemFeatures::from_clipboard_light(adv_clip);
    // 4 total used affixes (3 normal + 1 unrevealed desecrated) out of 6 -> 2 open affixes
    assert!(
        (feat.open_affixes - 2.0).abs() < 1e-6,
        "Desecrated adv header + placeholder must count once (expect 2 open affixes), got {}",
        feat.open_affixes
    );

    // Without advanced header, a bare `Desecrated Prefix` line must still count as 1 used affix.
    let plain_clip = "\
Item Class: Boots
Rarity: Rare
Grim Stride
Expert Silk Slippers
--------
Item Level: 82
--------
30% increased Movement Speed
+85 to maximum Life
Desecrated Prefix
+38% to Fire Resistance
";
    let feat_plain = ItemFeatures::from_clipboard_light(plain_clip);
    assert!(
        (feat_plain.open_affixes - 2.0).abs() < 1e-6,
        "Plain clipboard with 3 mods + 1 bare Desecrated Prefix must have 2 open affixes, got {}",
        feat_plain.open_affixes
    );
}

#[test]
fn p3_owned_and_scratch_variants_match_estimate_market_price_exactly() {
    let rates = CurrencyRates::default();
    let params = EstimatorParams::default();
    let target = sample_boots(30.0, 95.0, 85.0, 140.0);
    let listings: Vec<MarketListing> = (0..12)
        .map(|i| {
            mk_listing(
                40.0 + (i as f64) * 3.5,
                &format!("acct_{i}"),
                i % 2 == 0,
                i == 11,
                1.0 + (i as f64) * 2.0,
                sample_boots(30.0, 80.0 + (i as f64) * 3.0, 75.0, 130.0),
            )
        })
        .collect();

    let out_ref = estimate_market_price(&target, &listings, &rates, &params);
    let mut scratch = EstScratch::new();
    let out_scratch1 =
        estimate_market_price_with_scratch(&target, &listings, &rates, &params, &mut scratch);
    let out_scratch2 =
        estimate_market_price_with_scratch(&target, &listings, &rates, &params, &mut scratch);
    let out_owned = estimate_market_price_owned(&target, listings, &rates, &params);

    for other in [&out_scratch1, &out_scratch2, &out_owned] {
        assert_eq!(out_ref.ok, other.ok);
        assert!((out_ref.quick_sell_ex - other.quick_sell_ex).abs() < 1e-12);
        assert!((out_ref.fair_ex - other.fair_ex).abs() < 1e-12);
        assert!((out_ref.patient_ex - other.patient_ex).abs() < 1e-12);
        assert_eq!(out_ref.confidence_pct, other.confidence_pct);
        assert_eq!(out_ref.comp_count, other.comp_count);
        assert_eq!(out_ref.comps.len(), other.comps.len());
        assert_eq!(out_ref.histogram.len(), other.histogram.len());
    }
}

#[test]
fn p3_robust_half_mads_zero_sort_merge_matches_naive() {
    let cases: &[&[f64]] = &[
        &[1.0],
        &[1.0, 5.0],
        &[0.0, 1.0, 10.0],
        &[-3.0, 0.5, 0.5, 2.0],
        &[-5.0, -1.0, 0.0, 0.2, 0.2, 1.5, 9.0],
        &[-10.0, -4.0, -2.0, -1.0, 0.0, 0.5, 1.0, 2.5, 6.0, 20.0],
    ];
    for &xs in cases {
        let (med, sig_all, sig_l, sig_r) = robust_half_mads(xs, 0.14);
        let mut s = xs.to_vec();
        s.sort_by(f64::total_cmp);
        let mid = s.len() / 2;
        let expected_med = if s.len() % 2 == 1 {
            s[mid]
        } else {
            0.5 * (s[mid - 1] + s[mid])
        };
        let mut devs: Vec<f64> = s.iter().map(|&v| (v - expected_med).abs()).collect();
        devs.sort_by(f64::total_cmp);
        let expected_med_abs = if devs.len() % 2 == 1 {
            devs[mid]
        } else {
            0.5 * (devs[mid - 1] + devs[mid])
        };
        let expected_sig_all = (1.4826 * expected_med_abs).max(0.14);
        assert!(
            (med - expected_med).abs() < 1e-12,
            "med mismatch for {xs:?}"
        );
        assert!(
            (sig_all - expected_sig_all).abs() < 1e-12,
            "sig_all mismatch for {xs:?}: got {sig_all}, expected {expected_sig_all}"
        );
        assert!(sig_l >= 0.14 && sig_r >= 0.14);
    }
}

#[test]
fn phoenix_grasp_dual_tier_pool_keeps_ip_floor_and_mature_instant_buyout() {
    let phoenix_clip = "\
Item Class: Gloves
Rarity: Rare
Phoenix Grasp
Rope Cuffs
--------
Armour: 14 (augmented)
Energy Shield: 7 (augmented)
--------
Requirements:
Level: 8
--------
Item Level: 11
--------
10% increased Armour and Energy Shield
Adds 2 to 3 Fire damage to Attacks
+23 to maximum Life
+1 to Level of all Melee Skills
+12 to Dexterity
";
    let target = ItemFeatures::from_clipboard(phoenix_clip);
    let rates = CurrencyRates {
        divine_ex: 367.0,
        chaos_ex: 18.28,
    };
    let params = EstimatorParams {
        query_total: Some(120),
        ..Default::default()
    };

    // Exact 20-listing bimodal pool:
    // - 9 active online single-listing In-Person sellers at 1–18 Ex (real leveling floor)
    // - 1 mature (52m = 0.87h) binding Instant Buyout at 1 Chaos (18.28 Ex)
    // - 10 segregated upper-tier Instant dump-tab listings at 4–10 Chaos (73–183 Ex)
    let mut listings = Vec::with_capacity(20);
    for (i, &(p, age_h)) in [
        (1.0, 24.0),
        (1.0, 36.0),
        (1.0, 48.0),
        (2.0, 18.0),
        (2.0, 30.0),
        (3.0, 12.0),
        (5.0, 16.0),
        (10.0, 8.0),
        (18.0, 6.0),
    ]
    .iter()
    .enumerate()
    {
        listings.push(mk_listing(
            p,
            &format!("ip_floor_{i}"),
            false,
            false,
            age_h,
            target.clone(),
        ));
    }
    listings.push(mk_listing(
        18.28,
        "mature_inst_52m",
        true,
        false,
        52.0 / 60.0,
        target.clone(),
    ));
    for (i, &p) in [
        73.12, 73.12, 91.4, 91.4, 109.68, 127.96, 146.24, 164.52, 182.8, 182.8,
    ]
    .iter()
    .enumerate()
    {
        listings.push(mk_listing(
            p,
            &format!("inst_dump_{i}"),
            true,
            false,
            4.0 + (i as f64),
            target.clone(),
        ));
    }

    let out = estimate_market_price(&target, &listings, &rates, &params);
    assert!(out.ok);
    let fixer_rejects = out
        .comps
        .iter()
        .filter(|c| {
            c.rejected_reason
                .as_deref()
                .is_some_and(|r| r.contains("price-fixer"))
        })
        .count();
    assert_eq!(
        fixer_rejects, 0,
        "Dual-tier IP floor sellers must NOT be stripped as price-fixers: comps={:?}",
        out.comps
    );
    let mature_inst = out
        .comps
        .iter()
        .find(|c| c.seller_hash == "mature_inst_52m")
        .expect("mature 52m instant buyout must be present");
    assert!(
        mature_inst.rejected_reason.is_none(),
        "Mature 52m binding Instant Buyout (18.28 Ex) must NOT be rejected: {:?}",
        mature_inst.rejected_reason
    );
    assert!(
        out.fair_ex <= 6.0,
        "Phoenix Grasp dual-tier pool must stay near leveling floor (<= 6.0 Ex), got fair={:.2} Ex",
        out.fair_ex
    );
}

#[test]
fn morbid_blow_dual_tier_1ex_ip_vs_1div_instant_dump_tabs_stays_at_floor() {
    let morbid_clip = "\
Item Class: One Hand Maces
Rarity: Rare
Morbid Blow
Warpick
--------
Physical Damage: 25-44 (augmented)
Critical Hit Chance: 6.50%
Attacks per Second: 1.35
--------
Requirements:
Level: 22
Str: 42
--------
Item Level: 29
--------
48% increased Physical Damage
+58 to Accuracy Rating
+1 to Level of all Melee Skills
+16 to Strength
Grants 3 Life per Enemy Hit
";
    let target = ItemFeatures::from_clipboard(morbid_clip);
    let rates = CurrencyRates {
        divine_ex: 367.0,
        chaos_ex: 18.28,
    };
    let params = EstimatorParams {
        query_total: Some(163),
        ..Default::default()
    };

    // Exact 20-listing bimodal pool:
    // - 10 active online single-listing In-Person sellers at 1–4 Ex
    // - 10 segregated upper-tier Instant dump tabs at 274–400 Ex (~1 Div)
    let mut listings = Vec::with_capacity(20);
    for (i, &(p, age_h)) in [
        (1.0, 48.0),
        (1.0, 36.0),
        (1.0, 24.0),
        (1.0, 18.0),
        (2.0, 30.0),
        (2.0, 20.0),
        (2.0, 12.0),
        (3.0, 10.0),
        (3.0, 8.0),
        (4.0, 6.0),
    ]
    .iter()
    .enumerate()
    {
        listings.push(mk_listing(
            p,
            &format!("morbid_ip_{i}"),
            false,
            false,
            age_h,
            target.clone(),
        ));
    }
    for (i, &p) in [
        274.0, 290.0, 310.0, 330.0, 350.0, 367.0, 367.0, 367.0, 385.0, 400.0,
    ]
    .iter()
    .enumerate()
    {
        listings.push(mk_listing(
            p,
            &format!("morbid_inst_dump_{i}"),
            true,
            false,
            3.0 + (i as f64),
            target.clone(),
        ));
    }

    let out = estimate_market_price(&target, &listings, &rates, &params);
    assert!(out.ok);
    let fixer_rejects = out
        .comps
        .iter()
        .filter(|c| {
            c.rejected_reason
                .as_deref()
                .is_some_and(|r| r.contains("price-fixer"))
        })
        .count();
    assert_eq!(
        fixer_rejects, 0,
        "Morbid Blow 1–4 Ex IP floor sellers must NOT be stripped as price-fixers: comps={:?}",
        out.comps
    );
    assert!(
        out.fair_ex <= 5.0,
        "Morbid Blow must price at 1–5 Ex floor (not ~367 Ex dump tabs!), got fair={:.2} Ex",
        out.fair_ex
    );
}
