pub mod economy;
pub mod estimator;
pub mod model_v3;
pub mod trade_api;
pub mod wealth;

pub use economy::EconomyError;
pub use estimator::{
    CurrencyRates, EstimatorParams, ItemFeatures, MarketListing, OfflinePriceEstimate,
    estimate_market_price, estimate_offline_price,
};
pub use trade_api::TradeApiError;
pub use wealth::{
    CharacterWealth, SellDecision, SellStrictness, format_sell_threshold_hint,
    is_sell_callout_threshold,
};

use economy::{
    EconomyHit, EconomySnapshot, detect_current_league, fetch_or_load_economy,
    load_cached_detected_league, load_cached_economy,
};
use estimator::EstimatorOutput;
use poe2_core::config::PriceConfig;
use poe2_core::fmt::format_wait_short;
use poe2_core::item_text::{
    clean_mod_line, first_signed_num, parse_item_header, parse_item_header_slices, parse_range_avg,
    strip_ascii_suffix_ci, strip_bracket_markup_cow,
};
use poe2_core::types::{
    AngeSafetyInfo, ComparableListing, ItemHeader, ItemRarity, PriceConfidence, PriceEstimate,
    PriceFilterSpec, PriceQueryOptions, PriceSource, ProfitVerifyProbe, SlotDecision,
    TradeProbeOutcome,
};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::fs;
use std::io::{Cursor, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime};
use trade_api::{
    STATS_CACHE_TTL_SECS, TradeRateLimiter, TradeSearchContext, TradeStatsIndex,
    build_default_filters, build_trade_economy_item_url, build_trade_item_search_url,
    build_trade_web_url, fetch_live_comps_with_prefilters, fetch_or_load_trade_stats,
    load_cached_trade_stats_with_age, sha256_digest, sha256_hex, trade_stats_cache_age,
    validate_live_trade_target,
};

const LIVE_CACHE_TTL_SECS: u64 = 10 * 60;
const LIVE_CACHE_CAP: usize = 128;
const LEAGUE_DETECT_TTL_SECS: u64 = 15 * 60;
const LEAGUE_DETECT_RETRY_SECS: u64 = 60;
const WEALTH_CACHE_CAP: usize = 32;
const PARSE_CACHE_CAP: usize = 8;
const ECONOMY_SNAPSHOT_CAP: usize = 4;
const ECONOMY_REFRESH_RETRY_SECS: u64 = 60;
const ECONOMY_INFLIGHT_WAIT_MS: u64 = 3500;
const LEAGUE_DETECT_INFLIGHT_WAIT_MS: u64 = 2500;
const STATS_RETRY_BACKOFF_SECS: u64 = 5 * 60;
const STATS_INFLIGHT_WAIT_MS: u64 = 5000;

struct EconomyStore {
    snapshots: HashMap<String, Arc<EconomySnapshot>>,
    refreshing: HashSet<String>,
    last_refresh_attempt: HashMap<String, Instant>,
    /// Negative cache for missing on-disk economy files (60s TTL) to skip redundant `open()` syscalls.
    missing_disk_cache: HashMap<String, Instant>,
    /// `(league_name, cached_at, verified_live)` — unverified disk fallbacks (`verified_live == false`)
    /// never suppress live `detect_current_league()` when network detection is allowed.
    detected_league: Option<(String, Instant, bool)>,
    detecting_league: bool,
    last_league_detect_attempt: Option<Instant>,
}

impl EconomyStore {
    /// Inserts or replaces a league snapshot while enforcing monotonic `fetched_epoch`
    /// (so a stale background fallback can never regress a fresher in-memory snapshot)
    /// and bounding retained RAM across league switches.
    fn insert_snapshot(&mut self, key: String, snap: Arc<EconomySnapshot>) {
        self.missing_disk_cache.remove(&key);
        if let Some(cur) = self.snapshots.get(&key)
            && cur.fetched_epoch > snap.fetched_epoch
        {
            return;
        }
        if self.snapshots.len() >= ECONOMY_SNAPSHOT_CAP && !self.snapshots.contains_key(&key) {
            self.snapshots.retain(|_, s| s.is_fresh());
            if self.snapshots.len() >= ECONOMY_SNAPSHOT_CAP
                && let Some(oldest) = self
                    .snapshots
                    .iter()
                    .min_by_key(|(_, s)| s.fetched_epoch)
                    .map(|(k, _)| k.clone())
            {
                self.snapshots.remove(&oldest);
            }
        }
        self.snapshots.insert(key, snap);
    }

    fn record_refresh_attempt(&mut self, key: String, now: Instant) {
        if self.last_refresh_attempt.len() >= 16 && !self.last_refresh_attempt.contains_key(&key) {
            let retry = Duration::from_secs(ECONOMY_REFRESH_RETRY_SECS);
            self.last_refresh_attempt.retain(|_, t| t.elapsed() < retry);
        }
        self.last_refresh_attempt.insert(key, now);
    }

    fn is_disk_missing_recent(&self, key: &str) -> bool {
        self.missing_disk_cache
            .get(key)
            .is_some_and(|t| t.elapsed() < Duration::from_secs(ECONOMY_REFRESH_RETRY_SECS))
    }

    fn record_disk_missing(&mut self, key: String, now: Instant) {
        if self.missing_disk_cache.len() >= 16 && !self.missing_disk_cache.contains_key(&key) {
            let ttl = Duration::from_secs(ECONOMY_REFRESH_RETRY_SECS);
            self.missing_disk_cache.retain(|_, t| t.elapsed() < ttl);
        }
        self.missing_disk_cache.insert(key, now);
    }
}

#[inline]
fn with_lowercase_key<R>(s: &str, f: impl FnOnce(&str) -> R) -> R {
    if s.is_ascii() {
        if s.bytes().all(|b| !b.is_ascii_uppercase()) {
            return f(s);
        }
        if s.len() <= 128 {
            let mut buf = [0u8; 128];
            let bytes = s.as_bytes();
            for (dst, &src) in buf[..bytes.len()].iter_mut().zip(bytes) {
                *dst = src.to_ascii_lowercase();
            }
            let low = std::str::from_utf8(&buf[..bytes.len()]).unwrap_or("");
            return f(low);
        }
    }
    let low = s.to_lowercase();
    f(&low)
}

struct LeagueDetectGuard {
    economy: Arc<Mutex<EconomyStore>>,
    economy_cv: Arc<Condvar>,
}

impl Drop for LeagueDetectGuard {
    fn drop(&mut self) {
        {
            let mut store = self.economy.lock().unwrap_or_else(|e| e.into_inner());
            store.detecting_league = false;
        }
        self.economy_cv.notify_all();
    }
}

struct CachedTradeStats {
    index: TradeStatsIndex,
    next_refresh_after: Instant,
}

struct StatsRefreshGuard<'a> {
    refreshing: &'a Mutex<bool>,
    cv: &'a Condvar,
}

impl Drop for StatsRefreshGuard<'_> {
    fn drop(&mut self) {
        {
            let mut flag = self.refreshing.lock().unwrap_or_else(|e| e.into_inner());
            *flag = false;
        }
        self.cv.notify_all();
    }
}

struct RefreshGuard {
    economy: Arc<Mutex<EconomyStore>>,
    economy_cv: Arc<Condvar>,
    key: String,
}

impl Drop for RefreshGuard {
    fn drop(&mut self) {
        {
            let mut store = self.economy.lock().unwrap_or_else(|e| e.into_inner());
            store.refreshing.remove(&self.key);
        }
        self.economy_cv.notify_all();
    }
}

struct LastClipboardParse {
    sha256: [u32; 8],
    features: Arc<ItemFeatures>,
    /// Optional cached default filters keyed by `(min_roll_ratio_bits, stats_loaded_from_api)`.
    default_filters: Option<(u64, bool, Vec<PriceFilterSpec>)>,
}

struct LiveCacheEntry {
    inserted_at: Instant,
    last_accessed: Instant,
    estimate: Arc<PriceEstimate>,
}

struct WealthCacheEntry {
    mtime: Option<SystemTime>,
    file_len: u64,
    league: String,
    economy_epoch: u64,
    wealth: CharacterWealth,
}

/// Thread-safe PoE 2 Market Pricing Engine combining `<1 ms` local economy lookups
/// (`poe.ninja` + `poe2scout`) with rate-limit-safe GGG Trade2 live comp estimation.
///
/// Internally split across fine-grained mutexes so `<1 ms` economy lookups never block
/// while a background thread runs a live Trade2 search or economy refresh.
pub struct PriceService {
    cfg: RwLock<PriceConfig>,
    economy: Arc<Mutex<EconomyStore>>,
    economy_cv: Arc<Condvar>,
    trade_stats: Mutex<Option<CachedTradeStats>>,
    refreshing_stats: Mutex<bool>,
    stats_cv: Condvar,
    last_parse: Mutex<VecDeque<LastClipboardParse>>,
    rate_limiter: Mutex<TradeRateLimiter>,
    live_cache: Mutex<HashMap<String, Box<LiveCacheEntry>>>,
    wealth_cache: Mutex<HashMap<PathBuf, WealthCacheEntry>>,
}

impl fmt::Debug for PriceService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PriceService").finish_non_exhaustive()
    }
}

impl PriceService {
    pub fn new(cfg: &PriceConfig) -> Self {
        // Lazy-initialize both `trade_stats` (987 KB JSON / ~693 KB resident) and `live_cache`
        // (0 bytes until first live lookup instead of 168 KB eager empty hash table).
        Self {
            cfg: RwLock::new(cfg.clone()),
            economy: Arc::new(Mutex::new(EconomyStore {
                snapshots: HashMap::new(),
                refreshing: HashSet::new(),
                last_refresh_attempt: HashMap::new(),
                missing_disk_cache: HashMap::new(),
                detected_league: None,
                detecting_league: false,
                last_league_detect_attempt: None,
            })),
            economy_cv: Arc::new(Condvar::new()),
            trade_stats: Mutex::new(None),
            refreshing_stats: Mutex::new(false),
            stats_cv: Condvar::new(),
            last_parse: Mutex::new(VecDeque::with_capacity(PARSE_CACHE_CAP)),
            rate_limiter: Mutex::new(TradeRateLimiter::default()),
            live_cache: Mutex::new(HashMap::new()),
            wealth_cache: Mutex::new(HashMap::new()),
        }
    }

