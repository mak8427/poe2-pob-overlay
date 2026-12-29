use super::*;
use crate::ange_safety::{scan_meta_sleepers_with_features, strip_mod_suffix_tags};
use crate::cache::{
    ECONOMY_INFLIGHT_WAIT_MS, ECONOMY_REFRESH_RETRY_SECS, LEAGUE_DETECT_INFLIGHT_WAIT_MS,
    LEAGUE_DETECT_RETRY_SECS, STATS_RETRY_BACKOFF_SECS, build_live_cache_key,
    build_live_cache_key_parts,
};
use crate::craft_probe::resolve_craft_probe_live_estimate;
use crate::estimator::{EstimatorOutput, format_price_ex};
use crate::trade_api::TradeStatsIndex;
use poe2_core::item_text::{parse_item_header, parse_item_header_slices};
use poe2_core::types::{
    ItemRarity, PriceFilterSpec, PriceSource, ProfitVerifyProbe, TradeProbeOutcome,
};
use serde_json::{Value, json};
use std::time::{Duration, Instant, SystemTime};

#[test]
fn is_priceable_clipboard_accepts_all_poe2_item_classes_and_rejects_junk() {
    let currency = "Item Class: Stackable Currency\nRarity: Currency\nDivine Orb\n--------\nStack Size: 3/20\n";
    let rune = "Item Class: Socketable\nRarity: Currency\nIron Rune\n";
    let rare = "Item Class: Boots\nRarity: Rare\nStorm Stride\nExpert Silk Slippers\n";
    let waystone = "Item Class: Waystones\nRarity: Rare\nBlighted Path\nWaystone (Tier 15)\n";
    assert!(PriceService::is_priceable_clipboard(currency));
    assert!(PriceService::is_priceable_clipboard(rune));
    assert!(PriceService::is_priceable_clipboard(rare));
    assert!(PriceService::is_priceable_clipboard(waystone));

    assert!(!PriceService::is_priceable_clipboard("hello world"));
    assert!(!PriceService::is_priceable_clipboard("Item Class: Boots\n"));
    assert!(!PriceService::is_priceable_clipboard(
        "Rarity: Rare\nOnly Two Lines"
    ));
}

#[test]
fn estimate_from_json_snapshot_runs_end_to_end() {
    let snapshot = json!({
        "params": {},
        "cases": [
            {
                "target": {
                    "category": "armour.boots",
                    "move_speed": 30.0,
                    "life": 90.0,
                    "total_ele_res": 75.0
                },
                "divine_ex": 200.0,
                "chaos_ex": 10.0,
                "listings": [
                    { "price_ex": 5.0, "seller_hash": "fixer", "is_instant": false, "is_online": true, "is_afk": true, "age_hours": 4.0, "features": { "category": "armour.boots", "move_speed": 30.0, "life": 90.0, "total_ele_res": 75.0 } },
                    { "price_ex": 45.0, "seller_hash": "s1", "is_instant": true, "is_online": true, "age_hours": 1.0, "features": { "category": "armour.boots", "move_speed": 30.0, "life": 90.0, "total_ele_res": 75.0 } },
                    { "price_ex": 50.0, "seller_hash": "s2", "is_instant": true, "is_online": true, "age_hours": 1.0, "features": { "category": "armour.boots", "move_speed": 30.0, "life": 90.0, "total_ele_res": 75.0 } },
                    { "price_ex": 52.0, "seller_hash": "s3", "is_instant": true, "is_online": true, "age_hours": 1.0, "features": { "category": "armour.boots", "move_speed": 30.0, "life": 90.0, "total_ele_res": 75.0 } },
                    { "price_ex": 55.0, "seller_hash": "s4", "is_instant": true, "is_online": true, "age_hours": 1.0, "features": { "category": "armour.boots", "move_speed": 30.0, "life": 90.0, "total_ele_res": 75.0 } },
                    { "price_ex": 58.0, "seller_hash": "s5", "is_instant": true, "is_online": true, "age_hours": 1.0, "features": { "category": "armour.boots", "move_speed": 30.0, "life": 90.0, "total_ele_res": 75.0 } }
                ]
            }
        ]
    });

    let out_str = estimate_from_json_snapshot(&snapshot.to_string()).expect("snapshot ok");
    let parsed: Vec<Value> = serde_json::from_str(&out_str).expect("valid json array");
    assert_eq!(parsed.len(), 1);
    let row = &parsed[0];
    assert_eq!(row["ok"], true);
    let fair = row["fair_ex"].as_f64().unwrap();
    assert!((45.0..=58.0).contains(&fair), "fair={fair}");
    assert_eq!(row["comp_count"], 5);
    assert_eq!(row["filtered_outliers"], 1);
    assert!(row["fixer_warning"].as_str().is_some());
}

#[test]
fn format_price_ex_handles_exalts_and_divines() {
    assert_eq!(format_price_ex(0.0, 100.0), "0 Ex");
    assert_eq!(format_price_ex(0.45, 100.0), "0.45 Ex");
    assert_eq!(format_price_ex(4.5, 100.0), "4.5 Ex");
    assert_eq!(format_price_ex(45.0, 100.0), "45 Ex");
    assert_eq!(format_price_ex(96.0, 100.0), "96 Ex");
    assert_eq!(format_price_ex(100.0, 100.0), "1 Div");
    assert_eq!(format_price_ex(150.0, 100.0), "1.5 Div");
    assert_eq!(format_price_ex(200.0, 100.0), "2 Div");
    assert_eq!(format_price_ex(12500.0, 100.0), "125 Div");
}

#[test]
fn loading_placeholder_builds_instant_offline_estimate_without_network() {
    let svc = PriceService::new(&PriceConfig::default());
    let clip = "\
Item Class: Boots
Rarity: Rare
Storm Stride
Expert Silk Slippers
--------
Energy Shield: 150 (augmented)
--------
Item Level: 80
--------
30% increased Movement Speed
+90 to maximum Life
+40% to Fire Resistance
";
    let est = svc.build_loading_placeholder(clip, "Standard", &PriceQueryOptions::default());
    assert!(est.loading);
    assert!(est.ok, "rare gear should get an instant offline estimate");
    assert_eq!(est.source, PriceSource::OfflineModel);
    assert!(est.quick_sell_ex > 0.0);
    assert!(est.quick_sell_ex <= est.fair_ex);
    assert!(est.fair_ex <= est.patient_ex);
    assert_eq!(est.confidence, PriceConfidence::Low);
    assert!(est.confidence_pct >= 20);
    assert!(!est.active_filters.is_empty());
    assert!(est.active_filters.iter().any(|f| f.is_anchor));

    // Unidentified items must NEVER get a fabricated offline estimate
    let unid = "\
Item Class: Boots
Rarity: Rare
Expert Silk Slippers
--------
Item Level: 80
--------
Unidentified
";
    let unid_est = svc.build_loading_placeholder(unid, "Standard", &PriceQueryOptions::default());
    assert!(unid_est.loading);
    assert!(!unid_est.ok);
    assert_eq!(unid_est.source, PriceSource::Trade2Comps);

    // Uniques must NEVER use the Rare offline model
    let uniq = "\
Item Class: Helmets
Rarity: Unique
Ezomyte Peak
Soldier Greathelm
--------
Armour: 138
--------
Item Level: 17
";
    let uniq_est = svc.build_loading_placeholder(uniq, "Standard", &PriceQueryOptions::default());
    assert!(uniq_est.loading);
    assert!(!uniq_est.ok);
    assert_eq!(uniq_est.source, PriceSource::Trade2Comps);
}

#[test]
fn try_cached_live_price_returns_live_hit_and_ignores_offline_entries() {
    let svc = PriceService::new(&PriceConfig::default());
    let clip = "\
Item Class: Boots
Rarity: Rare
Storm Stride
Expert Silk Slippers
--------
Item Level: 80
--------
30% increased Movement Speed
+90 to maximum Life
";
    let opts = PriceQueryOptions::default();
    assert!(svc.try_cached_live_price(clip, "Standard", &opts).is_none());

    let key = build_live_cache_key("Standard", clip, &opts);
    // Offline-model entries must never be served as cached live prices
    svc.put_live_cache(
        key.clone(),
        PriceEstimate {
            ok: true,
            loading: false,
            source: PriceSource::OfflineModel,
            fair_ex: 50.0,
            ..Default::default()
        },
    );
    assert!(svc.try_cached_live_price(clip, "Standard", &opts).is_none());

    // Real live Trade2 entries are served immediately as `"cache"`
    svc.put_live_cache(
        key,
        PriceEstimate {
            ok: true,
            loading: false,
            source: PriceSource::Trade2Comps,
            fair_ex: 120.0,
            comp_count: 9,
            ..Default::default()
        },
    );
    let hit = svc
        .try_cached_live_price(clip, "Standard", &opts)
        .expect("live cache entry must hit immediately");
    assert!(hit.ok);
    assert!(!hit.loading);
    assert_eq!(hit.source, PriceSource::Cache);
    assert!((hit.fair_ex - 120.0).abs() < 1e-9);
}

