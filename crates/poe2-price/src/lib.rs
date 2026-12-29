pub mod economy;
pub mod estimator;
pub mod model_v3;
pub mod trade_api;
pub mod wealth;

mod ange_safety;
mod cache;
mod craft_probe;
mod live;
#[cfg(test)]
mod tests;

pub use ange_safety::{compute_ange_safety, compute_ange_safety_with_features};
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

use cache::{
    CachedTradeStats, EconomyStore, LastClipboardParse, LiveCacheEntry, PARSE_CACHE_CAP,
    WEALTH_CACHE_CAP, WealthCacheEntry,
};
use economy::EconomySnapshot;
use poe2_core::config::PriceConfig;
use poe2_core::types::{
    ComparableListing, PriceConfidence, PriceEstimate, PriceQueryOptions, SlotDecision,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::thread;
use trade_api::TradeRateLimiter;

/// Thread-safe PoE 2 Market Pricing Engine combining `<1 ms` local economy lookups
/// (`poe.ninja` + `poe2scout`) with rate-limit-safe GGG Trade2 live comp estimation.
///
/// Internally split across fine-grained mutexes so `<1 ms` economy lookups never block
/// while a background thread runs a live Trade2 search or economy refresh.
pub struct PriceService {
    pub(crate) cfg: RwLock<PriceConfig>,
    pub(crate) economy: Arc<Mutex<EconomyStore>>,
    pub(crate) economy_cv: Arc<Condvar>,
    pub(crate) trade_stats: Mutex<Option<CachedTradeStats>>,
    pub(crate) refreshing_stats: Mutex<bool>,
    pub(crate) stats_cv: Condvar,
    pub(crate) last_parse: Mutex<VecDeque<LastClipboardParse>>,
    pub(crate) rate_limiter: Mutex<TradeRateLimiter>,
    pub(crate) live_cache: Mutex<HashMap<String, Box<LiveCacheEntry>>>,
    pub(crate) wealth_cache: Mutex<HashMap<PathBuf, WealthCacheEntry>>,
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
    pub(crate) fn offline_model_ref_divine_ex() -> f64 {
        crate::model_v3::model_ref_divine_ex()
            .map(f64::from)
            .filter(|&d| d.is_finite() && d > 1.0)
            .unwrap_or(100.0)
    }

    pub(crate) fn live_rates_resolved(&self, effective_league: &str) -> (f64, f64) {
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

    pub fn default_query_options_for(cfg: &PriceConfig) -> PriceQueryOptions {
        PriceQueryOptions {
            same_base: cfg.same_base_default,
            instant_only: cfg.instant_only_default,
            match_corrupted: cfg.match_corrupted_default,
            min_roll_ratio: PriceConfig::clamp_min_roll_ratio(cfg.default_min_roll_ratio),
            custom_filters: None,
        }
    }

    pub(crate) fn default_query_options(&self) -> PriceQueryOptions {
        let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
        Self::default_query_options_for(&cfg)
    }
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