    /// Updates the live [`PriceConfig`] used by query defaults, league resolution, and
    /// `SELL!` evaluation whenever `config.toml` reloads or UI preferences change.
    pub fn update_config(&self, cfg: &PriceConfig) {
        let mut guard = self.cfg.write().unwrap_or_else(|e| e.into_inner());
        *guard = cfg.clone();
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
    /// and pre-load cached `trade2_stats.json` from disk without blocking UI startup.
    pub fn warm_cache_async(svc: Arc<Self>, league: String) {
        let _ = thread::Builder::new()
            .name("price-cache-warm".to_string())
            .stack_size(512 * 1024)
            .spawn(move || {
                let effective_league = svc.resolve_league(&league, true);
                let _ = svc.ensure_economy_snapshot(&effective_league);
                svc.warm_trade_stats_from_disk();
                poe2_core::platform::trim_process_heap();
            });
    }

    fn warm_trade_stats_from_disk(&self) {
        {
            let guard = self.trade_stats.lock().unwrap_or_else(|e| e.into_inner());
            if guard.as_ref().is_some_and(|c| c.index.loaded_from_api) {
                return;
            }
        }
        let Some((idx, age_opt)) = load_cached_trade_stats_with_age() else {
            return;
        };
        let now = Instant::now();
        let ttl = Duration::from_secs(STATS_CACHE_TTL_SECS);
        let remaining = age_opt
            .and_then(|age| ttl.checked_sub(age))
            .unwrap_or(Duration::ZERO);
        let next_refresh_after = now.checked_add(remaining).unwrap_or(now);
        let mut guard = self.trade_stats.lock().unwrap_or_else(|e| e.into_inner());
        if guard.as_ref().is_some_and(|c| c.index.loaded_from_api) {
            return;
        }
        *guard = Some(CachedTradeStats {
            index: idx,
            next_refresh_after,
        });
    }

    /// Returns the best resolved non-empty PoE 2 league name without blocking on network I/O.
    /// Precedence: explicit `requested` -> live `PriceConfig.league` -> live-verified detected
    /// league -> disk-cached detected league -> `"Standard"` (scheduling single-flight,
    /// cooldown-throttled background league detection whenever no fresh live league is verified).
    pub fn effective_league(&self, requested: &str) -> String {
        self.resolve_league(requested, false)
    }

    /// Returns the in-memory cached `Arc<EconomySnapshot>` for `league` without blocking on
    /// network I/O (falling back to loading from disk once into the in-memory cache if absent).
    pub fn cached_snapshot(&self, league: &str) -> Option<Arc<EconomySnapshot>> {
        let effective = self.resolve_league_cow(league, false);
        self.get_cached_snapshot(&effective)
    }

    /// Returns live `(divine_ex, chaos_ex)` rates from in-memory or disk economy cache
    /// (`<1 ms`, no blocking network I/O), or `None` when no valid cached/fetched live rate
    /// is available yet (never returning fabricated `100.0 / 3.0` fallback defaults).
    pub fn try_live_rates(&self, league: &str) -> Option<(f64, f64)> {
        let effective = self.resolve_league_cow(league, false);
        let snap = self.get_cached_snapshot(&effective)?;
        if snap.fetched_epoch == 0 || !snap.currency_rates_live {
            return None;
        }
        let div = snap.divine_ex_rate;
        let chaos = snap.chaos_ex_rate;
        if div.is_finite() && div > 0.0 && chaos.is_finite() && chaos > 0.0 {
            Some((div, chaos))
        } else {
            None
        }
    }

    /// Returns the embedded offline pricing model's reference Divine-to-Exalt rate when no live
    /// economy rate has been fetched/cached yet, preventing a 3–4× downward distortion from the
    /// legacy `100.0` fallback during offline or cold-start assessments.
    fn offline_model_ref_divine_ex() -> f64 {
        crate::model_v3::model_ref_divine_ex()
            .map(f64::from)
            .filter(|&d| d.is_finite() && d > 1.0)
            .unwrap_or(100.0)
    }

    fn live_rates_resolved(&self, effective_league: &str) -> (f64, f64) {
        if let Some(snap) = self.get_cached_snapshot(effective_league) {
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

    /// Returns live `(divine_ex, chaos_ex)` rates from in-memory or disk economy cache
    /// (`<1 ms`, no blocking network I/O), falling back to `(100.0, 3.0)` when offline.
    pub fn live_rates(&self, league: &str) -> (f64, f64) {
        let effective = self.resolve_league_cow(league, false);
        self.live_rates_resolved(&effective)
    }

    /// Estimates the active character's equipped gear wealth from a PoB 2 build `.xml` file
    /// in `<1 ms` using only local cached economy snapshots (zero blocking network I/O).
    /// Cached in-memory by `(xml_path, mtime, file_len, league, economy_epoch)` so repeated
    /// Ctrl+C checks are `O(1)`.
    pub fn estimate_build_wealth(&self, xml_path: &Path, league: &str) -> CharacterWealth {
        let effective_league = self.resolve_league_cow(league, false);
        let snap = self.get_cached_snapshot(&effective_league);
        let fallback_div_ex = snap
            .as_ref()
            .map(|s| s.divine_ex_rate)
            .filter(|&r| r.is_finite() && r > 0.0)
            .unwrap_or(100.0);
        let economy_epoch = snap.as_ref().map(|s| s.fetched_epoch).unwrap_or(0);

        let Ok(meta) = fs::metadata(xml_path) else {
            return CharacterWealth {
                divine_ex_rate: fallback_div_ex,
                ..Default::default()
            };
        };
        let mtime = meta.modified().ok();
        let file_len = meta.len();

        {
            let cache = self.wealth_cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = cache.get(xml_path)
                && entry.mtime == mtime
                && entry.file_len == file_len
                && entry.league.eq_ignore_ascii_case(&effective_league)
                && entry.economy_epoch == economy_epoch
            {
                return entry.wealth.clone();
            }
        }

        let Ok(xml) = fs::read_to_string(xml_path) else {
            return CharacterWealth {
                divine_ex_rate: fallback_div_ex,
                ..Default::default()
            };
        };
        let items = wealth::extract_equipped_items_from_pob_xml(&xml);
        let computed = wealth::estimate_character_wealth(&items, snap.as_deref(), fallback_div_ex);

        {
            let mut cache = self.wealth_cache.lock().unwrap_or_else(|e| e.into_inner());
            if cache.len() >= WEALTH_CACHE_CAP && !cache.contains_key(xml_path) {
                cache.clear();
            }
            cache.insert(
                xml_path.to_path_buf(),
                WealthCacheEntry {
                    mtime,
                    file_len,
                    league: effective_league.into_owned(),
                    economy_epoch,
                    wealth: computed.clone(),
                },
            );
        }

        computed
    }

    /// Evaluates the wealth-calibrated dynamic `SELL!` decision for a priced item using
    /// `cfg_override` (if provided) or this service's [`PriceConfig`].
    pub fn evaluate_sell(
        &self,
        price_only: bool,
        decision: Option<SlotDecision>,
        estimate: &PriceEstimate,
        wealth: Option<&CharacterWealth>,
        cfg_override: Option<&PriceConfig>,
    ) -> SellDecision {
        let est_tts = estimate
            .sellability
            .as_ref()
            .map(|s| s.expected_sell_hours)
            .filter(|h| h.is_finite() && *h >= 0.0);
        if let Some(cfg) = cfg_override {
            wealth::evaluate_sell_decision(price_only, decision, estimate, wealth, cfg, est_tts)
        } else {
            let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            wealth::evaluate_sell_decision(price_only, decision, estimate, wealth, &cfg, est_tts)
        }
    }

    /// `<1 ms` local lookup for Currency, Runes, Soul Cores, Essences, Fragments, Uncut Gems,
    /// Omens, Idols, and Uniques using cached `poe.ninja` + `poe2scout` snapshots.
    /// Never blocks on network requests.
    pub fn try_instant_economy_price(&self, raw_text: &str, league: &str) -> Option<PriceEstimate> {
        if !Self::is_priceable_clipboard(raw_text) {
            return None;
        }
        let (item_class, rarity, name, base) = parse_item_header_slices(raw_text);
        let effective_league = self.resolve_league_cow(league, false);
        let snap = self.get_cached_snapshot(&effective_league)?;
        let hit = snap.lookup_item_with_text(name, base, rarity, item_class, raw_text)?;
        self.build_economy_estimate_parts(
            name,
            base,
            ItemRarity::from_str_lossy(rarity),
            raw_text,
            &effective_league,
            &snap,
            &hit,
        )
    }

    fn build_economy_estimate(
        &self,
        hdr: &ItemHeader,
        raw_text: &str,
        effective_league: &str,
        snap: &EconomySnapshot,
        hit: &EconomyHit,
    ) -> Option<PriceEstimate> {
        self.build_economy_estimate_parts(
            &hdr.name,
            &hdr.base,
            hdr.rarity,
            raw_text,
            effective_league,
            snap,
            hit,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn build_economy_estimate_parts(
        &self,
        item_name: &str,
        item_base: &str,
        rarity: ItemRarity,
        raw_text: &str,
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
                (PriceConfidence::High, 88u8)
            } else if hit.volume_or_qty >= 8.0 {
                (PriceConfidence::Medium, 68u8)
            } else {
                (PriceConfidence::Low, 42u8)
            }
        } else if hit.volume_or_qty >= 50.0 {
            (PriceConfidence::High, 94u8)
        } else if hit.volume_or_qty >= 5.0 {
            (PriceConfidence::High, 82u8)
        } else {
            (PriceConfidence::Medium, 65u8)
        };

        let base_name = if !item_base.is_empty() {
            item_base.to_string()
        } else {
            item_name.to_string()
        };

        // `<0.1 ms` pure-math 3:1 Reforging Bench EV for uncorrupted stackables/Waystones
        // (suppressed for Uniques and Corrupted/Mirrored/Sanctified items which cannot be reforged).
        let locked_from_reforge = is_locked_from_reforge(raw_text);
        let reforge_ev = if !hit.is_unique && !locked_from_reforge {
            snap.compute_reforge_3to1_ev(item_name).or_else(|| {
                if !item_base.is_empty() && !item_base.eq_ignore_ascii_case(item_name) {
                    snap.compute_reforge_3to1_ev(item_base)
                } else {
                    None
                }
            })
        } else {
            None
        };

        let trade_url = Some(build_trade_economy_item_url(
            effective_league,
            item_name,
            &base_name,
            hit.is_unique,
        ));
        let mut estimate = PriceEstimate {
            ok: true,
            loading: false,
            source: hit.source,
            league: effective_league.to_string(),
            item_name: item_name.to_string(),
            base_name,
            rarity,
            divine_ex_rate: snap.divine_ex_rate,
            chaos_ex_rate: snap.chaos_ex_rate,
            quick_sell_ex,
            fair_ex,
            patient_ex,
            confidence,
            confidence_pct,
            total_matches: hit.volume_or_qty.round().max(0.0) as u64,
            comp_count: 0,
            instant_count: 0,
            in_person_count: 0,
            filtered_outliers: 0,
            fixer_warning: None,
            trend_7d_pct: hit.trend_7d_pct,
            stack_size: hit.stack_size,
            trade_url,
            relaxation_note: None,
            error: None,
            histogram: Vec::new(),
            comps: Vec::new(),
            active_filters: Vec::new(),
            options: self.default_query_options(),
            reforge_ev,
            ange_safety: None,
            sellability: None,
        };
        if hit.is_unique {
            estimate.ange_safety = compute_ange_safety(raw_text, &estimate);
        }
        Some(estimate)
    }

    /// `<1 ms` in-memory lookup for a fresh live Trade2 valuation cached within the last 10 minutes
    /// (zero network I/O). Allows repeat Ctrl+C checks of recently priced items to render immediately
    /// without re-waiting on the background debounce timer.
    pub fn try_cached_live_price(
        &self,
        raw_text: &str,
        league: &str,
        opts: &PriceQueryOptions,
    ) -> Option<PriceEstimate> {
        if !Self::is_priceable_clipboard(raw_text) {
            return None;
        }
        // Fast zero-alloc exit when no live Trade2 valuations have been cached yet.
        {
            let cache = self.live_cache.lock().unwrap_or_else(|e| e.into_inner());
            if cache.is_empty() {
                return None;
            }
        }
        let effective_league = self.resolve_league_cow(league, false);
        let cache_key = build_live_cache_key_parts(
            &effective_league,
            raw_text,
            opts.same_base,
            opts.instant_only,
            opts.match_corrupted,
            sanitize_roll_ratio(opts.min_roll_ratio),
            opts.custom_filters.as_deref(),
        );
        let mut cached = self.get_live_cache(&cache_key)?;
        if cached.ok && !cached.source.is_offline() {
            cached.loading = false;
            cached.source = PriceSource::Cache;
            Some(cached)
        } else {
            None
        }
    }

    /// `<1 ms` in-memory lookup for a fresh live Trade2 valuation using the active default query
    /// options from `PriceConfig` (used by `Craft → Profit` to anchor baseline resale value with
    /// zero extra network requests).
    pub fn try_cached_live_price_default(
        &self,
        raw_text: &str,
        league: &str,
    ) -> Option<PriceEstimate> {
        let opts = {
            let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            Self::default_query_options_for(&cfg)
        };
        self.try_cached_live_price(raw_text, league, &opts)
    }

    /// Returns true if the shared GGG Trade2 rate limiter has safe burst headroom for `needed`
    /// background profit-verification probes without starving the primary `Price` tab.
    /// Reserves 2 extra search tokens and 2 extra fetch tokens so live Price checks stay snappy.
    pub fn has_profit_verify_headroom(&self, needed: usize) -> bool {
        let now = Instant::now();
        let mut lim = self.rate_limiter.lock().unwrap_or_else(|e| e.into_inner());
        lim.has_burst_headroom_at("search", needed.saturating_add(2), now)
            && lim.has_burst_headroom_at("fetch", needed.saturating_mul(2).saturating_add(2), now)
    }

    pub fn remaining_search_cooldown_secs(&self) -> Option<u64> {
        let now = Instant::now();
        let lim = self.rate_limiter.lock().unwrap_or_else(|e| e.into_inner());
        lim.remaining_cooldown_secs_at("search", now)
    }

    /// Runs a single rate-limit-safe live Trade2 verification probe for a synthesized post-craft
    /// item (`Craft → Profit` Layer 3 oracle). Reuses the 10-minute `live_cache` and forces the
    /// newly crafted mod(s) as strict `AND` `>=` filters so Trade2 returns the real competitive
    /// substitution ceiling.
    pub fn verify_craft_probe_live(
        &self,
        probe: &ProfitVerifyProbe,
        league: &str,
    ) -> TradeProbeOutcome {
        self.verify_craft_probe_live_cancellable(probe, league, &|| false)
    }

    /// Cooperative cancellable variant of [`Self::verify_craft_probe_live`]: checks `is_cancelled()`
    /// before each pipeline stage / network call (including relaxed fallback) and forwards the
    /// callback into [`TradeSearchContext`].
    pub fn verify_craft_probe_live_cancellable(
        &self,
        probe: &ProfitVerifyProbe,
        league: &str,
        is_cancelled: &(dyn Fn() -> bool + Sync),
    ) -> TradeProbeOutcome {
        if is_cancelled() {
            return TradeProbeOutcome::Inconclusive {
                note: "Live Trade verification cancelled.".to_string(),
            };
        }
        let raw_text = probe.post_clipboard.as_str();
        if !Self::is_priceable_clipboard(raw_text) {
            return TradeProbeOutcome::Inconclusive {
                note: "Could not build a live Trade search for this craft result.".to_string(),
            };
        }
        // Fast-exit BEFORE blocking league/stats/economy waits or feature extraction when GGG
        // Trade rate-limit headroom is already tight (saves CPU and protects foreground Price tab).
        let effective_league = self.resolve_league(league, false);
        let hdr = parse_item_header(raw_text.trim_start_matches('\u{feff}'));
        // Use lightweight feature extraction here; v3_pred is populated lazily only if live Trade2 succeeds.
        let mut target_features = ItemFeatures::from_clipboard_light(raw_text);
        if validate_live_trade_target(&hdr, &target_features).is_err() {
            return TradeProbeOutcome::Inconclusive {
                note: "This item type cannot be checked with live Trade comparables.".to_string(),
            };
        }
        if is_cancelled() {
            return TradeProbeOutcome::Inconclusive {
                note: "Live Trade verification cancelled.".to_string(),
            };
        }

        let stats_idx = self.ensure_trade_stats();
        if is_cancelled() {
            return TradeProbeOutcome::Inconclusive {
                note: "Live Trade verification cancelled.".to_string(),
            };
        }
        let is_fractured_probe =
            raw_text.contains("(fractured)") || raw_text.contains("Fractured Item");
        let is_high_craftable = probe.ilvl >= 75
            || matches!(hdr.rarity, ItemRarity::Magic | ItemRarity::Normal)
            || is_fractured_probe;
        let base_opts = PriceQueryOptions {
            same_base: false,
            instant_only: false,
            // Prevent uncorrupted Magic / Normal / Fractured / iLv 75+ craftable probes from
            // being anchored down against bricked Corrupted listings.
            match_corrupted: !target_features.corrupted && is_high_craftable,
            min_roll_ratio: 0.80,
            custom_filters: None,
        };
        let mut filters =
            build_default_filters(raw_text, &hdr, &target_features, &stats_idx, &base_opts);

        // Force-enable every newly crafted mod line as a strict anchor filter so Trade2 MUST
        // match items with the crafted mod, capping total enabled filters at 3 so we measure
        // the true competitive market ceiling rather than over-constraining to 0 listings.
        let mut forced_ids: Vec<String> = Vec::new();
        for mod_line in &probe.forced_mod_lines {
            let clean = clean_mod_line(mod_line);
            if clean.trim().is_empty() {
                continue;
            }
            let lookup = stats_idx
                .lookup_mod_for_category(&clean, &target_features.category)
                .or_else(|| stats_idx.lookup_mod_for_category(&clean, ""));
            let Some((stat_id, label)) = lookup else {
                continue;
            };
            if forced_ids.iter().any(|id| id == &stat_id) {
                continue;
            }
            // Use range midpoint (`parse_range_avg`) for `Adds X to Y` lines instead of `X`.
            let rolled = if clean.to_ascii_lowercase().contains(" to ") {
                let avg = parse_range_avg(&clean);
                if avg > 0.0 {
                    Some(avg)
                } else {
                    first_signed_num(&clean)
                }
            } else {
                first_signed_num(&clean)
            };
            let min_val = rolled.and_then(|v| {
                if v > 0.0 {
                    let scaled = (v * 0.80).floor();
                    Some(if v >= 2.0 { scaled.max(1.0) } else { v })
                } else {
                    None
                }
            });
            forced_ids.push(stat_id.clone());
            if let Some(existing) = filters.iter_mut().find(|f| f.id == stat_id) {
                existing.enabled = true;
                existing.is_anchor = true;
                if existing.min_value.is_none() {
                    existing.min_value = min_val;
                }
            } else {
                filters.insert(
                    0,
                    PriceFilterSpec {
                        id: stat_id,
                        label,
                        item_value: rolled.unwrap_or(1.0),
                        min_value: min_val,
                        enabled: true,
                        is_anchor: true,
                    },
                );
            }
        }

        // R8-7: Never query Trade2 without the crafted mod when forced_mod_lines failed to resolve!
        let forced_stat_cnt = forced_ids
            .iter()
            .filter(|id| {
                !id.starts_with("misc.") && !id.starts_with("type.") && !id.ends_with("#max")
            })
            .count();
        if !probe.forced_mod_lines.is_empty() && forced_stat_cnt == 0 {
            return TradeProbeOutcome::Inconclusive {
                note: "Could not map the crafted modifier(s) to Trade2 stat filters.".to_string(),
            };
        }

        // Preserve fractured_item status when probing a Fractured base/outcome!
        if is_fractured_probe && !filters.iter().any(|f| f.id == "misc.fractured_item") {
            filters.push(PriceFilterSpec {
                id: "misc.fractured_item".to_string(),
                label: "Fractured Item".to_string(),
                item_value: 1.0,
                min_value: Some(1.0),
                enabled: true,
                is_anchor: true,
            });
            forced_ids.push("misc.fractured_item".to_string());
        }

        // On high-iLv craftables (>= 75), ensure canonical `type.ilvl` min is present so endgame
        // bases aren't priced against low-iLv drops; on leveling items (< 68), add an upper-bound
        // `type.ilvl_max` cap so iLv 15–29 gear never pulls iLv 82 endgame listings as fake comps!
        if probe.ilvl >= 75
            && !filters
                .iter()
                .any(|f| f.id == "type.ilvl" || f.id == "misc.ilvl")
        {
            let min_ilvl = probe.ilvl.saturating_sub(2) as f64;
            filters.push(PriceFilterSpec {
                id: "type.ilvl".to_string(),
                label: "Item Level".to_string(),
                item_value: probe.ilvl as f64,
                min_value: Some(min_ilvl),
                enabled: true,
                is_anchor: false,
            });
        } else if probe.ilvl > 0 && probe.ilvl < 68 {
            let max_ilvl = (probe.ilvl.saturating_add(22)).min(68) as f64;
            filters.push(PriceFilterSpec {
                id: "type.ilvl_max".to_string(),
                label: "Max Item Level".to_string(),
                item_value: probe.ilvl as f64,
                min_value: Some(max_ilvl),
                enabled: true,
                is_anchor: true,
            });
            forced_ids.push("type.ilvl_max".to_string());
        }

        // Prevent `+1/+2 to Level of all ... Skills` probes from matching `+3/+4/+5` endgame items!
        let skill_caps: Vec<PriceFilterSpec> = filters
            .iter()
            .filter(|f| {
                f.enabled
                    && f.item_value >= 1.0
                    && f.item_value <= 4.0
                    && f.label.to_ascii_lowercase().contains("level of all")
                    && !f.id.ends_with("#max")
            })
            .map(|f| PriceFilterSpec {
                id: format!("{}#max", f.id),
                label: format!("{} (max)", f.label),
                item_value: f.item_value,
                min_value: Some(f.item_value),
                enabled: true,
                is_anchor: true,
            })
            .collect();
        for cap in skill_caps {
            forced_ids.push(cap.id.clone());
            filters.push(cap);
        }

        let mut had_extra_filters = false;
        if !forced_ids.is_empty() {
            // Keep all forced crafted mod filters + remaining budget up to 3 total stat filters
            // (never forcing a 4th strict filter when forced_ids already has >= 3!).
            let max_extra = 3usize.saturating_sub(forced_stat_cnt);
            let mut extra_kept = 0usize;
            for f in &mut filters {
                if forced_ids.iter().any(|id| id == &f.id) {
                    f.enabled = true;
                    f.is_anchor = true;
                } else if f.id == "type.ilvl" || f.id == "misc.ilvl" {
                    f.enabled = probe.ilvl >= 75;
                    if f.enabled {
                        f.min_value = Some(probe.ilvl.saturating_sub(2) as f64);
                    }
                } else if f.enabled {
                    if extra_kept >= max_extra {
                        f.enabled = false;
                    } else {
                        extra_kept += 1;
                        had_extra_filters = true;
                    }
                }
            }
        }

        let opts = PriceQueryOptions {
            custom_filters: Some(filters.clone()),
            ..base_opts
        };

        // Isolate craft probe cache entries from foreground `live_cache` keys so stripped
        // probe summaries (`comps: []`, `histogram: []`) can never poison the user's Price tab!
        let probe_league_key = format!("__craft_probe__:{effective_league}");
        let cache_key = build_live_cache_key(&probe_league_key, raw_text, &opts);
        if let Some(cached) = self.get_live_cache(&cache_key) {
            if cached.ok && !cached.source.is_offline() && cached.comp_count >= 2 {
                return TradeProbeOutcome::Verified {
                    fair_ex: cached.fair_ex,
                    q25_ex: cached.quick_sell_ex,
                    q75_ex: cached.patient_ex,
                    comp_count: cached.comp_count,
                    total_matches: cached.total_matches,
                    trade_url: cached.trade_url,
                    live_weight: 0.85,
                };
            }
            return TradeProbeOutcome::Inconclusive {
                note: "Recent Trade check found too few comparable listings.".to_string(),
            };
        }

        if !self.has_profit_verify_headroom(1) {
            let wait_secs = self.remaining_search_cooldown_secs();
            let note = if let Some(s) = wait_secs {
                format!(
                    "GGG Trade rate-limited (retry in {}, or use Open on Trade).",
                    format_wait_short(s)
                )
            } else {
                "Paused to save GGG Trade headroom for the Price tab. Click Verify in a moment."
                    .to_string()
            };
            return TradeProbeOutcome::RateLimited { wait_secs, note };
        }

        if is_cancelled() {
            return TradeProbeOutcome::Inconclusive {
                note: "Live Trade verification cancelled.".to_string(),
            };
        }
        let snap = self.ensure_economy_snapshot(&effective_league);
        if is_cancelled() {
            return TradeProbeOutcome::Inconclusive {
                note: "Live Trade verification cancelled.".to_string(),
            };
        }
        let rates = CurrencyRates {
            divine_ex: if snap.currency_rates_live {
                snap.divine_ex_rate
            } else {
                Self::offline_model_ref_divine_ex()
            },
            chaos_ex: snap.chaos_ex_rate,
        };
        let fallback_rates = snap.fallback_rates_override(rates.divine_ex);
        let search_ctx = TradeSearchContext {
            league: &effective_league,
            rates_in_ex: fallback_rates.as_ref().unwrap_or(&snap.rates_in_ex),
            divine_ex: rates.divine_ex,
            stats_idx: &stats_idx,
            limiter: &self.rate_limiter,
            is_cancelled: Some(is_cancelled),
        };

        let mut used_opts = opts;
        let mut live_res = fetch_live_comps_with_prefilters(
            raw_text,
            &hdr,
            &target_features,
            &used_opts,
            &search_ctx,
            None,
        );

        // 1-step fallback when strict custom AND filters returned < 2 listings: drop optional
        // extra filters and query only the forced crafted mod(s) (+ type.ilvl if >= 75) so
        // endgame multi-mod probes don't falsely fail as TradeInconclusive!
        if !is_cancelled()
            && let Ok(ref live) = live_res
            && live.listings.len() < 2
            && had_extra_filters
            && !forced_ids.is_empty()
            && self.has_profit_verify_headroom(1)
        {
            let mut relaxed_filters = filters;
            for f in &mut relaxed_filters {
                let keep = forced_ids.iter().any(|id| id == &f.id)
                    || ((f.id == "type.ilvl" || f.id == "misc.ilvl") && probe.ilvl >= 75);
                f.enabled = keep;
            }
            let relaxed_opts = PriceQueryOptions {
                custom_filters: Some(relaxed_filters),
                ..base_opts
            };
            match fetch_live_comps_with_prefilters(
                raw_text,
                &hdr,
                &target_features,
                &relaxed_opts,
                &search_ctx,
                None,
            ) {
                Ok(relaxed_live) if relaxed_live.listings.len() > live.listings.len() => {
                    used_opts = relaxed_opts;
                    live_res = Ok(relaxed_live);
                }
                Err(TradeApiError::Cancelled) => {
                    return TradeProbeOutcome::Inconclusive {
                        note: "Live Trade verification cancelled.".to_string(),
                    };
                }
                _ => {}
            }
        }

        if is_cancelled() {
            return TradeProbeOutcome::Inconclusive {
                note: "Live Trade verification cancelled.".to_string(),
            };
        }

        match live_res {
            Ok(live) => {
                if !target_features.unidentified && target_features.v3_pred.is_none() {
                    target_features.v3_pred = crate::model_v3::evaluate_v3_from_clipboard(
                        raw_text,
                        &target_features.category,
                        hdr.rarity.as_str(),
                        &hdr.name,
                        &hdr.base,
                    );
                }
                let est_params = EstimatorParams {
                    query_total: Some(live.total_matches),
                    ..EstimatorParams::default()
                };
                let est =
                    estimate_market_price(&target_features, &live.listings, &rates, &est_params);

                if let Some((eff_fair, eff_q25, eff_q75, eff_w, eff_comps)) =
                    resolve_craft_probe_live_estimate(&est, live.total_matches)
                {
                    // Post-Query Selection-Bias Guard: reject false Trade2 verification when
                    // the returned listings are far stronger endgame items (higher iLv, DPS,
                    // +Skills, or Defence) than our probed craft (survivorship bias from people
                    // only putting Perfect Essences on endgame bases!).
                    if eff_fair > 2.5 && !live.listings.is_empty() {
                        let median_f64 = |mut v: Vec<f64>| -> f64 {
                            if v.is_empty() {
                                return 0.0;
                            }
                            v.sort_by(|a, b| a.total_cmp(b));
                            v[v.len() / 2]
                        };
                        let med_ilvl = median_f64(
                            live.listings
                                .iter()
                                .filter(|l| l.features.ilvl > 0)
                                .map(|l| l.features.ilvl as f64)
                                .collect(),
                        );
                        let med_dps = median_f64(
                            live.listings
                                .iter()
                                .map(|l| l.features.pdps + l.features.edps)
                                .collect(),
                        );
                        let med_skills = median_f64(
                            live.listings
                                .iter()
                                .map(|l| l.features.plus_skills)
                                .collect(),
                        );
                        let med_def = median_f64(
                            live.listings
                                .iter()
                                .map(|l| {
                                    l.features.armour + l.features.evasion + 2.5 * l.features.es
                                })
                                .collect(),
                        );
                        let target_dps = target_features.pdps + target_features.edps;
                        let target_def = target_features.armour
                            + target_features.evasion
                            + 2.5 * target_features.es;

                        let ilvl_bias = target_features.ilvl > 0
                            && target_features.ilvl < 65
                            && med_ilvl >= (target_features.ilvl as f64) + 25.0;
                        let dps_bias = target_features.category.starts_with("weapon.")
                            && target_dps > 0.0
                            && med_dps >= target_dps * 2.5 + 80.0;
                        let skill_bias = target_features.plus_skills >= 1.0
                            && med_skills >= target_features.plus_skills + 1.5;
                        let def_bias = target_features.category.starts_with("armour.")
                            && target_def > 0.0
                            && med_def >= target_def * 3.0 + 150.0;

                        if ilvl_bias || dps_bias || skill_bias || def_bias {
                            return TradeProbeOutcome::Inconclusive {
                                note: format!(
                                    "Matched Trade listings are much stronger (median iLv {:.0}, {:.0} DPS, +{:.0} Skills) than this iLv {} base and will not reflect its resale price.",
                                    med_ilvl, med_dps, med_skills, probe.ilvl
                                ),
                            };
                        }
                    }
                    let cached_est = PriceEstimate {
                        ok: true,
                        loading: false,
                        source: PriceSource::Trade2Comps,
                        league: effective_league,
                        item_name: hdr.name,
                        base_name: hdr.base,
                        rarity: hdr.rarity,
                        divine_ex_rate: rates.divine_ex,
                        chaos_ex_rate: rates.chaos_ex,
                        quick_sell_ex: eff_q25,
                        fair_ex: eff_fair,
                        patient_ex: eff_q75,
                        confidence: est.confidence,
                        confidence_pct: est.confidence_pct,
                        total_matches: live.total_matches,
                        comp_count: eff_comps,
                        instant_count: est.instant_count,
                        in_person_count: est.in_person_count,
                        filtered_outliers: est.filtered_outliers,
                        fixer_warning: est.fixer_warning,
                        trade_url: Some(live.trade_url.clone()),
                        relaxation_note: live.relaxation_note,
                        active_filters: live.active_filters,
                        options: used_opts,
                        ..Default::default()
                    };
                    if snap.currency_rates_live {
                        self.put_live_cache(cache_key, cached_est);
                    }
                    TradeProbeOutcome::Verified {
                        fair_ex: eff_fair,
                        q25_ex: eff_q25,
                        q75_ex: eff_q75,
                        comp_count: eff_comps,
                        total_matches: live.total_matches,
                        trade_url: Some(live.trade_url),
                        live_weight: eff_w,
                    }
                } else {
                    TradeProbeOutcome::Inconclusive {
                        note: format!(
                            "Live Trade found only {} comparable listing(s) ({} total matches). Keeping estimate unverified.",
                            est.comp_count, live.total_matches
                        ),
                    }
                }
            }
            Err(err) => self.map_craft_probe_error(err),
        }
    }

    fn map_craft_probe_error(&self, err: TradeApiError) -> TradeProbeOutcome {
        match err {
            TradeApiError::Cancelled => TradeProbeOutcome::Inconclusive {
                note: "Live Trade verification cancelled.".to_string(),
            },
            TradeApiError::RateLimited { retry_after_secs } => {
                let wait_secs = self
                    .remaining_search_cooldown_secs()
                    .or(Some(retry_after_secs));
                let note = if let Some(s) = wait_secs {
                    format!(
                        "GGG Trade rate-limited (retry in {}, or use Open on Trade).",
                        format_wait_short(s)
                    )
                } else {
                    TradeApiError::RateLimited { retry_after_secs }.to_string()
                };
                TradeProbeOutcome::RateLimited { wait_secs, note }
            }
            err @ TradeApiError::HttpStatus { status: 429, .. } => {
                let wait_secs = self.remaining_search_cooldown_secs();
                let note = if let Some(s) = wait_secs {
                    format!(
                        "GGG Trade rate-limited (retry in {}, or use Open on Trade).",
                        format_wait_short(s)
                    )
                } else {
                    err.to_string()
                };
                TradeProbeOutcome::RateLimited { wait_secs, note }
            }
            other => TradeProbeOutcome::Inconclusive {
                note: format!("Live Trade check skipped: {other}"),
            },
        }
    }

    fn try_offline_model_estimate(
        raw_text: &str,
        hdr: &ItemHeader,
        features: &ItemFeatures,
        rates: &CurrencyRates,
    ) -> Option<OfflinePriceEstimate> {
        if raw_text.contains("Unidentified") && raw_text.lines().any(|l| l.trim() == "Unidentified")
        {
            return None;
        }
        if features.is_unique || hdr.rarity.is_unique_like() {
            return None;
        }
        if validate_live_trade_target(hdr, features).is_err() {
            return None;
        }
        estimate_offline_price(features, rates)
    }

    #[allow(clippy::too_many_arguments)]
    fn build_offline_estimate(
        raw_text: &str,
        features: &ItemFeatures,
        league: String,
        hdr: ItemHeader,
        base_name: String,
        rates: &CurrencyRates,
        off: OfflinePriceEstimate,
        loading: bool,
        trade_url: Option<String>,
        relaxation_note: Option<String>,
        error: Option<String>,
        active_filters: Vec<PriceFilterSpec>,
        options: PriceQueryOptions,
    ) -> PriceEstimate {
        let mut estimate = PriceEstimate {
            ok: true,
            loading,
            source: PriceSource::OfflineModel,
            league,
            item_name: hdr.name,
            base_name,
            rarity: hdr.rarity,
            divine_ex_rate: rates.divine_ex,
            chaos_ex_rate: rates.chaos_ex,
            quick_sell_ex: off.quick_sell_ex,
            fair_ex: off.fair_ex,
            patient_ex: off.patient_ex,
            confidence: off.confidence,
            confidence_pct: off.confidence_pct,
            total_matches: 0,
            comp_count: 0,
            instant_count: 0,
            in_person_count: 0,
            filtered_outliers: 0,
            fixer_warning: None,
            trend_7d_pct: None,
            stack_size: None,
            trade_url,
            relaxation_note,
            error,
            histogram: Vec::new(),
            comps: Vec::new(),
            active_filters,
            options,
            reforge_ev: None,
            ange_safety: None,
            sellability: None,
        };
        // Compute Ange Safety even when `loading == true` whenever `est.ok && est.fair_ex > 0.0`
        // so rapid Dump Queue triage (`PriceCancelled`) never loses Safe Floor or Meta Sleeper alerts!
        estimate.ange_safety = compute_ange_safety_with_features(raw_text, features, &estimate);
        estimate
    }

    /// Builds an immediate non-blocking initial estimate (`loading: true`) with pre-populated
    /// smart filters, live exchange rates, AND an instant `<1 ms` pure-Rust offline market
    /// assessment (`source: "offline-model"`) for priceable Rare/Magic/Normal gear while live
    /// Trade2 comparables load in the background and auto-update the HUD.
    pub fn build_loading_placeholder(
        &self,
        raw_text: &str,
        league: &str,
        opts: &PriceQueryOptions,
    ) -> PriceEstimate {
        let hdr = parse_item_header(raw_text.trim_start_matches('\u{feff}'));
        let raw_hash = sha256_digest(raw_text.as_bytes());
        let cached_features = {
            let guard = self.last_parse.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .iter()
                .find(|c| c.sha256 == raw_hash)
                .map(|c| Arc::clone(&c.features))
        };
        let features = cached_features
            .unwrap_or_else(|| Arc::new(ItemFeatures::from_clipboard_with_header(raw_text, &hdr)));
        let effective_league = self.resolve_league(league, false);
        let (divine_ex_rate, chaos_ex_rate) =
            self.try_live_rates(&effective_league).unwrap_or_else(|| {
                let (_, fallback_chaos) = self.live_rates_resolved(&effective_league);
                (Self::offline_model_ref_divine_ex(), fallback_chaos)
            });
        let rates = CurrencyRates {
            divine_ex: divine_ex_rate,
            chaos_ex: chaos_ex_rate,
        };

        let mut clean_opts = opts.clone();
        clean_opts.min_roll_ratio = sanitize_roll_ratio(clean_opts.min_roll_ratio);

        let mut built_default_filters: Option<(u64, bool, Vec<PriceFilterSpec>)> = None;
        let active_filters: Vec<PriceFilterSpec> = match &clean_opts.custom_filters {
            Some(custom) => custom.clone(),
            None => {
                let stats_idx = self.current_stats_index_nonblocking();
                let ratio_bits = clean_opts.min_roll_ratio.to_bits();
                let reused = {
                    let guard = self.last_parse.lock().unwrap_or_else(|e| e.into_inner());
                    guard.iter().find(|c| c.sha256 == raw_hash).and_then(|c| {
                        if let Some((rb, api, ref flt)) = c.default_filters
                            && rb == ratio_bits
                            && api == stats_idx.loaded_from_api
                        {
                            Some(flt.clone())
                        } else {
                            None
                        }
                    })
                };
                match reused {
                    Some(flt) => {
                        built_default_filters =
                            Some((ratio_bits, stats_idx.loaded_from_api, flt.clone()));
                        flt
                    }
                    None => {
                        let flt = build_default_filters(
                            raw_text,
                            &hdr,
                            &features,
                            &stats_idx,
                            &clean_opts,
                        );
                        built_default_filters =
                            Some((ratio_bits, stats_idx.loaded_from_api, flt.clone()));
                        flt
                    }
                }
            }
        };

        {
            let mut guard = self.last_parse.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(pos) = guard.iter().position(|c| c.sha256 == raw_hash) {
                guard.remove(pos);
            } else if guard.len() >= PARSE_CACHE_CAP {
                guard.pop_back();
            }
            guard.push_front(LastClipboardParse {
                sha256: raw_hash,
                features: Arc::clone(&features),
                default_filters: built_default_filters,
            });
        }

        let base_name = if !hdr.base.is_empty() {
            hdr.base.clone()
        } else {
            hdr.name.clone()
        };
        let trade_url = Some(build_trade_item_search_url(
            &hdr,
            &features,
            &active_filters,
            &clean_opts,
            &effective_league,
        ));

        if let Some(off) = Self::try_offline_model_estimate(raw_text, &hdr, &features, &rates) {
            return Self::build_offline_estimate(
                raw_text,
                &features,
                effective_league,
                hdr,
                base_name,
                &rates,
                off,
                true,
                trade_url,
                None,
                None,
                active_filters,
                clean_opts,
            );
        }

        PriceEstimate {
            ok: false,
            loading: true,
            source: PriceSource::Trade2Comps,
            league: effective_league,
            item_name: hdr.name,
            base_name,
            rarity: hdr.rarity,
            divine_ex_rate,
            chaos_ex_rate,
            quick_sell_ex: 0.0,
            fair_ex: 0.0,
            patient_ex: 0.0,
            confidence: PriceConfidence::Low,
            confidence_pct: 0,
            total_matches: 0,
            comp_count: 0,
            instant_count: 0,
            in_person_count: 0,
            filtered_outliers: 0,
            fixer_warning: None,
            trend_7d_pct: None,
            stack_size: None,
            trade_url,
            relaxation_note: None,
            error: None,
            histogram: Vec::new(),
            comps: Vec::new(),
            active_filters,
            options: clean_opts,
            reforge_ev: None,
            ange_safety: None,
            sellability: None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn build_error_estimate(
        league: String,
        hdr: ItemHeader,
        base_name: String,
        divine_ex_rate: f64,
        chaos_ex_rate: f64,
        err_msg: String,
        active_filters: Vec<PriceFilterSpec>,
        options: PriceQueryOptions,
        trade_url: Option<String>,
    ) -> PriceEstimate {
        let trade_url = trade_url.or_else(|| Some(build_trade_web_url(&league, None)));
        PriceEstimate {
            ok: false,
            loading: false,
            source: PriceSource::Trade2Comps,
            league,
            item_name: hdr.name,
            base_name,
            rarity: hdr.rarity,
            divine_ex_rate,
            chaos_ex_rate,
            quick_sell_ex: 0.0,
            fair_ex: 0.0,
            patient_ex: 0.0,
            confidence: PriceConfidence::Low,
            confidence_pct: 0,
            total_matches: 0,
            comp_count: 0,
            instant_count: 0,
            in_person_count: 0,
            filtered_outliers: 0,
            fixer_warning: None,
            trend_7d_pct: None,
            stack_size: None,
            trade_url,
            relaxation_note: None,
            error: Some(err_msg),
            histogram: Vec::new(),
            comps: Vec::new(),
            active_filters,
            options,
            reforge_ev: None,
            ange_safety: None,
            sellability: None,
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
        self.price_item_live_cancellable(raw_text, league, opts, &|| false)
            .unwrap_or_default()
    }

    /// Cooperative cancellable variant of [`Self::price_item_live`]: checks `is_cancelled()`
    /// before each pipeline stage and actively kills in-flight `curl` subprocesses within 25 ms
    /// when a newer item supersedes the current price job. Returns `None` if cancelled.
    pub fn price_item_live_cancellable(
        &self,
        raw_text: &str,
        league: &str,
        mut opts: PriceQueryOptions,
        is_cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Option<PriceEstimate> {
        if is_cancelled() {
            return None;
        }
        opts.min_roll_ratio = sanitize_roll_ratio(opts.min_roll_ratio);
        let hdr = parse_item_header(raw_text.trim_start_matches('\u{feff}'));
        let base_name = if !hdr.base.is_empty() {
            hdr.base.clone()
        } else {
            hdr.name.clone()
        };
        if !Self::is_priceable_clipboard(raw_text) {
            let effective_league = self.resolve_league(league, false);
            let (divine_ex, chaos_ex) = self.live_rates_resolved(&effective_league);
            return Some(Self::build_error_estimate(
                effective_league,
                hdr,
                base_name,
                divine_ex,
                chaos_ex,
                "Clipboard text is not a recognized PoE 2 item".to_string(),
                Vec::new(),
                opts,
                None,
            ));
        }
        let effective_league = self.resolve_league(league, true);
        if is_cancelled() {
            return None;
        }

        // 1. Check 10-minute in-memory live result cache (up to 128 entries)
        let cache_key = build_live_cache_key(&effective_league, raw_text, &opts);
        if let Some(mut cached) = self.get_live_cache(&cache_key) {
            if !cached.source.is_offline() {
                cached.source = PriceSource::Cache;
            }
            return Some(cached);
        }

        // 2. Ensure economy snapshot is available for accurate currency conversion
        let snap = self.ensure_economy_snapshot(&effective_league);
        if is_cancelled() {
            return None;
        }

        // Always route non-Unique stackable exchange items (Currency, Runes, Soul Cores,
        // Essences, Fragments, Uncut Gems, Omens, Tablets, etc.) to `<1 ms` instant economy
        // lookup regardless of rare query toggles (`same_base`/`instant_only`/`match_corrupted`).
        // Explicit `price_item_live` calls on Uniques proceed to live GGG Trade2 comps so
        // manual Re-price queries live roll-aware Unique listings instead of static poe2scout.
        if let Some(hit) = snap.lookup_item_with_text(
            &hdr.name,
            &hdr.base,
            hdr.rarity.as_str(),
            &hdr.item_class,
            raw_text,
        ) && !hit.is_unique
            && let Some(est) =
                self.build_economy_estimate(&hdr, raw_text, &effective_league, &snap, &hit)
        {
            return Some(est);
        }

        // Use `offline_model_ref_divine_ex()` instead of fabricated `100.0` whenever poe.ninja
        // Currency failed/is cold so live Divine Trade2 listings are never undervalued by 3.5x!
        let eff_divine_ex = if snap.currency_rates_live {
            snap.divine_ex_rate
        } else {
            Self::offline_model_ref_divine_ex()
        };
        let rates = CurrencyRates {
            divine_ex: eff_divine_ex,
            chaos_ex: snap.chaos_ex_rate,
        };
        let offline_rates = rates.clone();
        // Reuse cached `(sha256, Arc<ItemFeatures>)` from `build_loading_placeholder` to skip
        // duplicate 8-booster v3 inference & default filter construction on every `Ctrl+C`.
        let raw_hash = sha256_digest(raw_text.as_bytes());
        let (cached_features, cached_filters) = {
            let guard = self.last_parse.lock().unwrap_or_else(|e| e.into_inner());
            match guard.iter().find(|c| c.sha256 == raw_hash) {
                Some(c) => (Some(Arc::clone(&c.features)), c.default_filters.clone()),
                None => (None, None),
            }
        };
        let target_features = cached_features
            .unwrap_or_else(|| Arc::new(ItemFeatures::from_clipboard_with_header(raw_text, &hdr)));

        // Guard BEFORE `/data/stats` or `/search` HTTP requests so carved Skill Gems, Djinn Baryas,
        // Inscribed Ultimatums, or unmapped non-equipment items missing from `poe.ninja` NEVER
        // fire a server-wide nameless wildcard Trade2 search.
        if let Err(err) = validate_live_trade_target(&hdr, &target_features) {
            let item_url = Some(build_trade_economy_item_url(
                &effective_league,
                &hdr.name,
                &base_name,
                target_features.is_unique,
            ));
            return Some(Self::build_error_estimate(
                effective_league,
                hdr,
                base_name,
                rates.divine_ex,
                rates.chaos_ex,
                err.to_string(),
                Vec::new(),
                opts,
                item_url,
            ));
        }

        // 3. Ensure Trade2 stats index is loaded (24h cache)
        let stats_idx = self.ensure_trade_stats();
        if is_cancelled() {
            return None;
        }
        let prebuilt_default_filters = if opts.custom_filters.is_none() {
            let ratio_bits = opts.min_roll_ratio.to_bits();
            cached_filters.and_then(|(rb, api, flt)| {
                (rb == ratio_bits && api == stats_idx.loaded_from_api).then_some(flt)
            })
        } else {
            None
        };

        // 4. Fetch live comps from GGG Trade2 API
        let fallback_rates = snap.fallback_rates_override(rates.divine_ex);
        let search_ctx = TradeSearchContext {
            league: &effective_league,
            rates_in_ex: fallback_rates.as_ref().unwrap_or(&snap.rates_in_ex),
            divine_ex: rates.divine_ex,
            stats_idx: &stats_idx,
            limiter: &self.rate_limiter,
            is_cancelled: Some(is_cancelled),
        };
        match fetch_live_comps_with_prefilters(
            raw_text,
            &hdr,
            &target_features,
            &opts,
            &search_ctx,
            prebuilt_default_filters.clone(),
        ) {
            Ok(live) => {
                if is_cancelled() {
                    return None;
                }
                let est_params = EstimatorParams {
                    query_total: Some(live.total_matches),
                    ..EstimatorParams::default()
                };
                let est = estimator::estimate_market_price_owned(
                    &target_features,
                    live.listings,
                    &rates,
                    &est_params,
                );
                if est.ok {
                    // When live comps contributed `< 15%` weight (`live_weight < 0.15`), keep
                    // `source = SOURCE_OFFLINE_MODEL` so conservative Q25 `SELL!` guards and
                    // `(est)` UI indicators remain active; never cache `live_weight == 0.0`
                    // or estimates valued with non-live fallback currency rates.
                    let source = if est.live_weight < 0.15 {
                        PriceSource::OfflineModel
                    } else {
                        PriceSource::Trade2Comps
                    };
                    let mut estimate = PriceEstimate {
                        ok: true,
                        loading: false,
                        source,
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
                        error: None,
                        histogram: est.histogram,
                        comps: est.comps,
                        active_filters: live.active_filters,
                        options: opts,
                        reforge_ev: None,
                        ange_safety: None,
                        sellability: est.sellability,
                    };
                    estimate.ange_safety =
                        compute_ange_safety_with_features(raw_text, &target_features, &estimate);
                    if snap.currency_rates_live && est.live_weight > 0.0 {
                        self.put_live_cache(cache_key, estimate.clone());
                    }
                    Some(estimate)
                } else if let Some(off) = Self::try_offline_model_estimate(
                    raw_text,
                    &hdr,
                    &target_features,
                    &offline_rates,
                ) {
                    // Never cache degraded offline fallbacks in `live_cache` so Retry hits Trade2.
                    Some(Self::build_offline_estimate(
                        raw_text,
                        &target_features,
                        effective_league,
                        hdr,
                        base_name,
                        &offline_rates,
                        off,
                        false,
                        Some(live.trade_url),
                        live.relaxation_note,
                        Some(
                            "No live Trade listings matched these filters. Showing offline estimate (relax filters or use Open on Trade)."
                                .to_string(),
                        ),
                        live.active_filters,
                        opts,
                    ))
                } else {
                    Some(PriceEstimate {
                        ok: false,
                        loading: false,
                        source: PriceSource::Trade2Comps,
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
                        error: Some(
                            "No comparable listings matched these filters. Relax filters or use Open on Trade."
                                .to_string(),
                        ),
                        histogram: est.histogram,
                        comps: est.comps,
                        active_filters: live.active_filters,
                        options: opts,
                        reforge_ev: None,
                        ange_safety: None,
                        sellability: None,
                    })
                }
            }
            Err(err) => {
                if err.is_cancelled() || is_cancelled() {
                    return None;
                }
                let err_msg = err.to_string();
                let active_filters = match &opts.custom_filters {
                    Some(custom) => custom.clone(),
                    None => prebuilt_default_filters.unwrap_or_else(|| {
                        build_default_filters(raw_text, &hdr, &target_features, &stats_idx, &opts)
                    }),
                };
                let fallback_trade_url = Some(build_trade_item_search_url(
                    &hdr,
                    &target_features,
                    &active_filters,
                    &opts,
                    &effective_league,
                ));
                if let Some(off) = Self::try_offline_model_estimate(
                    raw_text,
                    &hdr,
                    &target_features,
                    &offline_rates,
                ) {
                    Some(Self::build_offline_estimate(
                        raw_text,
                        &target_features,
                        effective_league,
                        hdr,
                        base_name,
                        &offline_rates,
                        off,
                        false,
                        fallback_trade_url,
                        None,
                        Some(format!(
                            "{} · Showing offline estimate",
                            err_msg.trim_end_matches('.')
                        )),
                        active_filters,
                        opts,
                    ))
                } else {
                    Some(Self::build_error_estimate(
                        effective_league,
                        hdr,
                        base_name,
                        rates.divine_ex,
                        rates.chaos_ex,
                        err_msg,
                        active_filters,
                        opts,
                        fallback_trade_url,
                    ))
                }
            }
        }
    }

    pub fn default_query_options_for(cfg: &PriceConfig) -> PriceQueryOptions {
        PriceQueryOptions {
            same_base: cfg.same_base_default,
            instant_only: cfg.instant_only_default,
            match_corrupted: cfg.match_corrupted_default,
            min_roll_ratio: PriceConfig::clamp_min_roll_ratio(cfg.default_min_roll_ratio),
            custom_filters: None,
        }
    }

    fn default_query_options(&self) -> PriceQueryOptions {
        let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
        Self::default_query_options_for(&cfg)
    }

    fn resolve_league_cow<'a>(
        &self,
        requested: &'a str,
        allow_network_detect: bool,
    ) -> Cow<'a, str> {
        let req = requested.trim();
        if !req.is_empty() {
            return Cow::Borrowed(req);
        }
        Cow::Owned(self.resolve_league_inner(
            requested,
            allow_network_detect,
            detect_current_league,
            true,
            Duration::from_millis(LEAGUE_DETECT_INFLIGHT_WAIT_MS),
        ))
    }

    fn resolve_league(&self, requested: &str, allow_network_detect: bool) -> String {
        self.resolve_league_inner(
            requested,
            allow_network_detect,
            detect_current_league,
            true,
            Duration::from_millis(LEAGUE_DETECT_INFLIGHT_WAIT_MS),
        )
    }

    fn resolve_league_inner<F>(
        &self,
        requested: &str,
        allow_network_detect: bool,
        detect_fn: F,
        spawn_bg_detect: bool,
        inflight_wait: Duration,
    ) -> String
    where
        F: FnOnce() -> Result<String, EconomyError>,
    {
        // Prefer non-empty caller-supplied `requested` over live `self.cfg.league` so explicit
        // RPC/UI league overrides take effect immediately; fall back to live config override,
        // then live-verified detected league -> disk cache -> "Standard".
        let req = requested.trim();
        if !req.is_empty() {
            return req.to_string();
        }
        {
            let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            if let Some(ref cfg_league) = cfg.league {
                let trimmed = cfg_league.trim();
                if !trimmed.is_empty() {
                    return trimmed.to_string();
                }
            }
        }
        let cached_in_mem: Option<(String, bool)> = {
            let store = self.economy.lock().unwrap_or_else(|e| e.into_inner());
            store
                .detected_league
                .as_ref()
                .and_then(|(name, ts, verified_live)| {
                    let trimmed = name.trim();
                    if trimmed.is_empty() {
                        return None;
                    }
                    let fresh_live = *verified_live
                        && ts.elapsed() < Duration::from_secs(LEAGUE_DETECT_TTL_SECS);
                    Some((trimmed.to_string(), fresh_live))
                })
        };
        if let Some((name, true)) = cached_in_mem {
            return name;
        }
        if allow_network_detect {
            // Wait up to ~2.5s for an in-flight background league detect (e.g. from boot warmup)
            // instead of falling back immediately to `"Standard"`, while still honoring the 60s
            // retry cooldown and single-flight guard so outages never stall every Ctrl+C.
            let should_detect = {
                let mut store = self.economy.lock().unwrap_or_else(|e| e.into_inner());
                if store.detecting_league {
                    let deadline = Instant::now() + inflight_wait;
                    while store.detecting_league {
                        let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                            break;
                        };
                        if rem.is_zero() {
                            break;
                        }
                        let (guard, timeout_res) = self
                            .economy_cv
                            .wait_timeout(store, rem)
                            .unwrap_or_else(|e| e.into_inner());
                        store = guard;
                        if timeout_res.timed_out() {
                            break;
                        }
                    }
                }
                let has_fresh_live = store.detected_league.as_ref().is_some_and(|(_, ts, live)| {
                    *live && ts.elapsed() < Duration::from_secs(LEAGUE_DETECT_TTL_SECS)
                });
                let cooled = store
                    .last_league_detect_attempt
                    .is_none_or(|t| t.elapsed() >= Duration::from_secs(LEAGUE_DETECT_RETRY_SECS));
                if !has_fresh_live && !store.detecting_league && cooled {
                    store.detecting_league = true;
                    store.last_league_detect_attempt = Some(Instant::now());
                    true
                } else {
                    false
                }
            };
            if should_detect {
                let _guard = LeagueDetectGuard {
                    economy: Arc::clone(&self.economy),
                    economy_cv: Arc::clone(&self.economy_cv),
                };
                match detect_fn() {
                    Ok(detected) if !detected.trim().is_empty() => {
                        let clean = detected.trim().to_string();
                        let mut store = self.economy.lock().unwrap_or_else(|e| e.into_inner());
                        store.detected_league = Some((clean.clone(), Instant::now(), true));
                        return clean;
                    }
                    _ => {
                        let mut store = self.economy.lock().unwrap_or_else(|e| e.into_inner());
                        store.last_league_detect_attempt = Some(Instant::now());
                    }
                }
            } else {
                let fresh_now = {
                    let store = self.economy.lock().unwrap_or_else(|e| e.into_inner());
                    store.detected_league.as_ref().and_then(|(name, ts, live)| {
                        let trimmed = name.trim();
                        if !trimmed.is_empty()
                            && *live
                            && ts.elapsed() < Duration::from_secs(LEAGUE_DETECT_TTL_SECS)
                        {
                            Some(trimmed.to_string())
                        } else {
                            None
                        }
                    })
                };
                if let Some(name) = fresh_now {
                    return name;
                }
            }
        } else if spawn_bg_detect {
            // No fresh live-verified league (e.g. daemon booted offline or disk cache is stale):
            // trigger single-flight, 60s cooldown-throttled background detection so we never stay
            // pinned to `"Standard"` or a stale last-league disk file forever.
            self.spawn_background_league_detect();
        }
        if let Some((name, false)) = cached_in_mem {
            return name;
        }
        if let Some(cached) = load_cached_detected_league() {
            // Store as unverified (`verified_live = false`) so an old `economy_current_league.txt`
            // NEVER blocks `detect_current_league()` when `allow_network_detect == true` runs.
            let mut store = self.economy.lock().unwrap_or_else(|e| e.into_inner());
            if store.detected_league.is_none() {
                store.detected_league = Some((cached.clone(), Instant::now(), false));
            }
            return cached;
        }
        "Standard".to_string()
    }

    fn spawn_background_league_detect(&self) {
        self.spawn_background_league_detect_with(detect_current_league, true);
    }

    fn spawn_background_league_detect_with<F>(&self, detect_fn: F, warm_economy: bool) -> bool
    where
        F: FnOnce() -> Result<String, EconomyError> + Send + 'static,
    {
        let should_spawn = {
            let mut store = self.economy.lock().unwrap_or_else(|e| e.into_inner());
            let has_fresh_live = store.detected_league.as_ref().is_some_and(|(_, ts, live)| {
                *live && ts.elapsed() < Duration::from_secs(LEAGUE_DETECT_TTL_SECS)
            });
            let cooled = store
                .last_league_detect_attempt
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(LEAGUE_DETECT_RETRY_SECS));
            if !has_fresh_live && !store.detecting_league && cooled {
                store.detecting_league = true;
                store.last_league_detect_attempt = Some(Instant::now());
                true
            } else {
                false
            }
        };
        if !should_spawn {
            return false;
        }
        let eco_arc = Arc::clone(&self.economy);
        let cv_arc = Arc::clone(&self.economy_cv);
        let spawned = thread::Builder::new()
            .name("price-league-detect".to_string())
            .stack_size(512 * 1024)
            .spawn(move || {
                let guard = LeagueDetectGuard {
                    economy: Arc::clone(&eco_arc),
                    economy_cv: Arc::clone(&cv_arc),
                };
                match detect_fn() {
                    Ok(detected) if !detected.trim().is_empty() => {
                        let clean = detected.trim().to_string();
                        let key = clean.to_lowercase();
                        let should_refresh = {
                            let mut store = eco_arc.lock().unwrap_or_else(|e| e.into_inner());
                            store.detected_league = Some((clean.clone(), Instant::now(), true));
                            let needs_snap = warm_economy
                                && store.snapshots.get(&key).is_none_or(|s| !s.is_fresh());
                            if needs_snap && store.refreshing.insert(key.clone()) {
                                store.record_refresh_attempt(key.clone(), Instant::now());
                                true
                            } else {
                                false
                            }
                        };
                        // Release `detecting_league` immediately BEFORE fetching economy so
                        // waiters on `resolve_league` wake up as soon as the league is known!
                        drop(guard);
                        if should_refresh {
                            let _refresh_guard = RefreshGuard {
                                economy: Arc::clone(&eco_arc),
                                economy_cv: Arc::clone(&cv_arc),
                                key: key.clone(),
                            };
                            if let Ok(snap) = fetch_or_load_economy(&clean, false) {
                                let mut store = eco_arc.lock().unwrap_or_else(|e| e.into_inner());
                                store.insert_snapshot(key, Arc::new(snap));
                            }
                            poe2_core::platform::trim_process_heap();
                        }
                    }
                    _ => {
                        let mut store = eco_arc.lock().unwrap_or_else(|e| e.into_inner());
                        store.last_league_detect_attempt = Some(Instant::now());
                    }
                }
            });
        if spawned.is_err() {
            {
                let mut store = self.economy.lock().unwrap_or_else(|e| e.into_inner());
                store.detecting_league = false;
            }
            self.economy_cv.notify_all();
            return false;
        }
        true
    }

    fn spawn_background_economy_refresh(&self, league: &str, key: &str) {
        let should_spawn = {
            let mut store = self.economy.lock().unwrap_or_else(|e| e.into_inner());
            let cooled = store
                .last_refresh_attempt
                .get(key)
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(ECONOMY_REFRESH_RETRY_SECS));
            if cooled && store.refreshing.insert(key.to_string()) {
                store.record_refresh_attempt(key.to_string(), Instant::now());
                true
            } else {
                false
            }
        };
        if !should_spawn {
            return;
        }
        let eco_arc = Arc::clone(&self.economy);
        let cv_arc = Arc::clone(&self.economy_cv);
        let league_owned = league.to_string();
        let key_owned = key.to_string();
        let spawned = thread::Builder::new()
            .name("price-econ-refresh".to_string())
            .stack_size(512 * 1024)
            .spawn(move || {
                let _guard = RefreshGuard {
                    economy: Arc::clone(&eco_arc),
                    economy_cv: Arc::clone(&cv_arc),
                    key: key_owned.clone(),
                };
                match fetch_or_load_economy(&league_owned, false) {
                    Ok(fresh) => {
                        let is_fresh = fresh.is_fresh();
                        let mut store = eco_arc.lock().unwrap_or_else(|e| e.into_inner());
                        store.insert_snapshot(key_owned.clone(), Arc::new(fresh));
                        if !is_fresh {
                            store.record_refresh_attempt(key_owned, Instant::now());
                        }
                    }
                    Err(_) => {
                        let mut store = eco_arc.lock().unwrap_or_else(|e| e.into_inner());
                        store.record_refresh_attempt(key_owned, Instant::now());
                    }
                }
                poe2_core::platform::trim_process_heap();
            });
        if spawned.is_err() {
            {
                let mut store = self.economy.lock().unwrap_or_else(|e| e.into_inner());
                store.refreshing.remove(key);
            }
            self.economy_cv.notify_all();
        }
    }

    fn get_cached_snapshot(&self, league: &str) -> Option<Arc<EconomySnapshot>> {
        let (cached, disk_missing_recent) = with_lowercase_key(league, |key| {
            let store = self.economy.lock().unwrap_or_else(|e| e.into_inner());
            (
                store.snapshots.get(key).map(Arc::clone),
                store.is_disk_missing_recent(key),
            )
        });
        if let Some(snap) = cached {
            if !snap.is_fresh() {
                with_lowercase_key(league, |key| {
                    self.spawn_background_economy_refresh(league, key);
                });
            }
            return Some(snap);
        }
        if !disk_missing_recent {
            if let Some((disk_snap, fresh)) = load_cached_economy(league) {
                let arc = Arc::new(disk_snap);
                let key = league.to_lowercase();
                {
                    let mut store = self.economy.lock().unwrap_or_else(|e| e.into_inner());
                    store.insert_snapshot(key.clone(), Arc::clone(&arc));
                }
                if !fresh || !arc.is_fresh() {
                    self.spawn_background_economy_refresh(league, &key);
                }
                return Some(arc);
            }
            if !league.trim().is_empty() {
                let key = league.to_lowercase();
                let mut store = self.economy.lock().unwrap_or_else(|e| e.into_inner());
                store.record_disk_missing(key, Instant::now());
            }
        }
        // Cold cache miss (e.g. daemon booted offline or user switched leagues): trigger
        // single-flight + 60s cooldown-protected background refresh so the cache self-heals.
        if !league.trim().is_empty() {
            with_lowercase_key(league, |key| {
                self.spawn_background_economy_refresh(league, key);
            });
        }
        None
    }

    fn ensure_economy_snapshot(&self, league: &str) -> Arc<EconomySnapshot> {
        self.ensure_economy_snapshot_with(
            league,
            |l| fetch_or_load_economy(l, false),
            Duration::from_millis(ECONOMY_INFLIGHT_WAIT_MS),
        )
    }

    fn ensure_economy_snapshot_with<F>(
        &self,
        league: &str,
        fetch_fn: F,
        inflight_wait: Duration,
    ) -> Arc<EconomySnapshot>
    where
        F: FnOnce(&str) -> Result<EconomySnapshot, EconomyError>,
    {
        let (fresh_mem, disk_missing_recent) = with_lowercase_key(league, |key| {
            let store = self.economy.lock().unwrap_or_else(|e| e.into_inner());
            (
                store
                    .snapshots
                    .get(key)
                    .filter(|s| s.is_fresh())
                    .map(Arc::clone),
                store.is_disk_missing_recent(key),
            )
        });
        if let Some(snap) = fresh_mem {
            return snap;
        }
        let key = league.to_lowercase();
        // Serve fresh on-disk cache immediately without acquiring network single-flight or cooldown.
        if !disk_missing_recent {
            if let Some((disk_snap, fresh)) = load_cached_economy(league) {
                if fresh && disk_snap.is_fresh() {
                    let arc = Arc::new(disk_snap);
                    let mut store = self.economy.lock().unwrap_or_else(|e| e.into_inner());
                    store.insert_snapshot(key, Arc::clone(&arc));
                    return arc;
                }
            } else {
                let mut store = self.economy.lock().unwrap_or_else(|e| e.into_inner());
                store.record_disk_missing(key.clone(), Instant::now());
            }
        }

        // Wait up to ~3.5s on `economy_cv` if a background refresh is already in flight so
        // cold-boot Ctrl+C gets real live exchange rates instead of falling back to 100 Ex/Div,
        // while honoring the 60s retry cooldown and single-flight guard during outages.
        let should_fetch = {
            let mut store = self.economy.lock().unwrap_or_else(|e| e.into_inner());
            if store.refreshing.contains(&key) {
                let deadline = Instant::now() + inflight_wait;
                while store.refreshing.contains(&key) {
                    let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                        break;
                    };
                    if rem.is_zero() {
                        break;
                    }
                    let (guard, timeout_res) = self
                        .economy_cv
                        .wait_timeout(store, rem)
                        .unwrap_or_else(|e| e.into_inner());
                    store = guard;
                    if timeout_res.timed_out() {
                        break;
                    }
                }
            }
            if let Some(snap) = store.snapshots.get(&key)
                && snap.is_fresh()
            {
                return Arc::clone(snap);
            }
            let cooled = store
                .last_refresh_attempt
                .get(&key)
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(ECONOMY_REFRESH_RETRY_SECS));
            if cooled && store.refreshing.insert(key.clone()) {
                store.record_refresh_attempt(key.clone(), Instant::now());
                true
            } else {
                false
            }
        };

        if should_fetch {
            let _guard = RefreshGuard {
                economy: Arc::clone(&self.economy),
                economy_cv: Arc::clone(&self.economy_cv),
                key: key.clone(),
            };
            match fetch_fn(league) {
                Ok(snap) => {
                    let is_fresh = snap.is_fresh();
                    let arc = Arc::new(snap);
                    let mut store = self.economy.lock().unwrap_or_else(|e| e.into_inner());
                    store.insert_snapshot(key.clone(), Arc::clone(&arc));
                    if !is_fresh {
                        store.record_refresh_attempt(key, Instant::now());
                    }
                    return arc;
                }
                Err(_) => {
                    let mut store = self.economy.lock().unwrap_or_else(|e| e.into_inner());
                    store.record_refresh_attempt(key.clone(), Instant::now());
                }
            }
        }

        // Cooldown active, another thread is already refreshing, or fetch failed:
        // return stale in-memory/disk snapshot or default without spawning a duplicate refresh.
        let disk_missing_now = {
            let store = self.economy.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(snap) = store.snapshots.get(&key) {
                return Arc::clone(snap);
            }
            store.is_disk_missing_recent(&key)
        };
        if !disk_missing_now && let Some((disk_snap, _)) = load_cached_economy(league) {
            let arc = Arc::new(disk_snap);
            let mut store = self.economy.lock().unwrap_or_else(|e| e.into_inner());
            store.insert_snapshot(key, Arc::clone(&arc));
            return arc;
        }
        Arc::new(EconomySnapshot {
            league: league.to_string(),
            ..Default::default()
        })
    }