#[test]
fn price_service_build_wealth_cache_and_evaluate_sell() {
    let svc = PriceService::new(&PriceConfig::default());
    let tmp = std::env::temp_dir().join(format!(
        "poe2_overlay_test_build_wealth_{}.xml",
        std::process::id()
    ));
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Items activeItemSet="1">
<Item id="1">
  Rarity: RARE
  Rust Tread
  Bronze Greaves
  Armour: 48
  Item Level: 22
  Implicits: 0
  10% increased Movement Speed
  +28 to maximum Life
  +14% to Fire Resistance
</Item>
<ItemSet id="1" title="Default">
  <Slot name="Boots" itemId="1"/>
</ItemSet>
  </Items>
</PathOfBuilding2>"#;
    fs::write(&tmp, xml).unwrap();

    let w1 = svc.estimate_build_wealth(&tmp, "Standard");
    let w2 = svc.estimate_build_wealth(&tmp, "Standard");
    let _ = fs::remove_file(&tmp);

    assert_eq!(w1.valued_slots, 1);
    assert!((w1.effective_wealth_ex - w2.effective_wealth_ex).abs() < 1e-9);
    assert_eq!(w1.stage_label, "Campaign");

    let est = PriceEstimate {
        ok: true,
        loading: false,
        fair_ex: 2.0,
        divine_ex_rate: 100.0,
        ..Default::default()
    };
    let sd_bal = svc.evaluate_sell(false, Some(SlotDecision::Bad), &est, Some(&w1), None);
    assert!(sd_bal.should_sell);

    let uber_cfg = PriceConfig {
        sell_strictness: "uber_strict".to_string(),
        ..Default::default()
    };
    let sd_uber = svc.evaluate_sell(
        false,
        Some(SlotDecision::Bad),
        &est,
        Some(&w1),
        Some(&uber_cfg),
    );
    assert!(!sd_uber.should_sell);
}

#[test]
fn resolve_league_prefers_explicit_caller_and_try_live_rates_handles_missing_cache() {
    let cfg = PriceConfig {
        league: Some("Old Startup League".to_string()),
        same_base_default: true,
        instant_only_default: true,
        match_corrupted_default: true,
        default_min_roll_ratio: 0.85,
        ..Default::default()
    };
    let svc = PriceService::new(&cfg);
    assert_eq!(
        svc.resolve_league("Hot Reloaded League", false),
        "Hot Reloaded League"
    );
    assert_eq!(svc.resolve_league("", false), "Old Startup League");

    let d_opts = svc.default_query_options();
    assert!(d_opts.same_base);
    assert!(d_opts.instant_only);
    assert!(d_opts.match_corrupted);
    assert!((d_opts.min_roll_ratio - 0.85).abs() < 1e-9);

    // No cached snapshot for a nonexistent test league -> try_live_rates returns None
    assert!(
        svc.try_live_rates("__nonexistent_test_league_xyz__")
            .is_none()
    );
    // Cold cache miss schedules a cooldown-tracked background refresh attempt
    {
        let store = svc.economy.lock().unwrap();
        assert!(
            store
                .last_refresh_attempt
                .contains_key("__nonexistent_test_league_xyz__")
        );
    }
    assert_eq!(
        svc.live_rates("__nonexistent_test_league_xyz__"),
        (100.0, 3.0)
    );
}

#[test]
fn update_config_updates_query_options_and_clears_league_override() {
    let initial = PriceConfig {
        league: Some("Pinned Override League".to_string()),
        same_base_default: false,
        instant_only_default: false,
        match_corrupted_default: false,
        default_min_roll_ratio: 0.70,
        sell_strictness: "relaxed".to_string(),
        ..Default::default()
    };
    let svc = PriceService::new(&initial);
    assert_eq!(svc.resolve_league("", false), "Pinned Override League");
    let opts0 = svc.default_query_options();
    assert!(!opts0.same_base);
    assert!(!opts0.instant_only);
    assert!(!opts0.match_corrupted);
    assert!((opts0.min_roll_ratio - 0.70).abs() < 1e-9);

    let updated = PriceConfig {
        league: None,
        same_base_default: true,
        instant_only_default: true,
        match_corrupted_default: true,
        default_min_roll_ratio: 0.85,
        sell_strictness: "uber_strict".to_string(),
        ..Default::default()
    };
    svc.update_config(&updated);

    let opts1 = svc.default_query_options();
    assert!(opts1.same_base);
    assert!(opts1.instant_only);
    assert!(opts1.match_corrupted);
    assert!((opts1.min_roll_ratio - 0.85).abs() < 1e-9);

    // Clearing `league` override removes the stale pinned league immediately
    let resolved = svc.resolve_league("", false);
    assert_ne!(resolved, "Pinned Override League");
    assert!(!resolved.is_empty());

    // `evaluate_sell` without override picks up the live `uber_strict` setting
    let est = PriceEstimate {
        ok: true,
        loading: false,
        fair_ex: 50.0,
        divine_ex_rate: 100.0,
        ..Default::default()
    };
    let sd = svc.evaluate_sell(false, Some(SlotDecision::Bad), &est, None, None);
    assert_eq!(sd.strictness_label, "Uber Strict");
    assert!(!sd.should_sell);
}

#[test]
fn resolve_league_unverified_disk_never_blocks_live_detect_and_effective_league_works() {
    let svc = PriceService::new(&PriceConfig::default());

    // Simulate unverified disk fallback (`verified_live = false`) stored earlier during a
    // non-blocking call: MUST NOT block live detection when `allow_network_detect == true`.
    {
        let mut store = svc.economy.lock().unwrap();
        store.detected_league = Some(("Stale Last League".to_string(), Instant::now(), false));
    }
    assert_eq!(
        svc.resolve_league_inner(
            "",
            false,
            || panic!("must not call sync detect"),
            false,
            Duration::from_millis(5),
        ),
        "Stale Last League"
    );
    assert_eq!(
        svc.resolve_league_inner(
            "",
            true,
            || Ok("Live New League".to_string()),
            false,
            Duration::from_millis(5),
        ),
        "Live New League"
    );
    // Once verified live, fresh TTL short-circuits without calling detect again
    assert_eq!(
        svc.resolve_league_inner(
            "",
            true,
            || panic!("fresh live league should cache"),
            false,
            Duration::from_millis(5),
        ),
        "Live New League"
    );
    assert_eq!(svc.effective_league(""), "Live New League");
    assert_eq!(
        svc.effective_league("Explicit Override"),
        "Explicit Override"
    );
}

