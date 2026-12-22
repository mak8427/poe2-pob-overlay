pub mod economy;
pub mod estimator;
pub mod trade_api;

pub use estimator::{
    CurrencyRates, EstimatorParams, ItemFeatures, MarketListing, estimate_market_price,
};

use crate::config::PriceConfig;
use crate::pob::parse_item_header;
use crate::types::{ComparableListing, ItemHeader, PriceEstimate, PriceFilterSpec, PriceQueryOptions};
use economy::{
    EconomyHit, EconomySnapshot, detect_current_league, fetch_or_load_economy,
    load_cached_detected_league, load_cached_economy,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use trade_api::{
    TradeRateLimiter, TradeSearchContext, TradeStatsIndex, build_default_filters,
    build_trade_web_url, fetch_live_comps, fetch_or_load_trade_stats, load_cached_trade_stats,
    sha256_hex,
};

const LIVE_CACHE_TTL_SECS: u64 = 10 * 60;
const LIVE_CACHE_CAP: usize = 128;
const LEAGUE_DETECT_TTL_SECS: u64 = 15 * 60;

struct EconomyStore {
    snapshots: HashMap<String, EconomySnapshot>,
    detected_league: Option<(String, Instant)>,
}

struct LiveCacheEntry {
    inserted_at: Instant,
    estimate: PriceEstimate,
}

/// Thread-safe PoE 2 Market Pricing Engine combining `<1 ms` local economy lookups
/// (`poe.ninja` + `poe2scout`) with rate-limit-safe GGG Trade2 live comp estimation.
///
/// Internally split across fine-grained mutexes so `<1 ms` economy lookups never block
/// while a background thread runs a live Trade2 search or economy refresh.
pub struct PriceService {
    cfg: PriceConfig,
    economy: Mutex<EconomyStore>,
    trade_stats: Mutex<Option<TradeStatsIndex>>,
    rate_limiter: Mutex<TradeRateLimiter>,
    live_cache: Mutex<HashMap<String, LiveCacheEntry>>,
}

impl PriceService {
    pub fn new(cfg: &PriceConfig) -> Self {
        let initial_stats = load_cached_trade_stats().map(|(idx, _)| idx);
        Self {
            cfg: cfg.clone(),
            economy: Mutex::new(EconomyStore {
                snapshots: HashMap::new(),
                detected_league: None,
            }),
            trade_stats: Mutex::new(initial_stats),
            rate_limiter: Mutex::new(TradeRateLimiter::default()),
            live_cache: Mutex::new(HashMap::with_capacity(LIVE_CACHE_CAP)),
        }
    }

    /// Returns `true` for ANY valid PoE 2 clipboard item (`Item Class:` + `Rarity:`):
    /// Currency, Runes, Soul Cores, Essences, Fragments, Gems, Omens, Tablets, Uniques,
    /// Rares, Magic, Normal, and Waystones.
    pub fn is_priceable_clipboard(text: &str) -> bool {
        let trimmed = text.trim_start_matches('\u{feff}').trim();
        if trimmed.is_empty() {
            return false;
        }
        let mut has_item_class = false;
        let mut has_rarity = false;
        let mut non_empty = 0usize;

        for line in trimmed.lines().map(str::trim).filter(|l| !l.is_empty()) {
            non_empty += 1;
            if non_empty <= 4 {
                if line.starts_with("Item Class:") {
                    has_item_class = true;
                } else if line.starts_with("Rarity:") {
                    has_rarity = true;
                }
            }
            if has_item_class && has_rarity && non_empty >= 3 {
                return true;
            }
        }
        false
    }

    /// Spawns a background thread to warm the local `poe.ninja` + `poe2scout` economy cache
    /// without blocking UI startup.
    pub fn warm_cache_async(svc: Arc<Self>, league: String) {
        let _ = thread::Builder::new()
            .name("price-cache-warm".to_string())
            .spawn(move || {
                let effective_league = svc.resolve_league(&league, true);
                if let Ok(snap) = fetch_or_load_economy(&effective_league, false) {
                    let mut store = svc.economy.lock().unwrap_or_else(|e| e.into_inner());
                    store
                        .snapshots
                        .insert(effective_league.to_lowercase(), snap);
                }
            });
    }

    /// Returns live `(divine_ex, chaos_ex)` rates from in-memory or disk economy cache
    /// (`<1 ms`, no blocking network I/O), falling back to `(100.0, 3.0)` when offline.
    pub fn live_rates(&self, league: &str) -> (f64, f64) {
        let effective = self.resolve_league(league, false);
        if let Some(snap) = self.get_cached_snapshot(&effective) {
            let div = if snap.divine_ex_rate.is_finite() && snap.divine_ex_rate > 0.0 {
                snap.divine_ex_rate
            } else {
                100.0
            };
            let chaos = if snap.chaos_ex_rate.is_finite() && snap.chaos_ex_rate > 0.0 {
                snap.chaos_ex_rate
            } else {
                3.0
            };
            return (div, chaos);
        }
        (100.0, 3.0)
    }

    /// `<1 ms` local lookup for Currency, Runes, Soul Cores, Essences, Fragments, Uncut Gems,
    /// Omens, Idols, and Uniques using cached `poe.ninja` + `poe2scout` snapshots.
    /// Never blocks on network requests.
    pub fn try_instant_economy_price(&self, raw_text: &str, league: &str) -> Option<PriceEstimate> {
        if !Self::is_priceable_clipboard(raw_text) {
            return None;
        }
        let hdr = parse_item_header(raw_text);
        let effective_league = self.resolve_league(league, false);
        let snap = self.get_cached_snapshot(&effective_league)?;
        let hit = snap.lookup_item_with_text(
            &hdr.name,
            &hdr.base,
            &hdr.rarity,
            &hdr.item_class,
            raw_text,
        )?;
        self.build_economy_estimate(&hdr, &effective_league, &snap, &hit)
    }

    fn build_economy_estimate(
        &self,
        hdr: &ItemHeader,
        effective_league: &str,
        snap: &EconomySnapshot,
        hit: &EconomyHit,
    ) -> Option<PriceEstimate> {
        if !hit.unit_price_ex.is_finite()
            || hit.unit_price_ex <= 0.0
            || !hit.total_price_ex.is_finite()
        {
            return None;
        }
        // `fair_ex` holds the unit price; UI multiplies `fair_ex * stack_size` when `stack_size > 1`.
        let (spread_lo, spread_hi) = if hit.is_unique {
            (0.85, 1.15)
        } else {
            (0.96, 1.04)
        };
        let fair_ex = hit.unit_price_ex;
        let quick_sell_ex = fair_ex * spread_lo;
        let patient_ex = fair_ex * spread_hi;

        let (confidence, confidence_pct) = if hit.is_unique {
            if hit.volume_or_qty >= 40.0 {
                ("HIGH", 88u8)
            } else if hit.volume_or_qty >= 8.0 {
                ("MEDIUM", 68u8)
            } else {
                ("LOW", 42u8)
            }
        } else if hit.volume_or_qty >= 50.0 {
            ("HIGH", 94u8)
        } else if hit.volume_or_qty >= 5.0 {
            ("HIGH", 82u8)
        } else {
            ("MEDIUM", 65u8)
        };

        let base_name = if !hdr.base.is_empty() {
            hdr.base.clone()
        } else {
            hdr.name.clone()
        };

        Some(PriceEstimate {
            ok: true,
            loading: false,
            source: hit.source.to_string(),
            league: effective_league.to_string(),
            item_name: hdr.name.clone(),
            base_name,
            rarity: hdr.rarity.clone(),
            divine_ex_rate: snap.divine_ex_rate,
            chaos_ex_rate: snap.chaos_ex_rate,
            quick_sell_ex,
            fair_ex,
            patient_ex,
            confidence: confidence.to_string(),
            confidence_pct,
            total_matches: hit.volume_or_qty.round().max(0.0) as u64,
            comp_count: 0,
            instant_count: 0,
            in_person_count: 0,
            filtered_outliers: 0,
            fixer_warning: None,
            trend_7d_pct: hit.trend_7d_pct,
            stack_size: hit.stack_size,
            trade_url: Some(build_trade_web_url(effective_league, None)),
            relaxation_note: None,
            error: None,
            histogram: Vec::new(),
            comps: Vec::new(),
            active_filters: Vec::new(),
            options: self.default_query_options(),
        })
    }

    /// Builds an immediate non-blocking loading placeholder (`loading: true`) with pre-populated
    /// smart filters and live exchange rates while a live Trade2 comp search executes in background.
    pub fn build_loading_placeholder(
        &self,
        raw_text: &str,
        league: &str,
        opts: &PriceQueryOptions,
    ) -> PriceEstimate {
        let hdr = parse_item_header(raw_text);
        let features = ItemFeatures::from_clipboard(raw_text);
        let effective_league = self.resolve_league(league, false);
        let (divine_ex_rate, chaos_ex_rate) = self.live_rates(&effective_league);

        let active_filters: Vec<PriceFilterSpec> = match &opts.custom_filters {
            Some(custom) => custom.clone(),
            None => {
                let stats_idx = self.current_stats_index_nonblocking();
                build_default_filters(raw_text, &hdr, &features, &stats_idx, opts)
            }
        };

        let base_name = if !hdr.base.is_empty() {
            hdr.base.clone()
        } else {
            hdr.name.clone()
        };

        PriceEstimate {
            ok: false,
            loading: true,
            source: "trade2-comps".to_string(),
            league: effective_league.clone(),
            item_name: hdr.name,
            base_name,
            rarity: hdr.rarity,
            divine_ex_rate,
            chaos_ex_rate,
            quick_sell_ex: 0.0,
            fair_ex: 0.0,
            patient_ex: 0.0,
            confidence: "LOW".to_string(),
            confidence_pct: 0,
            total_matches: 0,
            comp_count: 0,
            instant_count: 0,
            in_person_count: 0,
            filtered_outliers: 0,
            fixer_warning: None,
            trend_7d_pct: None,
            stack_size: None,
            trade_url: Some(build_trade_web_url(&effective_league, None)),
            relaxation_note: None,
            error: None,
            histogram: Vec::new(),
            comps: Vec::new(),
            active_filters,
            options: opts.clone(),
        }
    }

    /// Runs a live rate-limit-safe GGG Trade2 comp search + SOTA robust valuation pipeline,
    /// backed by a 10-minute in-memory cache of up to 128 items.
    pub fn price_item_live(
        &self,
        raw_text: &str,
        league: &str,
        opts: PriceQueryOptions,
    ) -> PriceEstimate {
        let hdr = parse_item_header(raw_text);
        let base_name = if !hdr.base.is_empty() {
            hdr.base.clone()
        } else {
            hdr.name.clone()
        };
        let effective_league = self.resolve_league(league, true);

        // 1. Check 10-minute in-memory live result cache (up to 128 entries)
        let cache_key = build_live_cache_key(&effective_league, raw_text, &opts);
        if let Some(mut cached) = self.get_live_cache(&cache_key) {
            cached.source = "cache".to_string();
            return cached;
        }

        // 2. Ensure economy snapshot is available for accurate currency conversion
        let snap = self.ensure_economy_snapshot(&effective_league);

        // If the cache was cold on first invocation for a currency/rune/fragment/uncut-gem
        // (or a Unique with default query options), serve the fresh economy price directly
        // without burning a GGG Trade2 search token.
        let is_default_unique_or_exchange = opts.custom_filters.is_none()
            && !opts.instant_only
            && !opts.same_base
            && !opts.match_corrupted;
        if is_default_unique_or_exchange
            && let Some(hit) = snap.lookup_item_with_text(
                &hdr.name,
                &hdr.base,
                &hdr.rarity,
                &hdr.item_class,
                raw_text,
            )
            && let Some(est) = self.build_economy_estimate(&hdr, &effective_league, &snap, &hit)
        {
            return est;
        }

        let rates = CurrencyRates {
            divine_ex: snap.divine_ex_rate,
            chaos_ex: snap.chaos_ex_rate,
        };

        // 3. Ensure Trade2 stats index is loaded (24h cache)
        let stats_idx = self.ensure_trade_stats();
        let target_features = ItemFeatures::from_clipboard(raw_text);

        // 4. Fetch live comps from GGG Trade2 API
        let search_ctx = TradeSearchContext {
            league: &effective_league,
            rates_in_ex: &snap.rates_in_ex,
            divine_ex: rates.divine_ex,
            stats_idx: &stats_idx,
            limiter: &self.rate_limiter,
        };
        match fetch_live_comps(raw_text, &hdr, &target_features, &opts, &search_ctx) {
            Ok(live) => {
                let est = estimate_market_price(
                    &target_features,
                    &live.listings,
                    &rates,
                    &EstimatorParams::default(),
                );
                let error = if est.ok {
                    None
                } else {
                    Some("No comparable listings matched these filters — try relaxing filters or Open on Trade".to_string())
                };
                let estimate = PriceEstimate {
                    ok: est.ok,
                    loading: false,
                    source: "trade2-comps".to_string(),
                    league: effective_league,
                    item_name: hdr.name,
                    base_name,
                    rarity: hdr.rarity,
                    divine_ex_rate: rates.divine_ex,
                    chaos_ex_rate: rates.chaos_ex,
                    quick_sell_ex: est.quick_sell_ex,
                    fair_ex: est.fair_ex,
                    patient_ex: est.patient_ex,
                    confidence: est.confidence,
                    confidence_pct: est.confidence_pct,
                    total_matches: live.total_matches,
                    comp_count: est.comp_count,
                    instant_count: est.instant_count,
                    in_person_count: est.in_person_count,
                    filtered_outliers: est.filtered_outliers,
                    fixer_warning: est.fixer_warning,
                    trend_7d_pct: None,
                    stack_size: None,
                    trade_url: Some(live.trade_url),
                    relaxation_note: live.relaxation_note,
                    error,
                    histogram: est.histogram,
                    comps: est.comps,
                    active_filters: live.active_filters,
                    options: opts,
                };
                if estimate.ok {
                    self.put_live_cache(cache_key, estimate.clone());
                }
                estimate
            }
            Err(err_msg) => {
                let active_filters = match &opts.custom_filters {
                    Some(custom) => custom.clone(),
                    None => build_default_filters(raw_text, &hdr, &target_features, &stats_idx, &opts),
                };
                PriceEstimate {
                    ok: false,
                    loading: false,
                    source: "trade2-comps".to_string(),
                    league: effective_league.clone(),
                    item_name: hdr.name,
                    base_name,
                    rarity: hdr.rarity,
                    divine_ex_rate: rates.divine_ex,
                    chaos_ex_rate: rates.chaos_ex,
                    quick_sell_ex: 0.0,
                    fair_ex: 0.0,
                    patient_ex: 0.0,
                    confidence: "LOW".to_string(),
                    confidence_pct: 0,
                    total_matches: 0,
                    comp_count: 0,
                    instant_count: 0,
                    in_person_count: 0,
                    filtered_outliers: 0,
                    fixer_warning: None,
                    trend_7d_pct: None,
                    stack_size: None,
                    trade_url: Some(build_trade_web_url(&effective_league, None)),
                    relaxation_note: None,
                    error: Some(err_msg),
                    histogram: Vec::new(),
                    comps: Vec::new(),
                    active_filters,
                    options: opts,
                }
            }
        }
    }

    fn default_query_options(&self) -> PriceQueryOptions {
        PriceQueryOptions {
            same_base: false,
            instant_only: self.cfg.instant_only_default,
            match_corrupted: false,
            min_roll_ratio: self.cfg.default_min_roll_ratio.clamp(0.30, 1.0),
            custom_filters: None,
        }
    }

    fn resolve_league(&self, requested: &str, allow_network_detect: bool) -> String {
        if let Some(ref cfg_league) = self.cfg.league {
            let trimmed = cfg_league.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
        let req = requested.trim();
        if !req.is_empty() {
            return req.to_string();
        }
        {
            let store = self.economy.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((ref name, ts)) = store.detected_league
                && ts.elapsed() < Duration::from_secs(LEAGUE_DETECT_TTL_SECS)
            {
                return name.clone();
            }
        }
        if allow_network_detect && let Ok(detected) = detect_current_league() {
            let mut store = self.economy.lock().unwrap_or_else(|e| e.into_inner());
            store.detected_league = Some((detected.clone(), Instant::now()));
            return detected;
        }
        if let Some(cached) = load_cached_detected_league() {
            let mut store = self.economy.lock().unwrap_or_else(|e| e.into_inner());
            store.detected_league = Some((cached.clone(), Instant::now()));
            return cached;
        }
        "Standard".to_string()
    }

    fn get_cached_snapshot(&self, league: &str) -> Option<EconomySnapshot> {
        let key = league.to_lowercase();
        {
            let store = self.economy.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(snap) = store.snapshots.get(&key) {
                return Some(snap.clone());
            }
        }
        if let Some((disk_snap, _fresh)) = load_cached_economy(league) {
            let mut store = self.economy.lock().unwrap_or_else(|e| e.into_inner());
            store.snapshots.insert(key, disk_snap.clone());
            return Some(disk_snap);
        }
        None
    }

    fn ensure_economy_snapshot(&self, league: &str) -> EconomySnapshot {
        let key = league.to_lowercase();
        {
            let store = self.economy.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(snap) = store.snapshots.get(&key)
                && snap.is_fresh()
            {
                return snap.clone();
            }
        }
        match fetch_or_load_economy(league, false) {
            Ok(snap) => {
                let mut store = self.economy.lock().unwrap_or_else(|e| e.into_inner());
                store.snapshots.insert(key, snap.clone());
                snap
            }
            Err(_) => self
                .get_cached_snapshot(league)
                .unwrap_or_else(|| EconomySnapshot {
                    league: league.to_string(),
                    ..Default::default()
                }),
        }
    }

    fn current_stats_index_nonblocking(&self) -> TradeStatsIndex {
        let guard = self.trade_stats.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .clone()
            .unwrap_or_else(TradeStatsIndex::builtin_fallback)
    }

    fn ensure_trade_stats(&self) -> TradeStatsIndex {
        {
            let guard = self.trade_stats.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(ref idx) = *guard
                && idx.loaded_from_api
            {
                return idx.clone();
            }
        }
        let fetched = fetch_or_load_trade_stats(&self.rate_limiter);
        let mut guard = self.trade_stats.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(fetched.clone());
        fetched
    }

    fn get_live_cache(&self, key: &str) -> Option<PriceEstimate> {
        let mut cache = self.live_cache.lock().unwrap_or_else(|e| e.into_inner());
        let ttl = Duration::from_secs(LIVE_CACHE_TTL_SECS);
        if let Some(entry) = cache.get(key) {
            if entry.inserted_at.elapsed() < ttl {
                return Some(entry.estimate.clone());
            }
            cache.remove(key);
        }
        None
    }

    fn put_live_cache(&self, key: String, estimate: PriceEstimate) {
        let mut cache = self.live_cache.lock().unwrap_or_else(|e| e.into_inner());
        let ttl = Duration::from_secs(LIVE_CACHE_TTL_SECS);
        cache.retain(|_, v| v.inserted_at.elapsed() < ttl);
        if cache.len() >= LIVE_CACHE_CAP
            && let Some(oldest_key) = cache
                .iter()
                .min_by_key(|(_, v)| v.inserted_at)
                .map(|(k, _)| k.clone())
        {
            cache.remove(&oldest_key);
        }
        cache.insert(
            key,
            LiveCacheEntry {
                inserted_at: Instant::now(),
                estimate,
            },
        );
    }
}

fn build_live_cache_key(league: &str, raw_text: &str, opts: &PriceQueryOptions) -> String {
    let opts_json = serde_json::to_string(opts).unwrap_or_default();
    let payload = format!("{league}\n{opts_json}\n{raw_text}");
    sha256_hex(payload.as_bytes())
}

// =============================================================================
// Offline Benchmark Hook (`estimate_from_json_snapshot`)
// =============================================================================

#[derive(Debug, Deserialize)]
struct SnapshotBenchmarkInput {
    #[serde(default)]
    params: EstimatorParams,
    cases: Vec<SnapshotBenchmarkCase>,
}

#[derive(Debug, Deserialize)]
struct SnapshotBenchmarkCase {
    target: ItemFeatures,
    listings: Vec<MarketListing>,
    #[serde(default = "default_divine_ex")]
    divine_ex: f64,
    #[serde(default = "default_chaos_ex")]
    chaos_ex: f64,
}

fn default_divine_ex() -> f64 {
    100.0
}

fn default_chaos_ex() -> f64 {
    3.0
}

#[derive(Debug, Serialize)]
struct SnapshotBenchmarkOutput {
    ok: bool,
    quick_sell_ex: f64,
    fair_ex: f64,
    patient_ex: f64,
    confidence: String,
    confidence_pct: u8,
    comp_count: usize,
    instant_count: usize,
    in_person_count: usize,
    filtered_outliers: usize,
    fixer_warning: Option<String>,
    comps: Vec<ComparableListing>,
}

/// Offline benchmark hook: parses a JSON snapshot `{ "params": ..., "cases": [ ... ] }`
/// and runs the exact compiled Rust estimator on every case, returning a JSON array of results.
pub fn estimate_from_json_snapshot(input_json: &str) -> Result<String, String> {
    let parsed: SnapshotBenchmarkInput = serde_json::from_str(input_json)
        .map_err(|e| format!("Invalid snapshot benchmark JSON: {e}"))?;

    let mut outputs = Vec::with_capacity(parsed.cases.len());
    for case in &parsed.cases {
        let rates = CurrencyRates {
            divine_ex: case.divine_ex,
            chaos_ex: case.chaos_ex,
        };
        let out = estimate_market_price(&case.target, &case.listings, &rates, &parsed.params);
        outputs.push(SnapshotBenchmarkOutput {
            ok: out.ok,
            quick_sell_ex: out.quick_sell_ex,
            fair_ex: out.fair_ex,
            patient_ex: out.patient_ex,
            confidence: out.confidence,
            confidence_pct: out.confidence_pct,
            comp_count: out.comp_count,
            instant_count: out.instant_count,
            in_person_count: out.in_person_count,
            filtered_outliers: out.filtered_outliers,
            fixer_warning: out.fixer_warning,
            comps: out.comps,
        });
    }

    serde_json::to_string(&outputs).map_err(|e| format!("Failed to serialize benchmark output: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::price::estimator::format_price_ex;
    use serde_json::{Value, json};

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
        assert!(!PriceService::is_priceable_clipboard("Rarity: Rare\nOnly Two Lines"));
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
        assert_eq!(format_price_ex(150.0, 100.0), "1.5 Div");
        assert_eq!(format_price_ex(200.0, 100.0), "2 Div");
        assert_eq!(format_price_ex(12500.0, 100.0), "125 Div");
    }

    #[test]
    fn loading_placeholder_builds_without_network() {
        let svc = PriceService::new(&PriceConfig::default());
        let clip = "\
Item Class: Boots
Rarity: Rare
Storm Stride
Expert Silk Slippers
--------
Energy Shield: 150 (augmented)
--------
30% increased Movement Speed
+90 to maximum Life
+40% to Fire Resistance
";
        let est = svc.build_loading_placeholder(clip, "Standard", &PriceQueryOptions::default());
        assert!(est.loading);
        assert!(!est.ok);
        assert_eq!(est.source, "trade2-comps");
        assert!(!est.active_filters.is_empty());
        assert!(est.active_filters.iter().any(|f| f.is_anchor));
    }
}