    fn current_stats_index_nonblocking(&self) -> TradeStatsIndex {
        {
            let guard = self.trade_stats.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(ref cached) = *guard {
                return cached.index.clone();
            }
        }
        // Lazy disk load on first rare Ctrl+C (zero network I/O, avoids ~2.65 MB boot peak).
        let now = Instant::now();
        let ttl = Duration::from_secs(STATS_CACHE_TTL_SECS);
        let loaded = load_cached_trade_stats_with_age();
        let (index, next_refresh_after) = match loaded {
            Some((idx, age_opt)) => {
                poe2_core::platform::trim_process_heap();
                let remaining = age_opt
                    .and_then(|age| ttl.checked_sub(age))
                    .unwrap_or(Duration::ZERO);
                (idx, now.checked_add(remaining).unwrap_or(now))
            }
            None => {
                // Expired immediately so `ensure_trade_stats` still fetches live on first search.
                (TradeStatsIndex::builtin_fallback(), now)
            }
        };
        let mut guard = self.trade_stats.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref existing) = *guard {
            return existing.index.clone();
        }
        *guard = Some(CachedTradeStats {
            index: index.clone(),
            next_refresh_after,
        });
        index
    }

    fn ensure_trade_stats(&self) -> TradeStatsIndex {
        self.ensure_trade_stats_with(Instant::now(), || {
            fetch_or_load_trade_stats(&self.rate_limiter)
        })
    }

    fn ensure_trade_stats_with<F>(&self, now: Instant, fetch_fn: F) -> TradeStatsIndex
    where
        F: FnOnce() -> TradeStatsIndex,
    {
        {
            let guard = self.trade_stats.lock().unwrap_or_else(|e| e.into_inner());
            // Honor `next_refresh_after` even when `!cached.index.loaded_from_api` so a 5-minute
            // cold-start retry backoff prevents hammering a failing `/data/stats` endpoint.
            if let Some(ref cached) = *guard
                && now < cached.next_refresh_after
            {
                return cached.index.clone();
            }
        }
        // Single-flight guard for `/data/stats` fetches so concurrent Ctrl+C checks coalesce.
        let deadline = Instant::now() + Duration::from_millis(STATS_INFLIGHT_WAIT_MS);
        let acquired_flight = loop {
            let mut in_flight = self
                .refreshing_stats
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            while *in_flight {
                let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                    break;
                };
                if rem.is_zero() {
                    break;
                }
                let (guard, timeout_res) = self
                    .stats_cv
                    .wait_timeout(in_flight, rem)
                    .unwrap_or_else(|e| e.into_inner());
                in_flight = guard;
                if timeout_res.timed_out() {
                    break;
                }
            }
            if *in_flight {
                break false;
            }
            // Re-check cache after waiting on the leader before starting a new fetch.
            drop(in_flight);
            {
                let guard = self.trade_stats.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(ref cached) = *guard
                    && Instant::now().max(now) < cached.next_refresh_after
                {
                    return cached.index.clone();
                }
            }
            let mut in_flight2 = self
                .refreshing_stats
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if !*in_flight2 {
                *in_flight2 = true;
                break true;
            }
            if deadline
                .checked_duration_since(Instant::now())
                .is_none_or(|rem| rem.is_zero())
            {
                break false;
            }
        };
        if !acquired_flight {
            let guard = self.trade_stats.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(ref cached) = *guard {
                return cached.index.clone();
            }
            return TradeStatsIndex::builtin_fallback();
        }
        let _stats_guard = StatsRefreshGuard {
            refreshing: &self.refreshing_stats,
            cv: &self.stats_cv,
        };
        let fetched = fetch_fn();
        if fetched.loaded_from_api {
            poe2_core::platform::trim_process_heap();
        }
        let refreshed_now = Instant::now().max(now);
        let ttl = if fetched.loaded_from_api {
            // Check file mtime via `fs::metadata` alone (avoids re-parsing the 987 KB JSON!).
            trade_stats_cache_age()
                .and_then(|age| Duration::from_secs(STATS_CACHE_TTL_SECS).checked_sub(age))
                .filter(|rem| !rem.is_zero())
                .unwrap_or_else(|| Duration::from_secs(STATS_RETRY_BACKOFF_SECS))
        } else {
            Duration::from_secs(STATS_RETRY_BACKOFF_SECS)
        };
        let next_refresh_after = refreshed_now.checked_add(ttl).unwrap_or(refreshed_now);
        let mut guard = self.trade_stats.lock().unwrap_or_else(|e| e.into_inner());
        // Never overwrite an already-loaded full API TradeStatsIndex with builtin_fallback!
        if !fetched.loaded_from_api
            && let Some(ref mut existing) = *guard
            && existing.index.loaded_from_api
        {
            existing.next_refresh_after = next_refresh_after;
            return existing.index.clone();
        }
        *guard = Some(CachedTradeStats {
            index: fetched.clone(),
            next_refresh_after,
        });
        fetched
    }

    fn get_live_cache(&self, key: &str) -> Option<PriceEstimate> {
        let mut cache = self.live_cache.lock().unwrap_or_else(|e| e.into_inner());
        let ttl = Duration::from_secs(LIVE_CACHE_TTL_SECS);
        if let Some(entry) = cache.get_mut(key) {
            if entry.inserted_at.elapsed() < ttl {
                entry.last_accessed = Instant::now();
                return Some((*entry.estimate).clone());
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
            && !cache.contains_key(&key)
            && let Some(lru_key) = cache
                .iter()
                .min_by_key(|(_, v)| v.last_accessed)
                .map(|(k, _)| k.clone())
        {
            cache.remove(&lru_key);
        }
        let now = Instant::now();
        cache.insert(
            key,
            Box::new(LiveCacheEntry {
                inserted_at: now,
                last_accessed: now,
                estimate: Arc::new(estimate),
            }),
        );
    }
}

fn sanitize_roll_ratio(ratio: f64) -> f64 {
    if ratio.is_finite() {
        ratio.clamp(0.30, 1.0)
    } else {
        0.85
    }
}

fn build_live_cache_key_parts(
    league: &str,
    raw_text: &str,
    same_base: bool,
    instant_only: bool,
    match_corrupted: bool,
    min_roll_ratio: f64,
    custom_filters: Option<&[PriceFilterSpec]>,
) -> String {
    let ratio_bits = min_roll_ratio.to_bits();
    with_lowercase_key(league.trim(), |league_lc| {
        // Fast zero-intermediate-alloc stack buffer path for standard queries (no custom filters).
        if custom_filters.is_none() && league_lc.len() + raw_text.len() + 48 <= 2048 {
            let mut stack = [0u8; 2048];
            let mut cur = Cursor::new(&mut stack[..]);
            if write!(
                cur,
                "{league_lc}\n{}:{}:{}:{ratio_bits:016x}\n{raw_text}",
                u8::from(same_base),
                u8::from(instant_only),
                u8::from(match_corrupted),
            )
            .is_ok()
            {
                let written = cur.position() as usize;
                return sha256_hex(&stack[..written]);
            }
        }

        let est_cap =
            league_lc.len() + raw_text.len() + 64 + custom_filters.map_or(0, |f| f.len() * 64);
        let mut buf = Vec::with_capacity(est_cap);
        let _ = write!(
            buf,
            "{league_lc}\n{}:{}:{}:{ratio_bits:016x}",
            u8::from(same_base),
            u8::from(instant_only),
            u8::from(match_corrupted),
        );
        if let Some(filters) = custom_filters {
            buf.push(b':');
            let _ = serde_json::to_writer(&mut buf, filters);
        }
        buf.push(b'\n');
        buf.extend_from_slice(raw_text.as_bytes());
        sha256_hex(&buf)
    })
}

fn build_live_cache_key(league: &str, raw_text: &str, opts: &PriceQueryOptions) -> String {
    build_live_cache_key_parts(
        league,
        raw_text,
        opts.same_base,
        opts.instant_only,
        opts.match_corrupted,
        sanitize_roll_ratio(opts.min_roll_ratio),
        opts.custom_filters.as_deref(),
    )
}

// =============================================================================
// Anti-Snipe Safe Ange Floor & Cross-Build Meta Sleeper Scanner
// =============================================================================

fn strip_mod_suffix_tags(mut s: &str) -> &str {
    loop {
        let trimmed = s.trim();
        let next = strip_ascii_suffix_ci(trimmed, "(implicit)")
            .or_else(|| strip_ascii_suffix_ci(trimmed, "(fractured)"))
            .or_else(|| strip_ascii_suffix_ci(trimmed, "(forgemarked)"))
            .or_else(|| strip_ascii_suffix_ci(trimmed, "(desecrated)"))
            .or_else(|| strip_ascii_suffix_ci(trimmed, "(crafted)"))
            .or_else(|| strip_ascii_suffix_ci(trimmed, "(rune)"))
            .or_else(|| strip_ascii_suffix_ci(trimmed, "(enchant)"))
            .or_else(|| strip_ascii_suffix_ci(trimmed, "(augmented)"))
            .or_else(|| strip_ascii_suffix_ci(trimmed, "(unscalable)"));
        match next {
            Some(rest) => s = rest,
            None => return trimmed,
        }
    }
}

fn parse_first_number_in_str(s: &str) -> Option<f64> {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        let is_sign_before_digit =
            (b == b'+' || b == b'-') && i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit();
        if b.is_ascii_digit() || is_sign_before_digit {
            let start = i;
            if b == b'+' || b == b'-' {
                i += 1;
            }
            let mut seen_dot = false;
            while i < bytes.len() {
                let c = bytes[i];
                if c.is_ascii_digit() {
                    i += 1;
                } else if c == b'.' && !seen_dot {
                    seen_dot = true;
                    i += 1;
                } else {
                    break;
                }
            }
            if let Ok(v) = s[start..i].parse::<f64>()
                && v.is_finite()
            {
                return Some(v);
            }
            return None;
        }
        i += 1;
    }
    None
}