#[test]
fn offline_boot_background_league_detect_recovers_with_cooldown_and_single_flight() {
    let svc = PriceService::new(&PriceConfig::default());
    // Simulate failed offline boot detect (records cooldown, does NOT mark verified_live)
    let _ = svc.resolve_league_inner(
        "",
        true,
        || Err(EconomyError::InvalidData("offline at boot".to_string())),
        false,
        Duration::from_millis(5),
    );
    {
        let store = svc.economy.lock().unwrap();
        assert!(
            store
                .detected_league
                .as_ref()
                .is_none_or(|(_, _, live)| !*live),
            "failed offline detect must not pin verified_live=true"
        );
        assert!(store.last_league_detect_attempt.is_some());
    }

    // Immediately within 60s cooldown -> background spawn is throttled
    assert!(!svc.spawn_background_league_detect_with(|| Ok("Should Not Run".into()), false));

    // After 60s cooldown elapses -> single-flight background detect recovers live league!
    {
        let mut store = svc.economy.lock().unwrap();
        store.last_league_detect_attempt =
            Some(Instant::now() - Duration::from_secs(LEAGUE_DETECT_RETRY_SECS + 1));
    }
    assert!(
        svc.spawn_background_league_detect_with(|| Ok("Recovered Live League".to_string()), false)
    );
    // Poll briefly for deterministic mock closure to complete (no network I/O)
    for _ in 0..250 {
        if svc.effective_league("") == "Recovered Live League" {
            break;
        }
        thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(svc.effective_league(""), "Recovered Live League");
}

#[test]
fn ensure_trade_stats_honors_backoff_after_cold_start_failure() {
    let svc = PriceService::new(&PriceConfig::default());
    {
        let mut guard = svc.trade_stats.lock().unwrap();
        *guard = None;
    }
    let t0 = Instant::now();
    let mut calls = 0usize;

    // Cold start fails -> returns builtin fallback (`loaded_from_api == false`) with 5m backoff
    let idx1 = svc.ensure_trade_stats_with(t0, || {
        calls += 1;
        TradeStatsIndex::builtin_fallback()
    });
    assert!(!idx1.loaded_from_api);
    assert_eq!(calls, 1);

    // Retry 30s later MUST honor 5-minute backoff even though `!loaded_from_api`!
    let idx2 = svc.ensure_trade_stats_with(t0 + Duration::from_secs(30), || {
        calls += 1;
        TradeStatsIndex::builtin_fallback()
    });
    assert!(!idx2.loaded_from_api);
    assert_eq!(
        calls, 1,
        "backoff must prevent hammering failing /data/stats"
    );

    // After 5m backoff expires -> retries cleanly!
    let _idx3 = svc.ensure_trade_stats_with(
        t0 + Duration::from_secs(STATS_RETRY_BACKOFF_SECS + 5),
        || {
            calls += 1;
            TradeStatsIndex::builtin_fallback()
        },
    );
    assert_eq!(calls, 2);
}

#[test]
fn try_live_rates_returns_none_when_currency_rates_are_not_live() {
    let svc = PriceService::new(&PriceConfig::default());
    let league = "__test_partial_outage_league__";
    let now_ep = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    {
        let mut store = svc.economy.lock().unwrap();
        store.snapshots.insert(
            league.to_lowercase(),
            Arc::new(EconomySnapshot {
                league: league.to_string(),
                fetched_epoch: now_ep,
                divine_ex_rate: 100.0,
                chaos_ex_rate: 3.0,
                currency_rates_live: false,
                ..Default::default()
            }),
        );
    }
    assert!(
        svc.try_live_rates(league).is_none(),
        "fabricated 100/3 rates from partial poe.ninja outage must not override user config"
    );

    {
        let mut store = svc.economy.lock().unwrap();
        store.snapshots.insert(
            league.to_lowercase(),
            Arc::new(EconomySnapshot {
                league: league.to_string(),
                fetched_epoch: now_ep,
                divine_ex_rate: 315.0,
                chaos_ex_rate: 11.0,
                currency_rates_live: true,
                ..Default::default()
            }),
        );
    }
    assert_eq!(svc.try_live_rates(league), Some((315.0, 11.0)));
}

#[test]
fn sync_resolve_league_and_ensure_economy_snapshot_honor_cooldown_and_single_flight() {
    let svc = PriceService::new(&PriceConfig::default());

    // 1. Synchronous `resolve_league_inner(..., true, ..., false)` honors 60s retry cooldown
    let test_wait = Duration::from_millis(5);
    let mut league_calls = 0usize;
    let _ = svc.resolve_league_inner(
        "",
        true,
        || {
            league_calls += 1;
            Err(EconomyError::InvalidData("upstream timeout".to_string()))
        },
        false,
        test_wait,
    );
    assert_eq!(league_calls, 1);

    // Immediate retry within 60s MUST be skipped (no 8s outage stall!)
    let _ = svc.resolve_league_inner(
        "",
        true,
        || {
            league_calls += 1;
            Ok("Should Not Run Yet".to_string())
        },
        false,
        test_wait,
    );
    assert_eq!(
        league_calls, 1,
        "synchronous resolve_league must honor 60s retry cooldown"
    );

    // After cooldown expires, single-flight flag `detecting_league = true` still suppresses duplicate calls
    {
        let mut store = svc.economy.lock().unwrap();
        store.last_league_detect_attempt =
            Some(Instant::now() - Duration::from_secs(LEAGUE_DETECT_RETRY_SECS + 1));
        store.detecting_league = true;
    }
    let _ = svc.resolve_league_inner(
        "",
        true,
        || {
            league_calls += 1;
            Ok("Should Not Run While In Flight".to_string())
        },
        false,
        test_wait,
    );
    assert_eq!(
        league_calls, 1,
        "synchronous resolve_league must honor detecting_league single-flight guard"
    );

    // Clearing single-flight flag allows recovery once cooldown has elapsed
    {
        let mut store = svc.economy.lock().unwrap();
        store.detecting_league = false;
    }
    let recovered = svc.resolve_league_inner(
        "",
        true,
        || {
            league_calls += 1;
            Ok("Recovered Sync League".to_string())
        },
        false,
        test_wait,
    );
    assert_eq!(league_calls, 2);
    assert_eq!(recovered, "Recovered Sync League");

    // 2. Synchronous `ensure_economy_snapshot_with` honors 60s retry cooldown & single-flight
    let test_league = "__test_sync_backoff_league__";
    let test_key = test_league.to_lowercase();
    let mut econ_calls = 0usize;

    let snap1 = svc.ensure_economy_snapshot_with(
        test_league,
        |_| {
            econ_calls += 1;
            Err(EconomyError::InvalidData(
                "poe.ninja + poe2scout down".to_string(),
            ))
        },
        test_wait,
    );
    assert_eq!(econ_calls, 1);
    assert_eq!(snap1.fetched_epoch, 0);

    // Immediate second call within 60s MUST NOT re-invoke network fetch!
    let _snap2 = svc.ensure_economy_snapshot_with(
        test_league,
        |_| {
            econ_calls += 1;
            Err(EconomyError::InvalidData(
                "must not stall again".to_string(),
            ))
        },
        test_wait,
    );
    assert_eq!(
        econ_calls, 1,
        "ensure_economy_snapshot must honor 60s retry cooldown after outage"
    );

    // Single-flight guard suppresses duplicate fetch even after cooldown expires
    {
        let mut store = svc.economy.lock().unwrap();
        store.last_refresh_attempt.insert(
            test_key.clone(),
            Instant::now() - Duration::from_secs(ECONOMY_REFRESH_RETRY_SECS + 1),
        );
        store.refreshing.insert(test_key.clone());
    }
    let _snap3 = svc.ensure_economy_snapshot_with(
        test_league,
        |_| {
            econ_calls += 1;
            Err(EconomyError::InvalidData(
                "must not bypass refreshing single-flight".to_string(),
            ))
        },
        test_wait,
    );
    assert_eq!(
        econ_calls, 1,
        "ensure_economy_snapshot must honor refreshing single-flight guard"
    );

    // Releasing single-flight allows retry; returning a stale snapshot also enforces cooldown
    {
        let mut store = svc.economy.lock().unwrap();
        store.refreshing.remove(&test_key);
    }
    let stale_snap = svc.ensure_economy_snapshot_with(
        test_league,
        |l| {
            econ_calls += 1;
            Ok(EconomySnapshot {
                league: l.to_string(),
                fetched_epoch: 1, // stale!
                divine_ex_rate: 250.0,
                chaos_ex_rate: 8.0,
                ..Default::default()
            })
        },
        test_wait,
    );
    assert_eq!(econ_calls, 2);
    assert!((stale_snap.divine_ex_rate - 250.0).abs() < 1e-6);

    // Immediate call after stale fallback returns cached stale snapshot without re-fetching
    let cached_stale = svc.ensure_economy_snapshot_with(
        test_league,
        |_| {
            econ_calls += 1;
            Err(EconomyError::InvalidData(
                "must not re-fetch within 60s of stale fallback".to_string(),
            ))
        },
        test_wait,
    );
    assert_eq!(econ_calls, 2);
    assert!((cached_stale.divine_ex_rate - 250.0).abs() < 1e-6);
}

#[test]
fn price_item_live_rejects_non_equipment_without_trade_wildcard_and_keeps_poe_ninja_hits() {
    let svc = PriceService::new(&PriceConfig::default());
    let league = "__test_wildcard_guard_league__";
    let now_ep = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();

    // Seed a fresh in-memory EconomySnapshot so tests perform zero network I/O.
    let mut snap = EconomySnapshot {
        league: league.to_string(),
        fetched_epoch: now_ep,
        divine_ex_rate: 250.0,
        chaos_ex_rate: 8.0,
        currency_rates_live: true,
        ..Default::default()
    };
    snap.exchange_items.insert(
        "divine orb".to_string(),
        economy::ExchangeItemEntry {
            name: "Divine Orb".to_string(),
            price_ex: 250.0,
            trend_7d_pct: Some(2.5),
            volume: 500.0,
            category: "Currency".to_string(),
            image_url: None,
        },
    );
    {
        let mut store = svc.economy.lock().unwrap();
        store
            .snapshots
            .insert(league.to_lowercase(), Arc::new(snap));
    }

    // Indexed currency still resolves cleanly via poe.ninja.
    let divine_clip = "Item Class: Stackable Currency\nRarity: Currency\nDivine Orb\n--------\nStack Size: 2/20\n";
    let div_est = svc.price_item_live(divine_clip, league, PriceQueryOptions::default());
    assert!(div_est.ok);
    assert_eq!(div_est.source, PriceSource::PoeNinja);
    assert!((div_est.fair_ex - 250.0).abs() < 1e-6);
    assert_eq!(div_est.stack_size, Some(2));

    // Carved Skill Gem, Djinn Barya, Inscribed Ultimatum, Magic Sanctum Relic, unindexed
    // currency, and invalid text return clean `ok: false` without touching Trade2 API.
    for clip in [
        "Item Class: Skill Gems\nRarity: Gem\nSpark\n--------\nLevel: 20\n",
        "Item Class: Trial Coins\nRarity: Currency\nDjinn Barya\n--------\nArea Level: 80\n",
        "Item Class: Inscribed Ultimatum\nRarity: Currency\nInscribed Ultimatum\n--------\nArea Level: 80\n",
        "Item Class: Relics\nRarity: Magic\nBountiful Urn Relic of the Seal\n",
        "Item Class: Stackable Currency\nRarity: Currency\nUnindexed Mystery Orb\n",
        "not a poe item at all",
    ] {
        let est = svc.price_item_live(clip, league, PriceQueryOptions::default());
        assert!(!est.ok, "must return ok=false for {clip}");
        assert!(!est.loading);
        assert!(
            est.error.as_deref().is_some_and(|e| !e.is_empty()),
            "must include clear error message for {clip}"
        );
        assert!(est.comps.is_empty());
        assert!(est.active_filters.is_empty());
    }
}

#[test]
fn try_instant_economy_price_populates_reforge_ev_for_stackables_and_waystones_only() {
    let svc = PriceService::new(&PriceConfig::default());
    let league = "__test_reforge_ev_league__";
    let now_ep = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();

    let mut snap = EconomySnapshot {
        league: league.to_string(),
        fetched_epoch: now_ep,
        divine_ex_rate: 300.0,
        chaos_ex_rate: 12.0,
        currency_rates_live: true,
        ..Default::default()
    };
    for (name, price, cat) in [
        ("Diluted Liquid Greed", 2.0, "Delirium"),
        ("Liquid Paranoia", 8.2, "Delirium"),
        ("Waystone (Tier 14)", 1.0, "Waystones"),
        ("Waystone (Tier 15)", 4.5, "Waystones"),
    ] {
        snap.exchange_items.insert(
            name.to_lowercase(),
            economy::ExchangeItemEntry {
                name: name.to_string(),
                price_ex: price,
                trend_7d_pct: None,
                volume: 50.0,
                category: cat.to_string(),
                image_url: None,
            },
        );
    }
    snap.uniques.insert(
        "headhunter".to_string(),
        vec![economy::UniqueItemEntry {
            name: "Headhunter".to_string(),
            base_type: "Heavy Belt".to_string(),
            price_ex: 12_000.0,
            trend_7d_pct: None,
            quantity: 20,
            image_url: None,
        }],
    );
    {
        let mut store = svc.economy.lock().unwrap();
        store
            .snapshots
            .insert(league.to_lowercase(), Arc::new(snap));
    }

    // Stackable Liquid Emotion populates reforge_ev
    let emo_clip = "Item Class: Stackable Currency\nRarity: Currency\nDiluted Liquid Greed\n--------\nStack Size: 6/10\n";
    let emo_est = svc
        .try_instant_economy_price(emo_clip, league)
        .expect("emotion hit");
    let ev = emo_est.reforge_ev.as_ref().expect("reforge_ev populated");
    assert_eq!(ev.output_name, "Liquid Paranoia");
    assert!(ev.profitable);

    // Uncorrupted Rare Waystone resolves via base name and populates Tier 14 -> Tier 15 reforge_ev
    let ws_clip = "Item Class: Waystones\nRarity: Rare\nBlighted Path\nWaystone (Tier 14)\n";
    let ws_est = svc
        .try_instant_economy_price(ws_clip, league)
        .expect("waystone hit");
    let ws_ev = ws_est.reforge_ev.as_ref().expect("waystone reforge_ev");
    assert_eq!(ws_ev.output_name, "Waystone (Tier 15)");
    assert!(ws_ev.profitable);
    assert!(ws_est.ange_safety.is_none());

    // Corrupted / Twice Corrupted / Mirrored / Sanctified Waystones MUST suppress reforge_ev
    for flag in ["Corrupted", "Twice Corrupted", "Mirrored", "Sanctified"] {
        let locked_ws = format!(
            "Item Class: Waystones\nRarity: Rare\nBlighted Path\nWaystone (Tier 14)\n--------\n{flag}\n"
        );
        let locked_est = svc
            .try_instant_economy_price(&locked_ws, league)
            .expect("locked waystone hit");
        assert!(
            locked_est.reforge_ev.is_none(),
            "{flag} waystone must suppress reforge_ev"
        );
    }
    // Non-ASCII flavor / Note: lines containing "Corrupted" must NOT panic or false-positive
    let noted_ws = "Item Class: Waystones\nRarity: Rare\nBlighted Path\nWaystone (Tier 14)\n--------\n“ÄÖÜ”\nNote: ~price 2 exalted\nCorrupted\n";
    assert!(
        svc.try_instant_economy_price(noted_ws, league)
            .expect("noted waystone hit")
            .reforge_ev
            .is_some()
    );

    // Unique gear keeps reforge_ev == None AND computes initial Ange Safety!
    let uniq_clip = "Item Class: Belts\nRarity: Unique\nHeadhunter\nHeavy Belt\n";
    let uniq_est = svc
        .try_instant_economy_price(uniq_clip, league)
        .expect("unique hit");
    assert!(uniq_est.reforge_ev.is_none());
    let uniq_ange = uniq_est
        .ange_safety
        .as_ref()
        .expect("initial Unique economy price must populate ange_safety");
    assert!(uniq_ange.safe_floor_ex > 0.0);

    // cached_snapshot returns the exact in-memory Arc<EconomySnapshot>
    let snap_a = svc.cached_snapshot(league).expect("cached snapshot a");
    let snap_b = svc.cached_snapshot(league).expect("cached snapshot b");
    assert!(Arc::ptr_eq(&snap_a, &snap_b));
}

#[test]
fn compute_ange_safety_protects_safe_floor_and_skips_currency_and_unpriced_placeholders() {
    let boots = "\
Item Class: Boots
Rarity: Rare
Bramble Pace
Expert Silk Slippers
--------
Energy Shield: 110
--------
Item Level: 78
--------
20% increased Movement Speed
+65 to maximum Life
+28% to Fire Resistance
";
    // High-confidence normal rare: safe_floor_ex = max(quick_sell_ex, fair_ex * 0.85)
    let est_hi = PriceEstimate {
        ok: true,
        loading: false,
        rarity: ItemRarity::Rare,
        divine_ex_rate: 100.0,
        quick_sell_ex: 60.0,
        fair_ex: 100.0,
        patient_ex: 110.0,
        confidence: PriceConfidence::High,
        ..Default::default()
    };
    let info_hi = compute_ange_safety(boots, &est_hi).expect("gear gets ange safety");
    assert!(!info_hi.is_meta_sleeper);
    assert!(info_hi.sleeper_reasons.is_empty());
    assert!(
        (info_hi.safe_floor_ex - 85.0).abs() < 1e-6,
        "quick_sell 60 must be raised to 85% of fair (85), got {}",
        info_hi.safe_floor_ex
    );
    assert!(
        (info_hi.patient_list_ex - 110.0).abs() < 1e-6,
        "patient_list preserves patient_ex (110) when above safe_floor * 1.15 (97.75), got {}",
        info_hi.patient_list_ex
    );
    assert!(info_hi.fixer_callout.is_none());

    // When patient_ex is below safe_floor * 1.15, patient_list_ex lifts to safe_floor * 1.15
    let mut est_tight = est_hi.clone();
    est_tight.patient_ex = 90.0;
    let info_tight = compute_ange_safety(boots, &est_tight).expect("tight patient safety");
    assert!(
        (info_tight.patient_list_ex - 85.0 * 1.15).abs() < 1e-6,
        "patient_list must be >= safe_floor * 1.15 (97.75), got {}",
        info_tight.patient_list_ex
    );

    // Low-confidence rare raises floor conservatively to fair_ex.max(quick_sell_ex)
    let mut est_low = est_hi.clone();
    est_low.confidence = PriceConfidence::Low;
    let info_low = compute_ange_safety(boots, &est_low).expect("low conf ange safety");
    assert!((info_low.safe_floor_ex - 100.0).abs() < 1e-6);
    assert!((info_low.patient_list_ex - 115.0).abs() < 1e-6);

    // Loading offline estimate with valid price (`ok && fair_ex > 0`) DOES compute ange_safety,
    // while unpriced loading placeholder (`!ok` / `fair_ex == 0`) and currency/stackables return None.
    let mut est_loading_priced = est_hi.clone();
    est_loading_priced.loading = true;
    assert!(compute_ange_safety(boots, &est_loading_priced).is_some());

    let est_loading_unpriced = PriceEstimate {
        ok: false,
        loading: true,
        fair_ex: 0.0,
        ..Default::default()
    };
    assert!(compute_ange_safety(boots, &est_loading_unpriced).is_none());

    let divine_clip = "Item Class: Stackable Currency\nRarity: Currency\nDivine Orb\n--------\nStack Size: 4/20\n";
    let est_curr = PriceEstimate {
        ok: true,
        loading: false,
        rarity: ItemRarity::Currency,
        fair_ex: 250.0,
        stack_size: Some(4),
        ..Default::default()
    };
    assert!(compute_ange_safety(divine_clip, &est_curr).is_none());

    // Empty / unknown / non-offline-model categories return None unless Unique
    let unknown_non_unique = "Item Class: Trial Coins\nRarity: Normal\nDjinn Barya\n";
    assert!(compute_ange_safety(unknown_non_unique, &est_hi).is_none());
    let missing_class = "Rarity: Rare\nMystery Item\nMystery Base\n";
    assert!(compute_ange_safety(missing_class, &est_hi).is_none());

    let unique_flask =
        "Item Class: Life Flasks\nRarity: Unique\nOlroth's Resolve\nUltimate Life Flask\n";
    let est_uniq = PriceEstimate {
        ok: true,
        loading: false,
        rarity: ItemRarity::Unique,
        fair_ex: 300.0,
        ..Default::default()
    };
    assert!(compute_ange_safety(unique_flask, &est_uniq).is_some());
}

#[test]
fn compute_ange_safety_detects_cross_build_meta_sleepers_and_ignores_mundane_junk() {
    let base_est = PriceEstimate {
        ok: true,
        loading: false,
        rarity: ItemRarity::Rare,
        divine_ex_rate: 100.0,
        quick_sell_ex: 70.0,
        fair_ex: 100.0,
        patient_ex: 130.0,
        confidence: PriceConfidence::High,
        ..Default::default()
    };

    // 1. +5 Lightning Skills wand
    let wand = "\
Item Class: Wands
Rarity: Rare
Storm Song
Siphoning Wand
--------
Item Level: 81
--------
+5 to Level of all Lightning Spell Skills
22% increased Cast Speed
";
    let wand_info = compute_ange_safety(wand, &base_est).expect("wand safety");
    assert!(wand_info.is_meta_sleeper);
    assert!(
        wand_info
            .sleeper_reasons
            .iter()
            .any(|r| r.contains("+5") && r.contains("Lightning")),
        "reasons={:?}",
        wand_info.sleeper_reasons
    );
    // Meta sleeper raises safe floor conservatively to fair_ex even when confidence == HIGH
    assert!((wand_info.safe_floor_ex - 100.0).abs() < 1e-6);

    // 2. 35% Movement Speed boots
    let boots_35 = "\
Item Class: Boots
Rarity: Rare
Tempest Treads
Expert Silk Slippers
--------
Energy Shield: 120
--------
Item Level: 82
--------
35% increased Movement Speed
+72 to maximum Life
";
    let boots_info = compute_ange_safety(boots_35, &base_est).expect("boots safety");
    assert!(boots_info.is_meta_sleeper);
    assert!(
        boots_info
            .sleeper_reasons
            .iter()
            .any(|r| r.contains("35%") && r.contains("Movement Speed")),
        "reasons={:?}",
        boots_info.sleeper_reasons
    );

    // 3. 56 Spirit Body Armour
    let chest_spirit = "\
Item Class: Body Armours
Rarity: Rare
Soul Shroud
Expert Waxed Jacket
--------
Evasion Rating: 420
Energy Shield: 180
--------
Item Level: 80
--------
+56 to Spirit
+80 to maximum Life
";
    let chest_info = compute_ange_safety(chest_spirit, &base_est).expect("chest safety");
    assert!(chest_info.is_meta_sleeper);
    assert!(
        chest_info
            .sleeper_reasons
            .iter()
            .any(|r| r.contains("56") && r.contains("Spirit")),
        "reasons={:?}",
        chest_info.sleeper_reasons
    );

    // 4. High local defenses, High 2H weapon DPS (>= 650) + Dual Crit, and Triple Res + Life
    let es_chest = "\
Item Class: Body Armours
Rarity: Rare
Aegis Mantle
Expert Hexer's Robe
--------
Energy Shield: 520 (augmented)
--------
Item Level: 82
--------
+38% to Fire Resistance
+34% to Cold Resistance
+31% to Lightning Resistance
+98 to maximum Life
";
    let es_info = compute_ange_safety(es_chest, &base_est).expect("es chest safety");
    assert!(es_info.is_meta_sleeper);
    assert!(
        es_info
            .sleeper_reasons
            .iter()
            .any(|r| r.contains("520 Energy Shield"))
    );
    assert!(
        es_info
            .sleeper_reasons
            .iter()
            .any(|r| r.contains("Ele Res") && r.contains("98 Life"))
    );

    let crit_bow = "\
Item Class: Bows
Rarity: Rare
Doom Fletcher
Expert Dualstring Bow
--------
Physical Damage: 300-600 (augmented)
Attacks per Second: 1.50 (augmented)
--------
Item Level: 82
--------
+44% to Critical Damage Bonus
+3.80% to Critical Hit Chance
";
    let bow_info = compute_ange_safety(crit_bow, &base_est).expect("bow safety");
    assert!(bow_info.is_meta_sleeper);
    assert!(bow_info.sleeper_reasons.iter().any(|r| r.contains("pDPS")));
    assert!(
        bow_info
            .sleeper_reasons
            .iter()
            .any(|r| r.contains("Crit Damage Bonus"))
    );

    // 5. Mundane junk + base Spirit: 100 Sceptre must return is_meta_sleeper == false
    let junk_ring = "\
Item Class: Rings
Rarity: Rare
Dull Band
Iron Ring
--------
Item Level: 68
--------
+24 to maximum Life
+14% to Fire Resistance
+11% to Cold Resistance
+9 to Light Radius
";
    let junk_info = compute_ange_safety(junk_ring, &base_est).expect("junk safety");
    assert!(
        !junk_info.is_meta_sleeper,
        "mundane junk should not trigger sleeper: {:?}",
        junk_info.sleeper_reasons
    );

    let plain_sceptre = "\
Item Class: Sceptres
Rarity: Rare
Rusted Cane
Omen Sceptre
--------
Spirit: 100
--------
Item Level: 72
--------
+18 to Intelligence
+22 to maximum Mana
";
    let scep_info = compute_ange_safety(plain_sceptre, &base_est).expect("sceptre safety");
    assert!(
        !scep_info.is_meta_sleeper,
        "base Spirit: 100 sceptre without extra Spirit must not trigger sleeper: {:?}",
        scep_info.sleeper_reasons
    );
}

#[test]
fn meta_sleeper_slot_aware_thresholds_prevent_false_positives_and_catch_chase_rolls() {
    let base_est = PriceEstimate {
        ok: true,
        loading: false,
        rarity: ItemRarity::Rare,
        divine_ex_rate: 100.0,
        quick_sell_ex: 70.0,
        fair_ex: 100.0,
        patient_ex: 130.0,
        confidence: PriceConfidence::High,
        ..Default::default()
    };
    let is_sleeper = |clip: &str| {
        compute_ange_safety(clip, &base_est)
            .expect("valid gear")
            .is_meta_sleeper
    };

    // 1. Slot-aware +Skills
    assert!(is_sleeper(
        "Item Class: Amulets\nRarity: Rare\nA\nSolar Amulet\n--------\n+3 to Level of all Projectile Skills\n"
    ));
    assert!(!is_sleeper(
        "Item Class: Amulets\nRarity: Rare\nA\nSolar Amulet\n--------\n+2 to Level of all Projectile Skills\n"
    ));
    assert!(is_sleeper(
        "Item Class: Wands\nRarity: Rare\nW\nSiphoning Wand\n--------\n+3 to Level of all Spell Skills\n"
    ));
    assert!(!is_sleeper(
        "Item Class: Wands\nRarity: Rare\nW\nSiphoning Wand\n--------\n+3 to Level of all Lightning Spell Skills\n"
    ));
    assert!(is_sleeper(
        "Item Class: Wands\nRarity: Rare\nW\nSiphoning Wand\n--------\n+4 to Level of all Lightning Spell Skills\n"
    ));
    assert!(is_sleeper(
        "Item Class: Gloves\nRarity: Rare\nG\nExpert Moulded Mitts\n--------\n+2 to Level of all Melee Skills\n"
    ));
    assert!(!is_sleeper(
        "Item Class: Gloves\nRarity: Rare\nG\nExpert Moulded Mitts\n--------\n+1 to Level of all Melee Skills\n"
    ));
    assert!(is_sleeper(
        "Item Class: Helmets\nRarity: Rare\nH\nExpert Feathered Tiara\n--------\n+2 to Level of all Minion Skills\n"
    ));
    assert!(!is_sleeper(
        "Item Class: Staves\nRarity: Rare\nS\nChiming Staff\n--------\n+4 to Level of all Fire Spell Skills\n"
    ));
    assert!(is_sleeper(
        "Item Class: Staves\nRarity: Rare\nS\nChiming Staff\n--------\n+5 to Level of all Fire Spell Skills\n"
    ));
    assert!(!is_sleeper(
        "Item Class: Two Hand Maces\nRarity: Rare\nM\nExpert Cultist Greathammer\n--------\n+4 to Level of all Melee Skills\n"
    ));
    assert!(is_sleeper(
        "Item Class: Two Hand Maces\nRarity: Rare\nM\nExpert Cultist Greathammer\n--------\n+5 to Level of all Melee Skills\n"
    ));

    // 2. Amulet Spirit >= 47, ES + Int, Evasion Chest >= 1200, Shield ES >= 200 & Armour >= 750
    assert!(is_sleeper(
        "Item Class: Amulets\nRarity: Rare\nA\nSolar Amulet\n--------\n+47 to Spirit\n"
    ));
    assert!(!is_sleeper(
        "Item Class: Amulets\nRarity: Rare\nA\nSolar Amulet\n--------\n+46 to Spirit\n"
    ));
    assert!(is_sleeper(
        "Item Class: Helmets\nRarity: Rare\nH\nExpert Tiara\n--------\nEnergy Shield: 210\n--------\n+32 to Intelligence\n"
    ));
    assert!(!is_sleeper(
        "Item Class: Helmets\nRarity: Rare\nH\nExpert Tiara\n--------\nEnergy Shield: 210\n--------\n+20 to Intelligence\n"
    ));
    assert!(is_sleeper(
        "Item Class: Body Armours\nRarity: Rare\nC\nExpert Studded Vest\n--------\nEvasion Rating: 1250\n"
    ));
    assert!(!is_sleeper(
        "Item Class: Body Armours\nRarity: Rare\nC\nExpert Studded Vest\n--------\nEvasion Rating: 1050\n"
    ));
    assert!(is_sleeper(
        "Item Class: Shields\nRarity: Rare\nS\nExpert Crest Shield\n--------\nEnergy Shield: 210\n"
    ));
    assert!(!is_sleeper(
        "Item Class: Shields\nRarity: Rare\nS\nExpert Tower Shield\n--------\nArmour: 600\n"
    ));
    assert!(is_sleeper(
        "Item Class: Shields\nRarity: Rare\nS\nExpert Tower Shield\n--------\nArmour: 780\n"
    ));

    // 3. Boots: 35% solo OR 30% + support (bare 30% MS must NOT trigger)
    assert!(is_sleeper(
        "Item Class: Boots\nRarity: Rare\nB\nGreaves\n--------\n35% increased Movement Speed\n"
    ));
    assert!(!is_sleeper(
        "Item Class: Boots\nRarity: Rare\nB\nGreaves\n--------\n30% increased Movement Speed\n+12 to Light Radius\n"
    ));
    assert!(is_sleeper(
        "Item Class: Boots\nRarity: Rare\nB\nGreaves\n--------\n30% increased Movement Speed\n+75 to maximum Life\n"
    ));
    assert!(is_sleeper(
        "Item Class: Boots\nRarity: Rare\nB\nGreaves\n--------\n30% increased Movement Speed\n22% increased Rarity of Items found\n"
    ));

    // 4. Rings Chaos Res requires Life/ES or total_ele_res >= 65
    assert!(!is_sleeper(
        "Item Class: Rings\nRarity: Rare\nR\nAmethyst Ring\n--------\n+13% to Chaos Resistance (implicit)\n--------\n+25% to Chaos Resistance\n+38% to Fire Resistance\n"
    ));
    assert!(is_sleeper(
        "Item Class: Rings\nRarity: Rare\nR\nAmethyst Ring\n--------\n+13% to Chaos Resistance (implicit)\n--------\n+25% to Chaos Resistance\n+38% to Fire Resistance\n+70 to maximum Life\n"
    ));
    assert!(is_sleeper(
        "Item Class: Rings\nRarity: Rare\nR\nAmethyst Ring\n--------\n+13% to Chaos Resistance (implicit)\n--------\n+25% to Chaos Resistance\n+38% to Fire Resistance\n+30% to Cold Resistance\n"
    ));

    // 5. Split 1H (>= 400) vs 2H (>= 650) weapon DPS
    assert!(is_sleeper(
        "Item Class: One Hand Maces\nRarity: Rare\nM\nExpert Brigand Mace\n--------\nPhysical Damage: 200-360\nAttacks per Second: 1.50\n"
    ));
    assert!(!is_sleeper(
        "Item Class: One Hand Maces\nRarity: Rare\nM\nExpert Brigand Mace\n--------\nPhysical Damage: 180-300\nAttacks per Second: 1.50\n"
    ));
    assert!(!is_sleeper(
        "Item Class: Two Hand Maces\nRarity: Rare\nM\nExpert Greathammer\n--------\nPhysical Damage: 250-450\nAttacks per Second: 1.40\n"
    ));
    assert!(is_sleeper(
        "Item Class: Two Hand Maces\nRarity: Rare\nM\nExpert Greathammer\n--------\nPhysical Damage: 360-600\nAttacks per Second: 1.40\n"
    ));

    // 6. Meaningful Crit Chance (>= 25% inc or >= +2.5% base) + slot-scaled Crit Damage Bonus
    assert!(is_sleeper(
        "Item Class: Amulets\nRarity: Rare\nA\nSolar Amulet\n--------\n+26% to Critical Damage Bonus\n28% increased Critical Hit Chance\n"
    ));
    assert!(!is_sleeper(
        "Item Class: Amulets\nRarity: Rare\nA\nSolar Amulet\n--------\n+26% to Critical Damage Bonus\n15% increased Critical Hit Chance\n"
    ));
    assert!(!is_sleeper(
        "Item Class: Bows\nRarity: Rare\nB\nDualstring Bow\n--------\n+32% to Critical Damage Bonus\n+3.50% to Critical Hit Chance\n"
    ));
    assert!(!is_sleeper(
        "Item Class: Bows\nRarity: Rare\nB\nDualstring Bow\n--------\n+45% to Critical Damage Bonus\n+1.80% to Critical Hit Chance\n"
    ));
    assert!(is_sleeper(
        "Item Class: Bows\nRarity: Rare\nB\nDualstring Bow\n--------\n+42% to Critical Damage Bonus\n+2.60% to Critical Hit Chance\n"
    ));
}

#[test]
fn compute_ange_safety_formats_fixer_callout_and_offline_loading_preserves_safety() {
    let ring = "\
Item Class: Rings
Rarity: Rare
Viper Loop
Amethyst Ring
--------
Item Level: 80
--------
+13% to Chaos Resistance (implicit)
--------
+25% to Chaos Resistance
+38% to Fire Resistance
+75 to maximum Life
";
    let est = PriceEstimate {
        ok: true,
        loading: false,
        rarity: ItemRarity::Rare,
        divine_ex_rate: 100.0,
        quick_sell_ex: 130.0,
        fair_ex: 150.0,
        patient_ex: 190.0,
        confidence: PriceConfidence::High,
        instant_count: 2,
        filtered_outliers: 3,
        fixer_warning: Some("Filtered 2 likely price-fixer(s)".to_string()),
        comps: vec![
            ComparableListing {
                price_ex: 25.0,
                is_instant: false,
                rejected_reason: Some("Likely price-fixer (stale/AFK lowball)".to_string()),
                ..Default::default()
            },
            ComparableListing {
                price_ex: 30.0,
                is_instant: false,
                rejected_reason: Some("Outlier (lowball tail)".to_string()),
                ..Default::default()
            },
            ComparableListing {
                price_ex: 9999.0,
                is_instant: false,
                rejected_reason: Some("Outlier (extreme high listing)".to_string()),
                ..Default::default()
            },
            // Inferior outlier surviving instant comp (< 150 * 0.75 = 112.5) must be skipped
            ComparableListing {
                price_ex: 40.0,
                is_instant: true,
                rejected_reason: None,
                ..Default::default()
            },
            ComparableListing {
                price_ex: 140.0,
                is_instant: true,
                rejected_reason: None,
                ..Default::default()
            },
            ComparableListing {
                price_ex: 165.0,
                is_instant: true,
                rejected_reason: None,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let info = compute_ange_safety(ring, &est).expect("ange safety");
    assert!(
        info.is_meta_sleeper,
        "Chaos + Ele Res + Life sleeper expected"
    );
    assert_eq!(
        info.fixer_callout.as_deref(),
        Some("2 fake/lowball listings stripped · real Instant floor: 1.4 Div")
    );

    // When instant_count == 0, callout uses "est. safe floor" instead of "real Instant floor"
    let mut est_no_instant = est.clone();
    est_no_instant.instant_count = 0;
    let info_no_inst = compute_ange_safety(ring, &est_no_instant).expect("no-instant safety");
    assert_eq!(
        info_no_inst.fixer_callout.as_deref(),
        Some("2 fake/lowball listings stripped · est. safe floor: 1.5 Div")
    );

    // Extreme high listing ONLY (no lowball/price-fixer) MUST produce fixer_callout == None
    let est_high_only = PriceEstimate {
        ok: true,
        loading: false,
        rarity: ItemRarity::Rare,
        divine_ex_rate: 100.0,
        quick_sell_ex: 130.0,
        fair_ex: 150.0,
        patient_ex: 190.0,
        confidence: PriceConfidence::High,
        filtered_outliers: 2,
        fixer_warning: None,
        comps: vec![ComparableListing {
            price_ex: 9999.0,
            is_instant: false,
            rejected_reason: Some("Outlier (extreme high listing)".to_string()),
            ..Default::default()
        }],
        ..Default::default()
    };
    assert!(
        compute_ange_safety(ring, &est_high_only)
            .unwrap()
            .fixer_callout
            .is_none()
    );

    // Neutral multi-listing dedup warning MUST NOT trigger below-market fixer bait callout
    let est_dedup = PriceEstimate {
        ok: true,
        loading: false,
        rarity: ItemRarity::Rare,
        divine_ex_rate: 100.0,
        quick_sell_ex: 130.0,
        fair_ex: 150.0,
        patient_ex: 190.0,
        confidence: PriceConfidence::High,
        fixer_warning: Some(
            "Collapsed 5 multi-listing duplicate(s) from same seller account".to_string(),
        ),
        ..Default::default()
    };
    assert!(
        compute_ange_safety(ring, &est_dedup)
            .unwrap()
            .fixer_callout
            .is_none()
    );

    // `build_loading_placeholder` (`loading == true`, `ok == true`, `fair_ex > 0`) MUST
    // populate `ange_safety` so rapid Dump Queue triage (`PriceCancelled`) never loses alerts!
    let svc = PriceService::new(&PriceConfig::default());
    let loading_est =
        svc.build_loading_placeholder(ring, "Standard", &PriceQueryOptions::default());
    assert!(loading_est.loading);
    assert!(loading_est.ok);
    let load_ange = loading_est
        .ange_safety
        .as_ref()
        .expect("loading offline estimate must populate ange_safety");
    assert!(load_ange.is_meta_sleeper);
    assert!(load_ange.safe_floor_ex > 0.0);

    let hdr = parse_item_header(ring);
    let features = ItemFeatures::from_clipboard_with_header(ring, &hdr);
    let rates = CurrencyRates {
        divine_ex: 100.0,
        chaos_ex: 3.0,
    };
    let off = OfflinePriceEstimate {
        quick_sell_ex: 40.0,
        fair_ex: 60.0,
        patient_ex: 90.0,
        confidence: PriceConfidence::Low,
        confidence_pct: 30,
    };
    let final_off = PriceService::build_offline_estimate(
        ring,
        &features,
        "Standard".to_string(),
        hdr,
        "Amethyst Ring".to_string(),
        &rates,
        off,
        false,
        None,
        None,
        None,
        Vec::new(),
        PriceQueryOptions::default(),
    );
    let off_ange = final_off
        .ange_safety
        .as_ref()
        .expect("non-loading offline estimate must populate ange_safety");
    assert!(off_ange.is_meta_sleeper);
    assert!((off_ange.safe_floor_ex - 60.0).abs() < 1e-6);

    // Wrapper `compute_ange_safety` and `compute_ange_safety_with_features` match identically
    let via_wrapper = compute_ange_safety(ring, &final_off).expect("wrapper");
    let via_feat =
        compute_ange_safety_with_features(ring, &features, &final_off).expect("with_features");
    assert!((via_wrapper.safe_floor_ex - via_feat.safe_floor_ex).abs() < 1e-9);
    assert!((via_wrapper.patient_list_ex - via_feat.patient_list_ex).abs() < 1e-9);
    assert_eq!(via_wrapper.is_meta_sleeper, via_feat.is_meta_sleeper);
    assert_eq!(via_wrapper.sleeper_reasons, via_feat.sleeper_reasons);
    assert_eq!(via_wrapper.fixer_callout, via_feat.fixer_callout);
}

#[test]
fn price_service_lazy_init_and_monotonic_snapshot_epoch() {
    let svc = PriceService::new(&PriceConfig::default());
    assert!(
        svc.trade_stats.lock().unwrap().is_none(),
        "TradeStatsIndex must be lazy-loaded, not eagerly parsed in PriceService::new"
    );
    assert_eq!(
        svc.live_cache.lock().unwrap().capacity(),
        0,
        "live_cache must be lazily allocated (0 capacity at boot)"
    );

    let mut store = svc.economy.lock().unwrap();
    let fresh = Arc::new(EconomySnapshot {
        league: "Conquerors".into(),
        fetched_epoch: 2000,
        divine_ex_rate: 300.0,
        ..Default::default()
    });
    let stale = Arc::new(EconomySnapshot {
        league: "Conquerors".into(),
        fetched_epoch: 1000,
        divine_ex_rate: 200.0,
        ..Default::default()
    });
    store.insert_snapshot("conquerors".into(), Arc::clone(&fresh));
    store.insert_snapshot("conquerors".into(), stale);
    assert_eq!(
        store.snapshots["conquerors"].fetched_epoch, 2000,
        "stale snapshot with older fetched_epoch must never overwrite fresher snapshot"
    );
}

#[test]
fn r05_01_04_07_09_10_11_condvar_wait_bom_note_stats_and_cache() {
    // R05-09: UTF-8 BOM stripped in parse_item_header_borrowed
    let bom_wand = "\u{feff}Item Class: Wands\nRarity: Rare\nStorm Rod\nAttuned Wand\n--------\nItem Level: 81\n--------\n+3(3) to Level of all Spell Skills (unscalable)";
    let (cls, rar, name, base) = parse_item_header_slices(bom_wand);
    assert_eq!(
        (cls, rar, name, base),
        ("Wands", "Rare", "Storm Rod", "Attuned Wand")
    );

    // R05-07: strip_mod_suffix_tags strips (unscalable) & (forgemarked) so meta sleeper fires
    assert_eq!(
        strip_mod_suffix_tags("+3(3) to Level of all Spell Skills (unscalable) (forgemarked)"),
        "+3(3) to Level of all Spell Skills"
    );
    let wand_feat = ItemFeatures::from_clipboard_light(bom_wand);
    let wand_reasons = scan_meta_sleepers_with_features(bom_wand, &wand_feat);
    assert!(
        !wand_reasons.is_empty(),
        "expected +3 Spell Skills (unscalable) wand sleeper, got empty"
    );

    // R05-10: `Spirit: 250` inside `Note:` must NOT trigger Sceptre meta sleeper
    let note_sceptre = "\
Item Class: Sceptres
Rarity: Rare
Fake Spirit
Omen Sceptre
--------
Spirit: 100
--------
Item Level: 70
--------
+20 to maximum Mana
--------
Note:
Spirit: 250 ~price 1 divine";
    let sc_feat = ItemFeatures::from_clipboard_light(note_sceptre);
    let sc_reasons = scan_meta_sleepers_with_features(note_sceptre, &sc_feat);
    assert!(
        !sc_reasons.iter().any(|r| r.contains("High Spirit Sceptre")),
        "Spirit: 250 after Note: must be ignored, got {sc_reasons:?}"
    );

    // R05-11: Never overwrite a loaded_from_api==true TradeStatsIndex with builtin_fallback
    let svc = PriceService::new(&PriceConfig::default());
    let t0 = Instant::now();
    let api_stats = TradeStatsIndex::from_stats_str(
        r#"{"result":[{"id":"explicit","entries":[{"id":"explicit.stat_1","text":"+# to maximum Life"}]}]}"#,
    )
    .expect("api stats");
    assert!(api_stats.loaded_from_api);
    let loaded = svc.ensure_trade_stats_with(t0, || api_stats.clone());
    assert!(loaded.loaded_from_api);
    let after_fail = svc.ensure_trade_stats_with(t0 + Duration::from_secs(7200), || {
        TradeStatsIndex::builtin_fallback()
    });
    assert!(
        after_fail.loaded_from_api,
        "failing stats refresh must keep previous loaded_from_api==true index"
    );

    // R05-04: Condvar wait in resolve_league_inner wakes up when background league detect finishes
    let svc_cv = Arc::new(PriceService::new(&PriceConfig::default()));
    {
        let mut store = svc_cv.economy.lock().unwrap();
        store.detecting_league = true;
    }
    let bg_svc = Arc::clone(&svc_cv);
    let t_league = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(5));
        let mut store = bg_svc.economy.lock().unwrap();
        store.detected_league = Some(("Dawn of the Hunt".to_string(), Instant::now(), true));
        store.detecting_league = false;
        bg_svc.economy_cv.notify_all();
    });
    let got_league = svc_cv.resolve_league_inner(
        "",
        true,
        || Ok("ShouldNotCall".into()),
        false,
        Duration::from_millis(LEAGUE_DETECT_INFLIGHT_WAIT_MS),
    );
    t_league.join().unwrap();
    assert_eq!(got_league, "Dawn of the Hunt");

    // R05-01: Condvar wait in ensure_economy_snapshot_with wakes up when in-flight refresh publishes live snap
    let key = "r05_01_cv_league".to_string();
    {
        let mut store = svc_cv.economy.lock().unwrap();
        store.refreshing.insert(key.clone());
    }
    let bg_svc2 = Arc::clone(&svc_cv);
    let key_bg = key.clone();
    let t_econ = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(5));
        let now = SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let mut live_snap = EconomySnapshot {
            league: "R05_01_CV_League".into(),
            fetched_epoch: now,
            divine_ex_rate: 345.0,
            chaos_ex_rate: 13.0,
            currency_rates_live: true,
            ..Default::default()
        };
        live_snap.exchange_items.insert(
            "divine orb".into(),
            economy::ExchangeItemEntry {
                name: "Divine Orb".into(),
                price_ex: 345.0,
                trend_7d_pct: None,
                volume: 100.0,
                category: "Currency".into(),
                image_url: None,
            },
        );
        let mut store = bg_svc2.economy.lock().unwrap();
        store.insert_snapshot(key_bg.clone(), Arc::new(live_snap));
        store.refreshing.remove(&key_bg);
        bg_svc2.economy_cv.notify_all();
    });
    let got_snap = svc_cv.ensure_economy_snapshot_with(
        "R05_01_CV_League",
        |_| {
            panic!("must wait on in-flight refresh instead of running duplicate fetch");
        },
        Duration::from_millis(ECONOMY_INFLIGHT_WAIT_MS),
    );
    t_econ.join().unwrap();
    assert!(got_snap.currency_rates_live);
    assert!((got_snap.divine_ex_rate - 345.0).abs() < 1e-9);

    // P04-09 & P05-06: build_loading_placeholder caches last parsed clipboard features
    // and strips UTF-8 BOM before parse_item_header
    let bom_est =
        svc_cv.build_loading_placeholder(bom_wand, "Standard", &PriceQueryOptions::default());
    assert_eq!(bom_est.item_name, "Storm Rod");
    assert_eq!(bom_est.base_name, "Attuned Wand");
    assert_eq!(bom_est.rarity, ItemRarity::Rare);
    assert!(
        !svc_cv.last_parse.lock().unwrap().is_empty(),
        "build_loading_placeholder must populate last_parse cache"
    );
}

