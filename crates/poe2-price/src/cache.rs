use crate::PriceService;
use crate::economy::{
    EconomyError, EconomySnapshot, detect_current_league, fetch_or_load_economy,
    load_cached_detected_league, load_cached_economy,
};
use crate::estimator::ItemFeatures;
use crate::trade_api::{
    STATS_CACHE_TTL_SECS, TradeStatsIndex, fetch_or_load_trade_stats,
    load_cached_trade_stats_with_age, sha256_hex, trade_stats_cache_age,
};
use crate::wealth::CharacterWealth;
use poe2_core::types::{PriceEstimate, PriceFilterSpec, PriceQueryOptions};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Write as _};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

const LIVE_CACHE_TTL_SECS: u64 = 10 * 60;
const LIVE_CACHE_CAP: usize = 128;
const LEAGUE_DETECT_TTL_SECS: u64 = 15 * 60;
pub(crate) const LEAGUE_DETECT_RETRY_SECS: u64 = 60;
pub(crate) const WEALTH_CACHE_CAP: usize = 32;
pub(crate) const PARSE_CACHE_CAP: usize = 8;
const ECONOMY_SNAPSHOT_CAP: usize = 4;
pub(crate) const ECONOMY_REFRESH_RETRY_SECS: u64 = 60;
pub(crate) const ECONOMY_INFLIGHT_WAIT_MS: u64 = 3500;
pub(crate) const LEAGUE_DETECT_INFLIGHT_WAIT_MS: u64 = 2500;
pub(crate) const STATS_RETRY_BACKOFF_SECS: u64 = 5 * 60;
const STATS_INFLIGHT_WAIT_MS: u64 = 5000;

pub(crate) struct EconomyStore {
    pub(crate) snapshots: HashMap<String, Arc<EconomySnapshot>>,
    pub(crate) refreshing: HashSet<String>,
    pub(crate) last_refresh_attempt: HashMap<String, Instant>,
    /// Negative cache for missing on-disk economy files (60s TTL) to skip redundant `open()` syscalls.
    pub(crate) missing_disk_cache: HashMap<String, Instant>,
    /// `(league_name, cached_at, verified_live)` — unverified disk fallbacks (`verified_live == false`)
    /// never suppress live `detect_current_league()` when network detection is allowed.
    pub(crate) detected_league: Option<(String, Instant, bool)>,
    pub(crate) detecting_league: bool,
    pub(crate) last_league_detect_attempt: Option<Instant>,
}

impl EconomyStore {
    /// Inserts or replaces a league snapshot while enforcing monotonic `fetched_epoch`
    /// (so a stale background fallback can never regress a fresher in-memory snapshot)
    /// and bounding retained RAM across league switches.
    pub(crate) fn insert_snapshot(&mut self, key: String, snap: Arc<EconomySnapshot>) {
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

pub(crate) struct CachedTradeStats {
    pub(crate) index: TradeStatsIndex,
    pub(crate) next_refresh_after: Instant,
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

pub(crate) struct LastClipboardParse {
    pub(crate) sha256: [u32; 8],
    pub(crate) features: Arc<ItemFeatures>,
    /// Optional cached default filters keyed by `(min_roll_ratio_bits, stats_loaded_from_api)`.
    pub(crate) default_filters: Option<(u64, bool, Vec<PriceFilterSpec>)>,
}

pub(crate) struct LiveCacheEntry {
    inserted_at: Instant,
    last_accessed: Instant,
    estimate: Arc<PriceEstimate>,
}

pub(crate) struct WealthCacheEntry {
    pub(crate) mtime: Option<SystemTime>,
    pub(crate) file_len: u64,
    pub(crate) league: String,
    pub(crate) economy_epoch: u64,
    pub(crate) wealth: CharacterWealth,
}

impl PriceService {
    pub(crate) fn warm_trade_stats_from_disk(&self) {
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

    pub(crate) fn resolve_league_cow<'a>(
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

    pub(crate) fn resolve_league(&self, requested: &str, allow_network_detect: bool) -> String {
        self.resolve_league_inner(
            requested,
            allow_network_detect,
            detect_current_league,
            true,
            Duration::from_millis(LEAGUE_DETECT_INFLIGHT_WAIT_MS),
        )
    }

    pub(crate) fn resolve_league_inner<F>(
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

    pub(crate) fn spawn_background_league_detect_with<F>(
        &self,
        detect_fn: F,
        warm_economy: bool,
    ) -> bool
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

    pub(crate) fn get_cached_snapshot(&self, league: &str) -> Option<Arc<EconomySnapshot>> {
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

    pub(crate) fn ensure_economy_snapshot(&self, league: &str) -> Arc<EconomySnapshot> {
        self.ensure_economy_snapshot_with(
            league,
            |l| fetch_or_load_economy(l, false),
            Duration::from_millis(ECONOMY_INFLIGHT_WAIT_MS),
        )
    }

    pub(crate) fn ensure_economy_snapshot_with<F>(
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

    pub(crate) fn current_stats_index_nonblocking(&self) -> TradeStatsIndex {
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

    pub(crate) fn ensure_trade_stats(&self) -> TradeStatsIndex {
        self.ensure_trade_stats_with(Instant::now(), || {
            fetch_or_load_trade_stats(&self.rate_limiter)
        })
    }

    pub(crate) fn ensure_trade_stats_with<F>(&self, now: Instant, fetch_fn: F) -> TradeStatsIndex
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

    pub(crate) fn get_live_cache(&self, key: &str) -> Option<PriceEstimate> {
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

    pub(crate) fn put_live_cache(&self, key: String, estimate: PriceEstimate) {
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

pub(crate) fn sanitize_roll_ratio(ratio: f64) -> f64 {
    if ratio.is_finite() {
        ratio.clamp(0.30, 1.0)
    } else {
        0.85
    }
}

pub(crate) fn build_live_cache_key_parts(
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

pub(crate) fn build_live_cache_key(
    league: &str,
    raw_text: &str,
    opts: &PriceQueryOptions,
) -> String {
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