fn is_locked_from_reforge(raw_text: &str) -> bool {
    for raw_line in raw_text.lines() {
        let l = raw_line.trim();
        if l.len() >= 5 && l.as_bytes()[..5].eq_ignore_ascii_case(b"note:") {
            break;
        }
        if l.eq_ignore_ascii_case("corrupted")
            || l.eq_ignore_ascii_case("twice corrupted")
            || l.eq_ignore_ascii_case("mirrored")
            || l.eq_ignore_ascii_case("sanctified")
        {
            return true;
        }
    }
    false
}

fn is_two_hand_weapon_category(cat: &str) -> bool {
    matches!(
        cat,
        "weapon.twomace"
            | "weapon.twoaxe"
            | "weapon.twosword"
            | "weapon.bow"
            | "weapon.crossbow"
            | "weapon.staff"
            | "weapon.warstaff"
            | "weapon.talisman"
    )
}

fn is_sleeper_downside(low: &str) -> bool {
    low.contains("reduced ")
        || low.starts_with('-')
        || low.contains("less ")
        || low.contains("minus ")
}

fn is_non_player_mod(low: &str) -> bool {
    low.contains("minions ")
        || low.contains("totems ")
        || low.contains("allies in your presence")
        || low.contains("enemies ")
        || low.contains("against you")
        || low.contains("taken ")
}