#[test]
fn p05_05_06_single_flight_stats_coalescing_and_live_bom_strip() {
    use std::sync::Barrier;
    use std::sync::atomic::{AtomicUsize, Ordering};

    // P05-05: Concurrent callers racing `ensure_trade_stats_with` must coalesce on the
    // single-flight Condvar loop instead of dropping losers straight to `builtin_fallback()`.
    let svc = Arc::new(PriceService::new(&PriceConfig::default()));
    {
        let mut guard = svc.trade_stats.lock().unwrap();
        *guard = None;
    }
    let api_stats = TradeStatsIndex::from_stats_str(
        r#"{"result":[{"id":"explicit","entries":[{"id":"explicit.stat_1","text":"+# to maximum Life"}]}]}"#,
    )
    .expect("api stats");
    assert!(api_stats.loaded_from_api);

    let n_threads = 6;
    let barrier = Arc::new(Barrier::new(n_threads));
    let calls = Arc::new(AtomicUsize::new(0));
    let t0 = Instant::now();
    let handles: Vec<_> = (0..n_threads)
        .map(|_| {
            let svc = Arc::clone(&svc);
            let barrier = Arc::clone(&barrier);
            let calls = Arc::clone(&calls);
            let api_stats = api_stats.clone();
            std::thread::spawn(move || {
                barrier.wait();
                svc.ensure_trade_stats_with(t0, || {
                    calls.fetch_add(1, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(5));
                    api_stats
                })
            })
        })
        .collect();

    for h in handles {
        let idx = h.join().expect("thread join");
        assert!(
            idx.loaded_from_api,
            "no concurrent waiter should drop to builtin_fallback()"
        );
    }
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "single-flight guard must invoke fetch_fn exactly once"
    );

    // P05-06: `price_item_live` strips UTF-8 BOM before `parse_item_header`
    let now_ep = SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let mut snap = EconomySnapshot {
        league: "Standard".into(),
        fetched_epoch: now_ep,
        divine_ex_rate: 300.0,
        chaos_ex_rate: 12.0,
        currency_rates_live: true,
        ..Default::default()
    };
    snap.exchange_items.insert(
        "divine orb".into(),
        economy::ExchangeItemEntry {
            name: "Divine Orb".into(),
            price_ex: 300.0,
            trend_7d_pct: None,
            volume: 500.0,
            category: "Currency".into(),
            image_url: None,
        },
    );
    {
        let mut store = svc.economy.lock().unwrap();
        store.insert_snapshot("standard".into(), Arc::new(snap));
    }
    let bom_currency = "\u{feff}Item Class: Stackable Currency\nRarity: Currency\nDivine Orb\n--------\nStack Size: 1/20";
    let live_est = svc.price_item_live(bom_currency, "Standard", PriceQueryOptions::default());
    assert!(live_est.ok, "BOM-prefixed currency must price cleanly");
    assert_eq!(live_est.item_name, "Divine Orb");
    assert_eq!(live_est.rarity, ItemRarity::Currency);
    assert!((live_est.fair_ex - 300.0).abs() < 1e-6);
}