#[inline]
fn ascii_lowercase_into_stack<'a>(
    s: &str,
    stack: &'a mut [u8; 256],
    heap: &'a mut String,
) -> &'a str {
    let bytes = s.as_bytes();
    if bytes.len() <= stack.len() {
        for (dst, &src) in stack[..bytes.len()].iter_mut().zip(bytes) {
            *dst = src.to_ascii_lowercase();
        }
        std::str::from_utf8(&stack[..bytes.len()]).unwrap_or("")
    } else {
        heap.clear();
        heap.reserve(s.len());
        for ch in s.chars() {
            heap.push(ch.to_ascii_lowercase());
        }
        heap.as_str()
    }
}

fn scan_meta_sleepers_with_features(raw_text: &str, feat: &ItemFeatures) -> Vec<String> {
    let mut reasons: Vec<String> = Vec::new();
    let mut push_unique = |msg: String| {
        if !reasons.iter().any(|r| r == &msg) {
            reasons.push(msg);
        }
    };

    let mut prop_spirit = 0.0f64;
    let mut mod_spirit = 0.0f64;
    let mut mod_int = 0.0f64;
    let mut crit_dmg_bonus = 0.0f64;
    let mut inc_crit_chance = 0.0f64;
    // Never run rare-gear stat sleeper rules on Uniques (otherwise 1-Ex Uniques like
    // Enfolding Dawn +100 Spirit or Wanderlust 30% MS fire false "★ SLEEPER: Never vendor!").
    if feat.is_unique {
        return Vec::new();
    }

    let mut base_crit_chance = 0.0f64;
    let mut in_note = false;
    let mut low_stack = [0u8; 256];
    let mut low_heap = String::new();

    let has_dividers = raw_text.contains("--------");
    let mut sec_idx = 0usize;
    for raw_sec in raw_text.split("--------") {
        let mut has_any = false;
        for line in raw_sec.lines().map(str::trim) {
            if !line.is_empty() {
                has_any = true;
                break;
            }
        }
        if !has_any {
            continue;
        }
        let current_sec = sec_idx;
        sec_idx += 1;
        if has_dividers && current_sec == 0 {
            continue;
        }
        // Skip pure unique flavor-text prose blocks (no digits, no sockets/flags).
        if feat.is_unique
            && raw_sec
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .all(|l| !l.as_bytes().iter().any(u8::is_ascii_digit))
        {
            continue;
        }

        for raw_line in raw_sec.lines().map(str::trim).filter(|l| !l.is_empty()) {
            if in_note {
                continue;
            }
            if (raw_line.starts_with('{') && raw_line.ends_with('}'))
                || (raw_line.starts_with('(') && raw_line.ends_with(')'))
                || raw_line.starts_with("Item Class:")
                || raw_line.starts_with("Rarity:")
            {
                continue;
            }
            if let Some((prop_key, rest)) = raw_line.split_once(':') {
                let key = prop_key.trim();
                if key.eq_ignore_ascii_case("note") {
                    in_note = true;
                } else if key.eq_ignore_ascii_case("spirit")
                    && let Some(v) = parse_first_number_in_str(rest)
                {
                    prop_spirit = prop_spirit.max(v);
                }
                continue;
            }

            // Never let cheap socketed `(rune)` / `Bonded:` lines trigger Meta Sleeper alerts.
            if strip_ascii_suffix_ci(raw_line, "(rune)").is_some()
                || raw_line
                    .get(..7)
                    .is_some_and(|h| h.eq_ignore_ascii_case("bonded:"))
            {
                continue;
            }
            let no_tags = strip_mod_suffix_tags(raw_line);
            let clean = strip_bracket_markup_cow(no_tags);
            let clean_trim = clean.trim();
            if clean_trim.is_empty() {
                continue;
            }
            let low = ascii_lowercase_into_stack(clean_trim, &mut low_stack, &mut low_heap);
            if is_sleeper_downside(low) {
                continue;
            }

            // 1. Slot-aware +Skills thresholds:
            //    >= 2 on Gloves/Helmet, >= 3 on Amulet & all-Spell Wand,
            //    >= 4 on Ele-Spell Wand/Sceptre/Bow/Quiver/Focus, >= 5 on 2H Staff/Melee.
            if let Some(pos) = low.find("to level of ")
                && (low.contains("skill") || low.contains("gem"))
                && let Some(val) = parse_first_number_in_str(clean_trim)
            {
                let tail_start = pos + "to level of ".len();
                let raw_tail = clean_trim[tail_start..].trim();
                let tail_low = low[tail_start..].trim();
                let min_plus_skills = match feat.category.as_str() {
                    "armour.gloves" | "armour.helmet" => 2.0,
                    "accessory.amulet" => 3.0,
                    "weapon.wand" => {
                        let tail_norm = tail_low.strip_prefix("all ").unwrap_or(tail_low).trim();
                        if matches!(
                            tail_norm,
                            "spell skills" | "spell skill gems" | "skills" | "skill gems"
                        ) {
                            3.0
                        } else {
                            4.0
                        }
                    }
                    "weapon.sceptre" | "weapon.bow" | "armour.quiver" | "armour.focus" => 4.0,
                    "weapon.staff" | "weapon.warstaff" | "weapon.twomace" | "weapon.twoaxe"
                    | "weapon.twosword" | "weapon.crossbow" | "weapon.talisman" => 5.0,
                    _ => 4.0,
                };
                if val >= min_plus_skills {
                    let desc = if let Some(after_all) = raw_tail.get(4..)
                        && tail_low.starts_with("all ")
                        && !after_all.trim().eq_ignore_ascii_case("skill gems")
                        && !after_all.trim().eq_ignore_ascii_case("skills")
                    {
                        after_all.trim()
                    } else {
                        raw_tail
                    };
                    if !desc.is_empty() {
                        push_unique(format!("+{} {desc}", val.round() as i64));
                    }
                }
                continue;
            }

            // Track explicit +Spirit separately for Sceptre / Chest / Amulet check
            if low.contains("to spirit")
                && !low.contains("reservation")
                && !low.contains("efficiency")
                && !is_non_player_mod(low)
                && let Some(val) = parse_first_number_in_str(clean_trim)
                && val > 0.0
            {
                mod_spirit += val;
            }

            // Track flat +Intelligence (for ES + Int meta sleeper check)
            if !is_non_player_mod(low)
                && !low.contains("requirement")
                && !low.contains("per ")
                && (low.contains("to intelligence")
                    || low.contains("and intelligence")
                    || low.contains("to all attributes"))
                && let Some(val) = parse_first_number_in_str(clean_trim)
                && val > 0.0
            {
                mod_int += val;
            }

            // Track Crit Damage Bonus + meaningful Crit Chance combo
            if low.contains("critical ") && !is_non_player_mod(low) {
                if (low.contains("critical damage bonus")
                    || low.contains("critical spell damage bonus")
                    || low.contains("critical strike multiplier"))
                    && let Some(val) = parse_first_number_in_str(clean_trim)
                    && val > 0.0
                {
                    crit_dmg_bonus += val;
                } else if (low.contains("critical hit chance")
                    || low.contains("critical strike chance")
                    || low.contains("critical spell chance"))
                    && let Some(val) = parse_first_number_in_str(clean_trim)
                    && val > 0.0
                {
                    if low.contains("increased") {
                        inc_crit_chance += val;
                    } else if low.starts_with('+') && low.contains("to critical") {
                        base_crit_chance += val;
                    }
                }
            }
        }
    }

    // 2. Boots Movement Speed: 35% MS solo OR (30% MS + Life/ES/Res/Rarity support)
    if feat.category == "armour.boots" {
        let has_ms_support = feat.life >= 60.0
            || feat.es >= 120.0
            || feat.total_ele_res >= 40.0
            || feat.chaos_res >= 18.0
            || feat.rarity_pct >= 18.0;
        if feat.move_speed >= 35.0 || (feat.move_speed >= 30.0 && has_ms_support) {
            push_unique(format!("{:.0}% Movement Speed Boots", feat.move_speed));
        }
    }

    // 3. Spirit sleepers: >= 50 Chest, >= 47 Amulet, >= 50 explicit (or >= 150 total) Sceptre
    match feat.category.as_str() {
        "armour.chest" if feat.spirit >= 50.0 => {
            push_unique(format!("+{:.0} Spirit on Body Armour", feat.spirit));
        }
        "accessory.amulet" if feat.spirit >= 47.0 => {
            push_unique(format!("+{:.0} Spirit on Amulet", feat.spirit));
        }
        "weapon.sceptre" => {
            if mod_spirit >= 50.0 {
                push_unique(format!("+{:.0} Spirit on Sceptre", mod_spirit));
            } else if prop_spirit >= 150.0 {
                push_unique(format!("{:.0} Total Spirit on Sceptre", prop_spirit));
            }
        }
        _ => {}
    }

    // 4. High local defenses (ES >= 450 Chest / >= 250 Helm or Focus / >= 200 Shield,
    //    Armour >= 1000 Chest / >= 750 Shield, Evasion >= 1200 Chest) + ES + Int combo
    match feat.category.as_str() {
        "armour.chest" => {
            if feat.es >= 450.0 {
                push_unique(format!("{:.0} Energy Shield Body Armour", feat.es));
            }
            if feat.armour >= 1000.0 {
                push_unique(format!("{:.0} Armour Body Armour", feat.armour));
            }
            if feat.evasion >= 1200.0 {
                push_unique(format!("{:.0} Evasion Body Armour", feat.evasion));
            }
        }
        "armour.helmet" if feat.es >= 250.0 => {
            push_unique(format!("{:.0} Energy Shield Helmet", feat.es));
        }
        "armour.focus" if feat.es >= 250.0 => {
            push_unique(format!("{:.0} Energy Shield Focus", feat.es));
        }
        "armour.shield" | "armour.buckler" => {
            if feat.armour >= 750.0 {
                push_unique(format!("{:.0} Armour Shield", feat.armour));
            }
            if feat.es >= 200.0 {
                push_unique(format!("{:.0} ES Shield", feat.es));
            }
        }
        _ => {}
    }
    if feat.es >= 200.0 && mod_int >= 30.0 {
        push_unique(format!("{:.0} ES + {:.0} Int", feat.es, mod_int));
    }

    // 5. Split 1H (>= 400) vs 2H (>= 650) weapon DPS + slot-scaled Crit Damage Bonus + meaningful Crit Chance
    if feat.category.starts_with("weapon.") {
        let dps_min = if is_two_hand_weapon_category(&feat.category) {
            650.0
        } else {
            400.0
        };
        if feat.pdps >= dps_min {
            push_unique(format!("{:.0} pDPS Weapon", feat.pdps));
        }
        if feat.edps >= dps_min {
            push_unique(format!("{:.0} eDPS Weapon", feat.edps));
        }
    }
    let has_meaningful_crit_chance = inc_crit_chance >= 25.0 || base_crit_chance >= 2.5;
    let crit_dmg_min = match feat.category.as_str() {
        "accessory.amulet" | "armour.quiver" | "armour.focus" => 25.0,
        cat if is_two_hand_weapon_category(cat) => 40.0,
        _ => 30.0,
    };
    if crit_dmg_bonus >= crit_dmg_min && has_meaningful_crit_chance {
        push_unique(format!(
            "+{:.0}% Crit Damage Bonus + Crit Chance",
            crit_dmg_bonus
        ));
    }

    // 6. Strong Triple Resistance (>= 95% combined Ele Res) + >= 90 maximum Life
    //    (or genuine chase Chaos + Ele Res rolls — Rings also require Life/ES or >= 65% Ele Res
    //    so bare Amethyst Rings never false-positive).
    let chaos_res_sleeper = (feat.chaos_res >= 25.0 && feat.total_ele_res >= 55.0)
        || (feat.chaos_res >= 35.0 && feat.total_ele_res >= 35.0)
        || feat.chaos_res >= 50.0;
    let ring_chaos_supported = feat.category != "accessory.ring"
        || feat.life >= 60.0
        || feat.es >= 30.0
        || feat.total_ele_res >= 65.0;
    if feat.total_ele_res >= 95.0 && feat.life >= 90.0 {
        push_unique(format!(
            "{:.0}% Ele Res + {:.0} Life",
            feat.total_ele_res, feat.life
        ));
    } else if chaos_res_sleeper && ring_chaos_supported {
        if feat.total_ele_res > 0.0 {
            push_unique(format!(
                "{:.0}% Chaos + {:.0}% Ele Res",
                feat.chaos_res, feat.total_ele_res
            ));
        } else {
            push_unique(format!("{:.0}% Chaos Resistance", feat.chaos_res));
        }
    }

    reasons
}