#[test]
fn offline_placeholder_uses_model_ref_divine_rate_when_economy_uncached() {
    let svc = PriceService::new(&PriceConfig::default());
    let expected_div = crate::model_v3::model_v3()
        .expect("embedded model")
        .ref_divine_ex as f64;
    let rare = "\
Item Class: Boots
Rarity: Rare
Storm Stride
Silk Slippers
--------
Energy Shield: 145
--------
Item Level: 82
--------
30% increased Movement Speed
+92 to maximum Life
+42% to Fire Resistance";
    let est = svc.build_loading_placeholder(
        rare,
        "__uncached_offline_test_league__",
        &PriceQueryOptions::default(),
    );
    assert!(est.ok && est.loading);
    assert_eq!(est.source, PriceSource::OfflineModel);
    assert!(
        (est.divine_ex_rate - expected_div).abs() < 1e-3,
        "uncached offline estimate should use model ref_divine_ex ({expected_div}), got {}",
        est.divine_ex_rate
    );
}

#[test]
fn r5_11_live_cache_key_normalizes_league_on_both_fast_and_fallback_paths() {
    let short_clip = "Item Class: Boots\nRarity: Rare\nA\nGreaves\n";
    let long_clip = format!("{short_clip}{}", "x".repeat(2200));
    let filters = vec![PriceFilterSpec {
        id: "explicit.stat_1".into(),
        label: "+# to maximum Life".into(),
        item_value: 90.0,
        min_value: Some(72.0),
        enabled: true,
        is_anchor: true,
    }];

    // Fast stack path (no custom filters, <= 2048 bytes)
    let k_fast_a = build_live_cache_key_parts(
        "  Dawn of the Hunt ",
        short_clip,
        false,
        false,
        false,
        0.85,
        None,
    );
    let k_fast_b = build_live_cache_key_parts(
        "dawn of the hunt",
        short_clip,
        false,
        false,
        false,
        0.85,
        None,
    );
    assert_eq!(k_fast_a, k_fast_b);

    // Fallback Vec path via custom_filters
    let k_flt_a = build_live_cache_key_parts(
        "  Dawn of the Hunt ",
        short_clip,
        false,
        false,
        false,
        0.85,
        Some(&filters),
    );
    let k_flt_b = build_live_cache_key_parts(
        "dawn of the hunt",
        short_clip,
        false,
        false,
        false,
        0.85,
        Some(&filters),
    );
    assert_eq!(
        k_flt_a, k_flt_b,
        "fallback Vec path with custom_filters must normalize league casing/whitespace"
    );

    // Fallback Vec path via > 2048 bytes clipboard
    let k_long_a =
        build_live_cache_key_parts("  Standard ", &long_clip, true, false, false, 0.85, None);
    let k_long_b =
        build_live_cache_key_parts("standard", &long_clip, true, false, false, 0.85, None);
    assert_eq!(
        k_long_a, k_long_b,
        "fallback Vec path for >2048B clipboard must normalize league casing/whitespace"
    );
}

#[test]
fn r4_5_craft_probe_rate_limit_preserves_retry_after_secs() {
    let svc = PriceService::new(&PriceConfig::default());
    assert!(svc.remaining_search_cooldown_secs().is_none());

    let outcome = svc.map_craft_probe_error(TradeApiError::RateLimited {
        retry_after_secs: 42,
    });
    match outcome {
        TradeProbeOutcome::RateLimited { wait_secs, note } => {
            assert_eq!(wait_secs, Some(42));
            assert!(note.contains("42s"), "note={note}");
        }
        other => panic!("expected RateLimited, got {other:?}"),
    }

    let cancelled = svc.map_craft_probe_error(TradeApiError::Cancelled);
    assert!(matches!(cancelled, TradeProbeOutcome::Inconclusive { .. }));
}

#[test]
fn r8_6_and_r8_7_craft_probe_cancels_and_aborts_when_forced_mod_unmapped() {
    let svc = PriceService::new(&PriceConfig::default());
    // Pre-seed TradeStatsIndex so `ensure_trade_stats` does zero network I/O
    let stats = TradeStatsIndex::from_stats_str(
        r#"{"result":[{"id":"explicit","entries":[{"id":"explicit.stat_1","text":"+# to maximum Life"}]}]}"#,
    )
    .expect("api stats");
    {
        let mut guard = svc.trade_stats.lock().unwrap();
        *guard = Some(CachedTradeStats {
            index: stats,
            next_refresh_after: Instant::now() + Duration::from_secs(3600),
        });
    }

    let probe = ProfitVerifyProbe {
        post_clipboard: "\
Item Class: Boots
Rarity: Rare
Storm Stride
Expert Silk Slippers
--------
Energy Shield: 150
--------
Item Level: 82
--------
+95 to maximum Life
+1234 to Completely Nonexistent Crafted Mythic Stat"
            .to_string(),
        forced_mod_lines: vec!["+1234 to Completely Nonexistent Crafted Mythic Stat".to_string()],
        is_anchor_ratio: false,
        is_deterministic_mod: true,
        ml_probe_price_ex: 100.0,
        probe_stratum_prob: 1.0,
        probe_label: "Unmapped Crafted Mod".to_string(),
        category: "armour.boots".to_string(),
        base_name: "Expert Silk Slippers".to_string(),
        ilvl: 82,
    };

    // R8-6: cooperative cancellation returns Inconclusive immediately
    let cancelled = svc.verify_craft_probe_live_cancellable(&probe, "Standard", &|| true);
    match cancelled {
        TradeProbeOutcome::Inconclusive { note } => {
            assert!(note.to_ascii_lowercase().contains("cancel"), "note={note}");
        }
        other => panic!("expected cancelled Inconclusive, got {other:?}"),
    }

    // R8-7: unmapped forced_mod_lines returns Inconclusive immediately (no Trade2 query!)
    let unmapped = svc.verify_craft_probe_live(&probe, "Standard");
    match unmapped {
        TradeProbeOutcome::Inconclusive { note } => {
            assert!(
                note.contains("crafted modifier"),
                "expected unmapped crafted modifier note, got {note}"
            );
        }
        other => panic!("expected Inconclusive for unmapped forced mod, got {other:?}"),
    }
}