fn ange_safety_precheck(raw_text: &str, est: &PriceEstimate) -> bool {
    if !est.ok || !est.fair_ex.is_finite() || est.fair_ex <= 0.0 || est.stack_size.is_some() {
        return false;
    }

    let (item_class, rarity, _name, _base) = parse_item_header_slices(raw_text);
    if rarity.eq_ignore_ascii_case("currency")
        || rarity.eq_ignore_ascii_case("gem")
        || matches!(est.rarity, ItemRarity::Currency | ItemRarity::Gem)
    {
        return false;
    }
    let is_unique = rarity.eq_ignore_ascii_case("unique")
        || rarity.eq_ignore_ascii_case("relic")
        || est.rarity.is_unique_like();
    let cat = estimator::map_item_class_to_category(item_class);
    is_unique || estimator::is_offline_model_category(cat)
}

/// Computes Anti-Snipe Safe Ange / Merchant Tab listing floors, cross-build Meta Sleeper alerts,
/// and explicit price-fixer callouts for priced gear & Unique estimates (`est.ok && est.fair_ex > 0.0`),
/// including immediate offline-model loading estimates so rapid Dump Queue triage (`PriceCancelled`)
/// never loses safety alerts.
///
/// Returns `None` immediately for unpriced placeholders, invalid/zero estimates, currencies,
/// stackables, empty/non-equipment categories (unless Unique), waystones, tablets, flasks, and gems.
pub fn compute_ange_safety(raw_text: &str, est: &PriceEstimate) -> Option<AngeSafetyInfo> {
    if !ange_safety_precheck(raw_text, est) {
        return None;
    }
    let features = ItemFeatures::from_clipboard_light(raw_text);
    compute_ange_safety_with_features(raw_text, &features, est)
}