#[test]
fn r8_new_2_two_inlier_empirical_ceiling_caps_inflated_ml_prior() {
    let mk_comp = |price_ex: f64| ComparableListing {
        price_ex,
        ..ComparableListing::default()
    };

    // 2 live inliers at [10, 20] ex, but estimator blended an inflated ML prior to 120 ex.
    let inflated_2 = EstimatorOutput {
        ok: true,
        quick_sell_ex: 80.0,
        fair_ex: 120.0,
        patient_ex: 160.0,
        live_weight: 0.35,
        comp_count: 2,
        comps: vec![mk_comp(10.0), mk_comp(20.0)],
        ..EstimatorOutput::default()
    };
    let (fair, q25, q75, w, comps) =
        resolve_craft_probe_live_estimate(&inflated_2, 2).expect("2-comp verified");
    assert!((fair - 20.0).abs() < 1e-9, "fair={fair}");
    assert!((q25 - 10.0).abs() < 1e-9, "q25={q25}");
    assert!((q75 - 20.0).abs() < 1e-9, "q75={q75}");
    assert!((w - 0.75).abs() < 1e-9, "w={w}");
    assert_eq!(comps, 2);

    // Low live_weight (< 0.15) with >= 10 total matches and 2 inliers also engages ceiling.
    let low_weight_2 = EstimatorOutput {
        ok: true,
        quick_sell_ex: 15.0,
        fair_ex: 21.0,
        patient_ex: 30.0,
        live_weight: 0.10,
        comp_count: 2,
        comps: vec![mk_comp(10.0), mk_comp(20.0)],
        ..EstimatorOutput::default()
    };
    let (fair_lw, _, _, w_lw, comps_lw) =
        resolve_craft_probe_live_estimate(&low_weight_2, 12).expect("low-weight 2-comp");
    assert!((fair_lw - 20.0).abs() < 1e-9, "fair_lw={fair_lw}");
    assert!((w_lw - 0.75).abs() < 1e-9, "w_lw={w_lw}");
    assert_eq!(comps_lw, 2);

    // Single inlier must still NOT satisfy the empirical ceiling or verification threshold.
    let single_inlier = EstimatorOutput {
        ok: true,
        quick_sell_ex: 80.0,
        fair_ex: 120.0,
        patient_ex: 160.0,
        live_weight: 0.35,
        comp_count: 1,
        comps: vec![mk_comp(10.0)],
        ..EstimatorOutput::default()
    };
    assert!(resolve_craft_probe_live_estimate(&single_inlier, 12).is_none());
}