/// Same as [`compute_ange_safety`], reusing already-extracted [`ItemFeatures`] to avoid
/// re-parsing clipboard text on the hot `Ctrl+C` path.
pub fn compute_ange_safety_with_features(
    raw_text: &str,
    features: &ItemFeatures,
    est: &PriceEstimate,
) -> Option<AngeSafetyInfo> {
    if !ange_safety_precheck(raw_text, est) {
        return None;
    }

    let sleeper_reasons = scan_meta_sleepers_with_features(raw_text, features);
    let is_meta_sleeper = !sleeper_reasons.is_empty();

    let quick = if est.quick_sell_ex.is_finite() && est.quick_sell_ex > 0.0 {
        est.quick_sell_ex
    } else {
        est.fair_ex * 0.85
    };
    let is_low_conf = est.confidence == PriceConfidence::Low;
    let safe_floor_ex = if is_low_conf || is_meta_sleeper {
        est.fair_ex.max(quick)
    } else {
        quick.max(est.fair_ex * 0.85)
    };
    let patient_raw = if est.patient_ex.is_finite() && est.patient_ex > 0.0 {
        est.patient_ex
    } else {
        0.0
    };
    let patient_list_ex = patient_raw.max(safe_floor_ex * 1.15);

    // Derive stripped lowball/price-fixer count strictly from comps rejected as price-fixer or
    // lowball (explicitly excluding `"extreme high listing"` upper-tail trolls).
    let lowball_stripped = est
        .comps
        .iter()
        .filter(|c| {
            c.rejected_reason.as_deref().is_some_and(|r| {
                let rl = r.to_ascii_lowercase();
                !rl.contains("extreme high")
                    && (rl.contains("price-fixer") || rl.contains("lowball"))
            })
        })
        .count();

    // Only treat `fixer_warning` as below-market fixer bait when it actually describes price-fixer
    // or lowball filtering — NOT neutral multi-listing account deduplication.
    let has_below_market_fixer_warning = est.fixer_warning.as_deref().is_some_and(|w| {
        let wl = w.to_ascii_lowercase();
        !wl.contains("multi-listing duplicate")
            && (wl.contains("price-fixer")
                || wl.contains("lowball")
                || wl.contains("suspiciously low"))
    });

    let fixer_callout = if lowball_stripped > 0 || has_below_market_fixer_warning {
        let div_rate = if est.divine_ex_rate.is_finite() && est.divine_ex_rate > 1.0 {
            est.divine_ex_rate
        } else {
            100.0
        };
        let qualified_instant_floor = if est.instant_count > 0 {
            est.comps
                .iter()
                .filter(|c| {
                    c.rejected_reason.is_none()
                        && c.is_instant
                        && c.price_ex.is_finite()
                        && c.price_ex >= safe_floor_ex * 0.75
                })
                .map(|c| c.price_ex)
                .reduce(f64::min)
        } else {
            None
        };
        let (floor_ex, floor_kind) = match qualified_instant_floor {
            Some(inst_ex) => (inst_ex, "real Instant floor"),
            None => (safe_floor_ex, "est. safe floor"),
        };
        let floor_lbl = estimator::format_price_ex(floor_ex, div_rate);
        if lowball_stripped == 1 {
            Some(format!(
                "1 fake/lowball listing stripped · {floor_kind}: {floor_lbl}"
            ))
        } else if lowball_stripped > 1 {
            Some(format!(
                "{lowball_stripped} fake/lowball listings stripped · {floor_kind}: {floor_lbl}"
            ))
        } else {
            Some(format!(
                "Price-fixer bait detected below market · {floor_kind}: {floor_lbl}"
            ))
        }
    } else {
        None
    };

    Some(AngeSafetyInfo {
        safe_floor_ex,
        patient_list_ex,
        is_meta_sleeper,
        sleeper_reasons,
        fixer_callout,
    })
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
    confidence: PriceConfidence,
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
pub fn estimate_from_json_snapshot(input_json: &str) -> Result<String, EconomyError> {
    let parsed: SnapshotBenchmarkInput = serde_json::from_str(input_json)?;

    let mut outputs = Vec::with_capacity(parsed.cases.len());
    let mut scratch = estimator::EstScratch::new();
    for case in parsed.cases {
        let rates = CurrencyRates {
            divine_ex: case.divine_ex,
            chaos_ex: case.chaos_ex,
        };
        let out = estimator::estimate_market_price_owned_with_scratch(
            &case.target,
            case.listings,
            &rates,
            &parsed.params,
            &mut scratch,
        );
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

    Ok(serde_json::to_string(&outputs)?)
}

/// Applies the craft-probe empirical ceiling to prevent circular `POE2M4` ML self-confirmation
/// whenever `estimator.rs` blends an inflated offline prior into 2+ verified non-fixer listings.
fn resolve_craft_probe_live_estimate(
    est: &EstimatorOutput,
    total_matches: u64,
) -> Option<(f64, f64, f64, f64, usize)> {
    // Break circular OOD self-confirmation: whenever `estimator.rs` retains significant
    // offline ML prior (`live_weight < 0.65`) because ML was far higher than the real
    // surviving Trade2 inliers, cap `eff_fair` by the pure empirical inlier ceiling!
    let mut inlier_prices: Vec<f64> = est
        .comps
        .iter()
        .filter(|c| c.rejected_reason.is_none() && c.price_ex.is_finite() && c.price_ex > 0.0)
        .map(|c| c.price_ex)
        .collect();
    inlier_prices.sort_by(|a, b| a.total_cmp(b));
    let emp_q = |p: f64| -> f64 {
        if inlier_prices.is_empty() {
            return 0.0;
        }
        let idx = ((inlier_prices.len() - 1) as f64 * p).round() as usize;
        inlier_prices[idx.min(inlier_prices.len() - 1)]
    };
    let emp_med = emp_q(0.50);
    // Layer-3 Ground-Truth Invariant: NEVER allow `estimator.rs`'s `POE2M4` hedonic
    // adjustment (`x.ln_price + beta * (h_target - x.h_score)`) to inflate a Craft
    // Profit verification probe above the raw anti-fixer Trade2 listing median!
    // When 2+ verified non-fixer listings match the forced crafted mod(s), their raw
    // listing median IS the true competitive substitution ceiling (zero ML circularity).
    let use_empirical_ceiling = est.ok
        && inlier_prices.len() >= 2
        && emp_med > 0.0
        && ((est.live_weight < 0.15 && total_matches >= 10) || est.fair_ex > emp_med * 1.15);

    if est.ok && ((est.live_weight >= 0.15 && est.comp_count >= 2) || use_empirical_ceiling) {
        if use_empirical_ceiling {
            Some((
                est.fair_ex.min(emp_med),
                est.quick_sell_ex.min(emp_q(0.25).max(0.05)),
                est.patient_ex.min(emp_q(0.75).max(emp_med)),
                est.live_weight.max(0.75),
                inlier_prices.len().max(est.comp_count),
            ))
        } else {
            Some((
                est.fair_ex,
                est.quick_sell_ex,
                est.patient_ex,
                est.live_weight,
                est.comp_count,
            ))
        }
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::estimator::format_price_ex;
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
        let unid_est =
            svc.build_loading_placeholder(unid, "Standard", &PriceQueryOptions::default());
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
        let uniq_est =
            svc.build_loading_placeholder(uniq, "Standard", &PriceQueryOptions::default());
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
        assert!(svc.spawn_background_league_detect_with(
            || Ok("Recovered Live League".to_string()),
            false
        ));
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
            forced_mod_lines: vec![
                "+1234 to Completely Nonexistent Crafted Mythic Stat".to_string(),
            ],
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
}
