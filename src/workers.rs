use crate::cli::{
    handle_ui_set_guide_source, is_safe_open_url, is_valid_anchor, open_safe_url_detached,
    read_clipboard_guide_source, run_sync_unlocked,
};
use crate::clipboard::copy_text_to_wayland_clipboard;
use crate::config::{AppConfig, PriceConfig};
use crate::daemon::{
    attach_sell_policy, reload_config_and_notify_ui, resolve_active_league,
    resolve_active_league_cached, resolve_active_league_no_reload, resolve_league_with_hint,
    spawn_background_guide_fetch, spawn_background_guide_fetch_with_item,
    sync_engine_after_ui_self_persist,
};
use crate::platform::time::now_epoch_secs;
use crate::platform::trim_process_heap;
use crate::pob::{PobEngine, is_poe_item};
use crate::price::{PriceService, SellStrictness};
use crate::runtime::{
    BenchPobTag, CraftPlanTag, CraftTag, DaemonRuntime, DoctorTag, Generation, GenerationCounter,
    PriceTag, ProfitVerifyTag, SummaryProfitTag, UiDispatcher,
};
use crate::types::{ComparisonResult, PriceEstimate, PriceQueryOptions};
use crate::ui::UiAction;
use crate::{UiEvent, lock_engine, worker_stack_medium, worker_stack_small};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Daemon-owned wrapper around the crafting pool, weight table, and rules config that allows
/// expensive `CraftPool::from_export` and `WeightTable::load_default` construction strictly
/// OUTSIDE the mutex lock so Ctrl+C (`try_lock()`) and concurrent craft queries never stall.
#[derive(Debug, Default)]
pub(crate) struct DaemonCraftState {
    pool: Option<Arc<crate::craft::CraftPool>>,
    weights: Option<Arc<crate::craft::WeightTable>>,
    pub(crate) rules_config: crate::craft::RulesConfig,
}

impl DaemonCraftState {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn is_pool_loaded(&self) -> bool {
        self.pool.is_some()
    }

    pub(crate) fn set_pool(&mut self, pool: Arc<crate::craft::CraftPool>) {
        self.pool = Some(pool);
    }

    pub(crate) fn pool_arc(&self) -> Option<Arc<crate::craft::CraftPool>> {
        self.pool.clone()
    }

    pub(crate) fn weights_arc(&self) -> Option<Arc<crate::craft::WeightTable>> {
        self.weights.clone()
    }

    pub(crate) fn set_weights(&mut self, weights: Arc<crate::craft::WeightTable>) {
        self.weights = Some(weights);
    }

    pub(crate) fn rules_config(&self) -> crate::craft::RulesConfig {
        self.rules_config
    }

    pub(crate) fn evaluate_base(&self, raw_text: &str) -> crate::types::BaseCraftHint {
        crate::craft::evaluate_base_craft_hint_raw(raw_text, self.pool.as_deref())
    }
}

fn load_craft_handles(
    craft_svc: &Arc<Mutex<DaemonCraftState>>,
) -> (
    Option<Arc<crate::craft::CraftPool>>,
    Arc<crate::craft::WeightTable>,
    crate::craft::RulesConfig,
) {
    let (pool_arc, weights_opt, rules_cfg) = {
        let svc = craft_svc.lock().unwrap_or_else(|e| e.into_inner());
        (svc.pool_arc(), svc.weights_arc(), svc.rules_config())
    };
    let weights_arc = match weights_opt {
        Some(w) => w,
        None => {
            let loaded = Arc::new(crate::craft::WeightTable::load_default());
            let mut svc = craft_svc.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = svc.weights_arc() {
                existing
            } else {
                svc.set_weights(Arc::clone(&loaded));
                loaded
            }
        }
    };
    (pool_arc, weights_arc, rules_cfg)
}

pub(crate) struct PriceJob {
    pub(crate) candidate_raw: String,
    pub(crate) league: String,
    pub(crate) options: PriceQueryOptions,
    pub(crate) debounce_ms: u64,
    pub(crate) generation: Generation<PriceTag>,
}

#[derive(Default)]
pub(crate) struct ActivePriceState {
    pub(crate) generation: Generation<PriceTag>,
    pub(crate) active_raw: Option<String>,
}

/// Returns `None` if `job_gen` is still current, `Some(true)` if superseded by a different item
/// (or cancellation) and the UI should clear the old spinner, or `Some(false)` if superseded by
/// a newer request for the exact same `candidate_raw`.
pub(crate) fn check_price_superseded(
    state: &Mutex<ActivePriceState>,
    job_gen: Generation<PriceTag>,
    candidate_raw: &str,
) -> Option<bool> {
    let st = state.lock().unwrap_or_else(|e| e.into_inner());
    if st.generation == job_gen {
        None
    } else {
        Some(st.active_raw.as_deref() != Some(candidate_raw))
    }
}

#[derive(Clone)]
pub(crate) struct PriceDispatcher {
    pub(crate) tx: mpsc::Sender<PriceJob>,
    pub(crate) state: Arc<Mutex<ActivePriceState>>,
    pub(crate) wakeup: Arc<Condvar>,
    pub(crate) gen_counter: GenerationCounter<PriceTag>,
    pub(crate) ui: UiDispatcher,
}

impl PriceDispatcher {
    pub(crate) fn reserve_generation(&self, candidate_raw: &str) -> Generation<PriceTag> {
        let generation = self.gen_counter.next();
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if generation > st.generation {
            st.generation = generation;
            st.active_raw = Some(candidate_raw.to_string());
            self.wakeup.notify_all();
        }
        generation
    }

    pub(crate) fn enqueue_reserved_inner(
        &self,
        generation: Generation<PriceTag>,
        candidate_raw: String,
        league: String,
        options: PriceQueryOptions,
        debounce_ms: u64,
    ) -> Option<(String, Generation<PriceTag>)> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.generation != generation {
            let should_cancel = st.active_raw.as_deref() != Some(candidate_raw.as_str());
            drop(st);
            return should_cancel.then_some((candidate_raw, generation));
        }
        // Keep `self.state` locked across unbounded `tx.send` so channel FIFO order strictly
        // matches monotonic `generation` ordering under concurrent producers.
        if let Err(err) = self.tx.send(PriceJob {
            candidate_raw,
            league,
            options,
            debounce_ms,
            generation,
        }) {
            eprintln!("Error: price-worker channel closed: {err}");
            return Some((err.0.candidate_raw, generation));
        }
        self.wakeup.notify_all();
        None
    }

    pub(crate) fn enqueue_reserved(
        &self,
        generation: Generation<PriceTag>,
        candidate_raw: String,
        league: String,
        options: PriceQueryOptions,
        debounce_ms: u64,
    ) {
        if let Some((raw, gen_id)) =
            self.enqueue_reserved_inner(generation, candidate_raw, league, options, debounce_ms)
        {
            self.ui.send(UiEvent::PriceCancelled {
                candidate_raw: raw,
                generation: gen_id,
            });
        }
    }

    pub(crate) fn enqueue_with_generation_inner(
        &self,
        generation: Generation<PriceTag>,
        candidate_raw: String,
        league: String,
        options: PriceQueryOptions,
        debounce_ms: u64,
    ) -> Option<(String, Generation<PriceTag>)> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if generation < st.generation {
            let should_cancel = st.active_raw.as_deref() != Some(candidate_raw.as_str());
            drop(st);
            return should_cancel.then_some((candidate_raw, generation));
        }
        st.generation = generation;
        st.active_raw = Some(candidate_raw.clone());
        // Keep `self.state` locked across unbounded `tx.send` so channel FIFO order strictly
        // matches monotonic `generation` ordering under concurrent producers.
        if let Err(err) = self.tx.send(PriceJob {
            candidate_raw,
            league,
            options,
            debounce_ms,
            generation,
        }) {
            eprintln!("Error: price-worker channel closed: {err}");
            return Some((err.0.candidate_raw, generation));
        }
        self.wakeup.notify_all();
        None
    }

    pub(crate) fn enqueue_with_generation(
        &self,
        generation: Generation<PriceTag>,
        candidate_raw: String,
        league: String,
        options: PriceQueryOptions,
        debounce_ms: u64,
    ) {
        if let Some((raw, gen_id)) = self.enqueue_with_generation_inner(
            generation,
            candidate_raw,
            league,
            options,
            debounce_ms,
        ) {
            self.ui.send(UiEvent::PriceCancelled {
                candidate_raw: raw,
                generation: gen_id,
            });
        }
    }

    pub(crate) fn cancel_pending(&self) {
        let generation = self.gen_counter.next();
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if generation > st.generation {
            st.generation = generation;
            st.active_raw = None;
            self.wakeup.notify_all();
        }
    }
}

pub(crate) fn drain_latest_price_job(
    mut job: PriceJob,
    rx: &mpsc::Receiver<PriceJob>,
) -> (PriceJob, Vec<(String, Generation<PriceTag>)>) {
    let mut drained: Vec<(String, Generation<PriceTag>)> = Vec::new();
    while let Ok(newer) = rx.try_recv() {
        if newer.generation >= job.generation {
            drained.push((job.candidate_raw, job.generation));
            job = newer;
        } else {
            drained.push((newer.candidate_raw, newer.generation));
        }
    }
    (job, drained)
}

pub(crate) fn spawn_price_worker(
    price_svc: Arc<PriceService>,
    map_session: Arc<Mutex<DaemonMapSession>>,
    rt: DaemonRuntime,
) -> PriceDispatcher {
    let (tx, rx) = mpsc::channel::<PriceJob>();
    let state = Arc::new(Mutex::new(ActivePriceState::default()));
    let wakeup = Arc::new(Condvar::new());
    let worker_state = state.clone();
    let worker_wakeup = wakeup.clone();
    let worker_rt = rt.clone();

    let _ = thread::Builder::new()
        .name("price-worker".to_string())
        .stack_size(worker_stack_medium())
        .spawn(move || {
            while let Ok(first_job) = rx.recv() {
                let (job, drained) = drain_latest_price_job(first_job, &rx);
                if !drained.is_empty() {
                    let active_raw = worker_state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .active_raw
                        .clone();
                    for (dropped_raw, dropped_gen) in drained {
                        if dropped_raw != job.candidate_raw
                            && active_raw.as_deref() != Some(dropped_raw.as_str())
                        {
                            worker_rt.ui.send(UiEvent::PriceCancelled {
                                candidate_raw: dropped_raw,
                                generation: dropped_gen,
                            });
                        }
                    }
                }

                let job_gen = job.generation;
                let panic_raw = job.candidate_raw.clone();
                let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    if let Some(should_cancel) =
                        check_price_superseded(&worker_state, job.generation, &job.candidate_raw)
                    {
                        if should_cancel {
                            worker_rt.ui.send(UiEvent::PriceCancelled {
                                candidate_raw: job.candidate_raw,
                                generation: job.generation,
                            });
                        }
                        return;
                    }
                    if job.debounce_ms > 0 {
                        let deadline = Instant::now() + Duration::from_millis(job.debounce_ms);
                        let mut st = worker_state.lock().unwrap_or_else(|e| e.into_inner());
                        let mut cancel_action: Option<bool> = None;
                        loop {
                            if st.generation != job.generation {
                                cancel_action = Some(
                                    st.active_raw.as_deref() != Some(job.candidate_raw.as_str()),
                                );
                                break;
                            }
                            if worker_rt.shutdown.is_requested() {
                                cancel_action = Some(true);
                                break;
                            }
                            let now = Instant::now();
                            if now >= deadline {
                                break;
                            }
                            let remaining = deadline.saturating_duration_since(now);
                            let (guard, timeout_res) = worker_wakeup
                                .wait_timeout(st, remaining)
                                .unwrap_or_else(|e| e.into_inner());
                            st = guard;
                            if timeout_res.timed_out() && Instant::now() >= deadline {
                                if st.generation != job.generation {
                                    cancel_action = Some(
                                        st.active_raw.as_deref()
                                            != Some(job.candidate_raw.as_str()),
                                    );
                                }
                                break;
                            }
                        }
                        drop(st);
                        if let Some(should_cancel) = cancel_action {
                            if should_cancel {
                                worker_rt.ui.send(UiEvent::PriceCancelled {
                                    candidate_raw: job.candidate_raw,
                                    generation: job.generation,
                                });
                            }
                            return;
                        }
                    }
                    let is_cancelled = || {
                        worker_rt.shutdown.is_requested()
                            || !worker_rt.gens.price.is_current(job.generation)
                    };
                    let Some(est) = price_svc.price_item_live_cancellable(
                        &job.candidate_raw,
                        &job.league,
                        job.options,
                        &is_cancelled,
                    ) else {
                        if let Some(should_cancel) = check_price_superseded(
                            &worker_state,
                            job.generation,
                            &job.candidate_raw,
                        ) && should_cancel
                        {
                            worker_rt.ui.send(UiEvent::PriceCancelled {
                                candidate_raw: job.candidate_raw,
                                generation: job.generation,
                            });
                        }
                        return;
                    };
                    // Check supersession BEFORE emitting PriceUpdate or persisting `map_session`
                    // so rapid stash sweeps never waste disk I/O or block newer generations.
                    if let Some(should_cancel) =
                        check_price_superseded(&worker_state, job.generation, &job.candidate_raw)
                    {
                        if should_cancel {
                            worker_rt.ui.send(UiEvent::PriceCancelled {
                                candidate_raw: job.candidate_raw,
                                generation: job.generation,
                            });
                        }
                        return;
                    }
                    let drop_ex = valuable_drop_ex(&est);
                    let drop_raw = drop_ex.map(|_| job.candidate_raw.clone());
                    // Dispatch PriceUpdate to the HUD strictly BEFORE map-session disk fsync!
                    worker_rt.ui.send(UiEvent::PriceUpdate {
                        candidate_raw: job.candidate_raw,
                        estimate: Box::new(est),
                        generation: job.generation,
                    });
                    if let (Some(total_ex), Some(raw)) = (drop_ex, drop_raw) {
                        record_session_drop_ex(
                            &map_session,
                            &price_svc,
                            &job.league,
                            &raw,
                            total_ex,
                            None,
                            &worker_rt.ui,
                        );
                    }
                    // Reclaim transient HTTP/JSON buffers at the end of live price bursts.
                    if worker_rt.gens.price.is_current(job.generation) {
                        worker_rt.maybe_trim_process_heap();
                    }
                }));
                if let Err(payload) = run {
                    let msg = panic_payload_message(payload.as_ref());
                    eprintln!("Error: price-worker panicked on gen {job_gen}: {msg}");
                    worker_rt.ui.send(UiEvent::PriceCancelled {
                        candidate_raw: panic_raw,
                        generation: job_gen,
                    });
                    if worker_rt.gens.price.is_current(job_gen) {
                        worker_rt.ui.send(UiEvent::StatusToast {
                            message: format!("Price check failed: {msg}"),
                            is_err: true,
                        });
                    }
                    worker_rt.maybe_trim_process_heap();
                }
            }
        });

    PriceDispatcher {
        tx,
        state,
        wakeup,
        gen_counter: rt.gens.price.clone(),
        ui: rt.ui.clone(),
    }
}

pub(crate) fn attach_base_craft_hint(
    res: &mut ComparisonResult,
    raw: &str,
    craft_svc: &Arc<Mutex<DaemonCraftState>>,
) {
    if res.waystone.is_some() || res.price_only {
        return;
    }
    // NEVER block regular Ctrl+C on a locked CraftService: use try_lock() and fall back to
    // pool=None (which still evaluates curated PoE 2 1.0 iLvl 81/82, open slots & craftability
    // in <0.1 ms). Always attach the parsed metadata so Summary Build/Profit callouts can inspect
    // open affix slots & craftability with zero re-parsing!
    let hint = match craft_svc.try_lock() {
        Ok(svc) => svc.evaluate_base(raw),
        Err(_) => crate::craft::evaluate_base_craft_hint_raw(raw, None),
    };
    res.base_craft_hint = Some(hint);
}

#[derive(Default)]
pub(crate) struct DaemonWallet {
    loaded_league: Option<String>,
    pub(crate) state: crate::craft::WalletState,
}

#[derive(Default)]
pub(crate) struct DaemonMapSession {
    loaded_league: Option<String>,
    /// Last explicit non-empty league passed by a foreground handler or config/character source.
    /// `None` when operating in auto-detect mode so a temporary `"Standard"` fallback on tick 0
    /// never pins the poller away from the live detected league.
    explicit_league: Option<String>,
    pub(crate) tracker: crate::maps::SessionTracker,
    pub(crate) seeded_log_path: Option<PathBuf>,
    log_configured: bool,
}

pub(crate) fn ensure_map_session_loaded(
    ms: &mut DaemonMapSession,
    league: &str,
    price_svc: &PriceService,
    client_log: Option<&Path>,
) {
    let trimmed_caller_league = league.trim();
    if !trimmed_caller_league.is_empty() {
        ms.explicit_league = Some(trimmed_caller_league.to_string());
    }
    let eff_league = {
        let resolved = price_svc.effective_league(trimmed_caller_league);
        if resolved.trim().is_empty() {
            "Standard".to_string()
        } else {
            resolved
        }
    };
    let div_rate_opt = price_svc
        .cached_snapshot(&eff_league)
        .map(|s| s.divine_ex_rate)
        .filter(|r| r.is_finite() && *r > 1.0);
    let div_rate = div_rate_opt.unwrap_or(crate::trade_http::DEFAULT_DIVINE_EXALT_RATE);

    let league_changed = !ms
        .loaded_league
        .as_deref()
        .is_some_and(|l| l.eq_ignore_ascii_case(&eff_league));
    if league_changed {
        let prev_log_path = ms.seeded_log_path.clone();
        if ms.loaded_league.is_some() {
            // Drain any pending Client.txt lines into the outgoing league's tracker and persist
            // it to disk before swapping trackers so no runs or events are lost on league switch.
            if let Some(prev_lp) = prev_log_path.as_deref() {
                let _ = ms.tracker.poll_client_log(prev_lp);
            }
            if let Err(e) = ms.tracker.save() {
                eprintln!("Warning: failed saving map session before league switch: {e}");
            }
        }
        ms.tracker = crate::maps::SessionTracker::load_or_default(&eff_league, div_rate);
        ms.loaded_league = Some(eff_league);
        // Preserve the already-tracked Client.txt path across non-poller league switches
        // (e.g. `record_session_drop_if_valuable` passing `client_log = None`) and seed the
        // new tracker at current EOF immediately so lines written before the next poller tick
        // are never dropped and historical Client.txt content is never replayed.
        let target_lp = client_log.or(prev_log_path.as_deref());
        if let Some(lp) = target_lp {
            ms.tracker.seek_to_end(lp);
            ms.seeded_log_path = Some(lp.to_path_buf());
        } else {
            ms.seeded_log_path = None;
        }
    } else if let Some(rate) = div_rate_opt {
        ms.tracker.set_divine_exalt_rate(rate);
    }

    if let Some(lp) = client_log {
        ms.log_configured = true;
        if ms.seeded_log_path.as_deref() != Some(lp) {
            ms.tracker.seek_to_end(lp);
            ms.seeded_log_path = Some(lp.to_path_buf());
        }
    }
}

/// Returns `Some(total_ex)` if `est` is a confirmed (non-offline, non-loading) valuation worth
/// at least `1.0 Ex` across its stack, eligible for passive Map Session drop logging.
pub(crate) fn valuable_drop_ex(est: &PriceEstimate) -> Option<f64> {
    if !est.ok || est.loading || est.source.is_offline() {
        return None;
    }
    let qty = est.stack_size.unwrap_or(1).max(1) as f64;
    let total_ex = est.fair_ex * qty;
    (total_ex.is_finite() && total_ex >= 1.0).then_some(total_ex)
}

/// Logs an already-validated `total_ex` drop into the active [`crate::maps::SessionTracker`],
/// avoiding redundant `PriceEstimate` clones on the clipboard/price hot paths.
pub(crate) fn record_session_drop_ex(
    map_session: &Arc<Mutex<DaemonMapSession>>,
    price_svc: &PriceService,
    league: &str,
    raw: &str,
    total_ex: f64,
    client_log: Option<&Path>,
    ui: &UiDispatcher,
) -> bool {
    if !total_ex.is_finite() || total_ex < 1.0 {
        return false;
    }
    let now = now_epoch_secs();
    let update = {
        let mut ms = map_session.lock().unwrap_or_else(|e| e.into_inner());
        ensure_map_session_loaded(&mut ms, league, price_svc, client_log);
        let logged = ms
            .tracker
            .record_copied_drop_from_clipboard(raw, total_ex, now);
        if logged {
            if let Err(e) = ms.tracker.save() {
                eprintln!("Warning: failed saving map session: {e}");
            }
            Some((ms.tracker.snapshot(now), ms.log_configured))
        } else {
            None
        }
    };
    if let Some((snap, log_configured)) = update {
        ui.send(UiEvent::MapSessionUpdate {
            snapshot: Box::new(snap),
            log_configured,
        });
        true
    } else {
        false
    }
}

fn build_regex_context_from_parts(
    last_base_stats: &Arc<Mutex<std::collections::HashMap<String, f64>>>,
    char_level: u32,
    arch_rep: Option<crate::pob::archetypes::BuildArchetypeReport>,
    danger_mods: &[String],
) -> crate::maps::BuildRegexContext {
    let base_stats = last_base_stats
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let mut ctx = crate::maps::BuildRegexContext::from_build_state(
        &base_stats,
        char_level,
        arch_rep.as_ref(),
        danger_mods,
    );
    // If no item has been compared yet (`base_stats` empty), seed rough defense layers from
    // the auto-detected archetype report so Waystone bricks still reflect the character.
    if !ctx.defense.has_stats
        && let Some(ref rep) = arch_rep
    {
        for layer in &rep.detected_defense_layers {
            let l = layer.to_ascii_lowercase();
            if l.contains("armour") || l.contains("armor") {
                ctx.defense.armour = true;
            }
            if l.contains("evasion") || l == "ev" {
                ctx.defense.evasion = true;
            }
            if l.contains("energy") || l == "es" {
                ctx.defense.energy_shield = true;
            }
            if l == "ci" || l.contains("chaos inoculation") {
                ctx.defense.chaos_inoculation = true;
                ctx.defense.energy_shield = true;
            }
            if l.contains("block") {
                ctx.defense.block = true;
            }
        }
    }
    ctx
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct MapPollerStateKey {
    in_map: bool,
    active_zone: String,
    maps_completed: usize,
    deaths: u32,
    drops_logged: usize,
    divine_exalt_rate_bits: u64,
    log_configured: bool,
    league: String,
}

impl MapPollerStateKey {
    fn from_key(key: (bool, &str, usize, u32, usize), ms: &DaemonMapSession) -> Self {
        let (in_map, active_zone, maps_completed, deaths, drops_logged) = key;
        Self {
            in_map,
            active_zone: active_zone.to_string(),
            maps_completed,
            deaths,
            drops_logged,
            divine_exalt_rate_bits: ms.tracker.divine_exalt_rate.to_bits(),
            log_configured: ms.log_configured,
            league: ms.tracker.league.clone(),
        }
    }

    fn matches_key(&self, key: (bool, &str, usize, u32, usize), ms: &DaemonMapSession) -> bool {
        let (in_map, active_zone, maps_completed, deaths, drops_logged) = key;
        self.in_map == in_map
            && self.active_zone == active_zone
            && self.maps_completed == maps_completed
            && self.deaths == deaths
            && self.drops_logged == drops_logged
            && self.divine_exalt_rate_bits == ms.tracker.divine_exalt_rate.to_bits()
            && self.log_configured == ms.log_configured
            && self.league == ms.tracker.league
    }

    fn from_session(ms: &DaemonMapSession, now: u64) -> Self {
        Self::from_key(ms.tracker.state_key(now), ms)
    }

    #[cfg(test)]
    fn matches(&self, ms: &DaemonMapSession, now: u64) -> bool {
        self.matches_key(ms.tracker.state_key(now), ms)
    }
}

pub(crate) fn spawn_map_session_poller(
    engine: Arc<Mutex<PobEngine>>,
    price_svc: Arc<PriceService>,
    map_session: Arc<Mutex<DaemonMapSession>>,
    initial_league: String,
    initial_client_log: Option<PathBuf>,
    rt: DaemonRuntime,
) {
    let _ = thread::Builder::new()
        .name("map-session-poller".to_string())
        .stack_size(worker_stack_small())
        .spawn(move || {
            let mut league = initial_league;
            let mut client_log = initial_client_log;
            let mut ticks_since_log_probe: u32 = 0;
            let mut seen_revs = (rt.live_sync.revision(), rt.config_revision());
            let mut synced_econ_key: Option<(String, u64)> = None;

            // Initial load & broadcast
            let initial_char_name = {
                let eng = lock_engine(&engine);
                eng.active_character_name()
            };
            let (mut last_state_key, mut last_broadcast_epoch) = {
                let now = now_epoch_secs();
                let mut ms = map_session.lock().unwrap_or_else(|e| e.into_inner());
                ensure_map_session_loaded(&mut ms, &league, &price_svc, client_log.as_deref());
                ms.tracker.set_character_name(initial_char_name);
                ms.log_configured = client_log.is_some();
                let init_key = MapPollerStateKey::from_session(&ms, now);
                let snap = ms.tracker.snapshot(now);
                rt.ui.send(UiEvent::MapSessionUpdate {
                    snapshot: Box::new(snap),
                    log_configured: ms.log_configured,
                });
                (Some(init_key), now)
            };

            loop {
                if rt.shutdown.wait_timeout(Duration::from_secs(2)) {
                    break;
                }

                ticks_since_log_probe = ticks_since_log_probe.wrapping_add(1);
                // Driven directly from LiveSyncBus / config revisions (zero redundant stat(2) syscalls!).
                let cur_revs = (rt.live_sync.revision(), rt.config_revision());
                let cfg_changed = cur_revs != seen_revs;
                if cfg_changed {
                    seen_revs = cur_revs;
                }
                let periodic_probe = ticks_since_log_probe.is_multiple_of(15);
                let cur_eff = price_svc.effective_league(&league);
                let cur_econ_key = price_svc
                    .cached_snapshot(&cur_eff)
                    .map(|s| (cur_eff, s.fetched_epoch));
                let should_sync_econ = cur_econ_key.is_some() && cur_econ_key != synced_econ_key;
                // Always probe engine periodically (every 30s) so PoB build league switches are
                // detected even without config.toml edits, and whenever economy refreshed or config changed.
                let probed_engine = cfg_changed || should_sync_econ || periodic_probe;
                let mut fresh_char_name: Option<Option<String>> = None;
                if probed_engine {
                    let (found_log, fresh_league, char_name) = {
                        let mut eng = lock_engine(&engine);
                        let lg =
                            resolve_active_league_cached(&mut eng, Some(price_svc.as_ref()), &rt);
                        let log_opt = if client_log.is_none() || cfg_changed {
                            eng.config.resolve_client_log()
                        } else {
                            None
                        };
                        (log_opt, lg, eng.active_character_name())
                    };
                    fresh_char_name = Some(char_name);
                    let fresh_eff = price_svc.effective_league(&fresh_league);
                    if let Some(snap) = price_svc.cached_snapshot(&fresh_eff) {
                        synced_econ_key = Some((fresh_eff, snap.fetched_epoch));
                    }
                    if cfg_changed || found_log.is_some() {
                        client_log = found_log;
                    }
                    // Unconditionally adopt `fresh_league` (including empty "" when clearing
                    // an explicit `[price] league` override back to auto-detect).
                    league = fresh_league;
                }

                let now = now_epoch_secs();
                let to_broadcast = {
                    let mut ms = map_session.lock().unwrap_or_else(|e| e.into_inner());
                    if probed_engine {
                        if league.trim().is_empty() {
                            ms.explicit_league = None;
                        }
                        if cfg_changed && client_log.is_none() {
                            ms.seeded_log_path = None;
                        }
                    } else if let Some(ref exp) = ms.explicit_league
                        && !exp.is_empty()
                        && !exp.eq_ignore_ascii_case(&league)
                    {
                        // Follow explicit foreground league changes without ever pinning a
                        // transient `"Standard"` auto-detect fallback.
                        league = exp.clone();
                    }
                    ensure_map_session_loaded(&mut ms, &league, &price_svc, client_log.as_deref());
                    if let Some(ch_opt) = fresh_char_name {
                        ms.tracker.set_character_name(ch_opt);
                    }
                    ms.log_configured = client_log.is_some();
                    let events = client_log
                        .as_deref()
                        .map_or(0, |p| ms.tracker.poll_client_log(p));
                    let ticked_changed = ms.tracker.tick(now);
                    if (events > 0 || ticked_changed)
                        && let Err(e) = ms.tracker.save()
                    {
                        eprintln!("Warning: failed saving map session: {e}");
                    }
                    // Compute state_key(now) ONCE per tick before checking changes/cloning snapshot!
                    let cur_key = ms.tracker.state_key(now);
                    let in_map = cur_key.0;
                    let changed = last_state_key
                        .as_ref()
                        .is_none_or(|prev| !prev.matches_key(cur_key, &ms));
                    let periodic_in_map = in_map && now.saturating_sub(last_broadcast_epoch) >= 5;
                    if changed || periodic_in_map {
                        last_state_key = Some(MapPollerStateKey::from_key(cur_key, &ms));
                        let snap = ms.tracker.snapshot(now);
                        last_broadcast_epoch = now;
                        Some((snap, ms.log_configured))
                    } else {
                        None
                    }
                };
                if let Some((snap, log_configured)) = to_broadcast {
                    rt.ui.send(UiEvent::MapSessionUpdate {
                        snapshot: Box::new(snap),
                        log_configured,
                    });
                }
            }
        });
}

/// Lazily loads `~/.cache/poe2-pob-overlay/wallet_<league>.json` on first currency `Ctrl+C`,
/// Craft open, or Wallet edit. If no wallet file exists yet for the league, auto-seeds
/// `budget_ex` to `25%` of `CharacterWealth` (minimum 50 Ex).
pub(crate) fn ensure_wallet_loaded(
    wallet: &mut DaemonWallet,
    league: &str,
    price_svc: &PriceService,
    build_path: Option<&Path>,
) -> bool {
    let eff_league = {
        let resolved = price_svc.effective_league(league);
        if resolved.trim().is_empty() {
            "Standard".to_string()
        } else {
            resolved
        }
    };
    if wallet
        .loaded_league
        .as_deref()
        .is_some_and(|l| l.eq_ignore_ascii_case(&eff_league))
    {
        return false;
    }

    let path = crate::craft::WalletState::path_for_league(&eff_league);
    if let Some(loaded) = crate::craft::WalletState::load_from_path_for_league(&path, &eff_league) {
        wallet.state = loaded;
    } else {
        let mut fresh = crate::craft::WalletState::new(&eff_league);
        if let Some(bp) = build_path {
            let wealth = price_svc.estimate_build_wealth(bp, &eff_league);
            if wealth.effective_wealth_ex.is_finite() && wealth.effective_wealth_ex > 0.0 {
                fresh.seed_budget_from_wealth(wealth.effective_wealth_ex);
            }
        }
        wallet.state = fresh;
    }
    wallet.loaded_league = Some(eff_league);
    true
}

pub(crate) fn panic_payload_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "unexpected worker panic".to_string()
    }
}

/// Lazily loads PoB 2's PoE 2 1.0 `CraftPool` once (single-flight across craft & doctor workers);
/// releases `PobEngine` lock BEFORE JSON parse and runs `CraftPool::from_export` strictly OUTSIDE
/// `craft_svc.lock()`, never holding `engine` and `craft_svc` together.
fn ensure_craft_pool_loaded(
    engine: &Arc<Mutex<PobEngine>>,
    craft_svc: &Arc<Mutex<DaemonCraftState>>,
    craft_pool_load_lock: &Mutex<()>,
) {
    if craft_svc
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_pool_loaded()
    {
        return;
    }
    let _single_flight = craft_pool_load_lock
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if craft_svc
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_pool_loaded()
    {
        return;
    }
    let spec = {
        let eng = lock_engine(engine);
        eng.craft_pool_export_spec()
    };
    let exported_bytes = spec.load_cached_or_run_oneshot().or_else(|_| {
        let mut eng = lock_engine(engine);
        eng.export_craft_pool_rpc_only_bytes()
    });
    match exported_bytes {
        Ok(bytes) => {
            match serde_json::from_slice::<crate::craft::CraftPoolExport>(&bytes) {
                Ok(export) => {
                    drop(bytes);
                    // Build the full indexed CraftPool completely UNLOCKED before swapping the Arc.
                    let pool = Arc::new(crate::craft::CraftPool::from_export(export));
                    craft_svc
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .set_pool(pool);
                }
                Err(e) => {
                    eprintln!("Warning: failed to deserialize export_craft_pool JSON: {e}");
                }
            }
            trim_process_heap();
        }
        Err(e) => {
            eprintln!("Warning: export_craft_pool failed: {e}");
        }
    }
}

/// Fast ~1 µs line pre-scan rejecting uncraftable or low-iLvl items (`Rarity: Unique`/`Relic`/
/// `Currency`/`Gem`, `Corrupted`, `Mirrored`, `Sanctified`, `Unidentified`, `Item Level: < 65`)
/// BEFORE loading `CraftPool` or running full `CraftItemState::parse`.
fn summary_profit_prescan_eligible(raw: &str) -> bool {
    let mut ilvl: Option<u32> = None;
    for line in raw.lines() {
        let trimmed = line.trim();
        if let Some(rarity) = trimmed.strip_prefix("Rarity:") {
            let r = rarity.trim();
            if r.eq_ignore_ascii_case("Unique")
                || r.eq_ignore_ascii_case("Relic")
                || r.eq_ignore_ascii_case("Currency")
                || r.eq_ignore_ascii_case("Gem")
            {
                return false;
            }
        } else if trimmed == "Corrupted"
            || trimmed == "Mirrored"
            || trimmed == "Sanctified"
            || trimmed == "Unidentified"
        {
            return false;
        } else if let Some(rest) = trimmed.strip_prefix("Item Level:")
            && let Ok(lvl) = rest.trim().parse::<u32>()
        {
            ilvl = Some(lvl);
            if lvl < 65 {
                return false;
            }
        }
    }
    ilvl.is_some_and(|l| l >= 65)
}

pub(crate) enum CraftJob {
    Report {
        generation: Generation<CraftTag>,
        candidate_raw: String,
        slot: String,
    },
    ProfitScreen {
        generation: Generation<SummaryProfitTag>,
        candidate_raw: String,
        live_price: Option<(f64, f64, f64)>,
        sell_threshold_ex: f64,
    },
    SolvePlan {
        generation: Generation<CraftPlanTag>,
        candidate_raw: String,
        slot: String,
        targets: Vec<crate::craft::solver::CraftTargetSpec>,
        mode: crate::craft::solver::SolveMode,
        budget_ex: Option<f64>,
    },
    EvalBenchPob {
        generation: Generation<BenchPobTag>,
        virtual_raw: String,
        slot: String,
    },
}

pub(crate) fn spawn_craft_worker(
    engine: Arc<Mutex<PobEngine>>,
    price_svc: Arc<PriceService>,
    craft_svc: Arc<Mutex<DaemonCraftState>>,
    wallet: Arc<Mutex<DaemonWallet>>,
    profit_verify_tx: mpsc::Sender<ProfitVerifyJob>,
    rt: DaemonRuntime,
) -> mpsc::Sender<CraftJob> {
    let (tx, rx) = mpsc::channel::<CraftJob>();
    if let Err(e) = thread::Builder::new()
        .name("craft-worker".to_string())
        .stack_size(2 * 1024 * 1024)
        .spawn(move || {
            type PendingPlanJob = (
                Generation<CraftPlanTag>,
                String,
                String,
                Vec<crate::craft::solver::CraftTargetSpec>,
                crate::craft::solver::SolveMode,
                Option<f64>,
            );
            type PendingScreenJob = (
                Generation<SummaryProfitTag>,
                String,
                Option<(f64, f64, f64)>,
                f64,
            );
            let mut latest_bench: Option<(Generation<BenchPobTag>, String, String)> = None;
            let mut latest_report: Option<(Generation<CraftTag>, String, String)> = None;
            let mut latest_plan: Option<PendingPlanJob> = None;
            let mut latest_screen: Option<PendingScreenJob> = None;

            loop {
                if latest_bench.is_none()
                    && latest_report.is_none()
                    && latest_plan.is_none()
                    && latest_screen.is_none()
                {
                    let Ok(first_job) = rx.recv() else {
                        break;
                    };
                    match first_job {
                        CraftJob::Report {
                            generation,
                            candidate_raw,
                            slot,
                        } => {
                            if latest_report
                                .as_ref()
                                .is_none_or(|(g, _, _)| generation >= *g)
                            {
                                latest_report = Some((generation, candidate_raw, slot));
                            }
                        }
                        CraftJob::ProfitScreen {
                            generation,
                            candidate_raw,
                            live_price,
                            sell_threshold_ex,
                        } => {
                            if latest_screen
                                .as_ref()
                                .is_none_or(|(g, ..)| generation >= *g)
                            {
                                latest_screen = Some((
                                    generation,
                                    candidate_raw,
                                    live_price,
                                    sell_threshold_ex,
                                ));
                            }
                        }
                        CraftJob::SolvePlan {
                            generation,
                            candidate_raw,
                            slot,
                            targets,
                            mode,
                            budget_ex,
                        } => {
                            if latest_plan.as_ref().is_none_or(|(g, ..)| generation >= *g) {
                                latest_plan = Some((
                                    generation,
                                    candidate_raw,
                                    slot,
                                    targets,
                                    mode,
                                    budget_ex,
                                ));
                            }
                        }
                        CraftJob::EvalBenchPob {
                            generation,
                            virtual_raw,
                            slot,
                        } => {
                            if latest_bench
                                .as_ref()
                                .is_none_or(|(g, _, _)| generation >= *g)
                            {
                                latest_bench = Some((generation, virtual_raw, slot));
                            }
                        }
                    }
                }

                // Drain all pending jobs between every stage so interactive EvalBenchPob / Report
                // always jump ahead of queued background ProfitScreen / SolvePlan work!
                while let Ok(more) = rx.try_recv() {
                    match more {
                        CraftJob::Report {
                            generation,
                            candidate_raw,
                            slot,
                        } => {
                            if latest_report
                                .as_ref()
                                .is_none_or(|(g, _, _)| generation >= *g)
                            {
                                latest_report = Some((generation, candidate_raw, slot));
                            }
                        }
                        CraftJob::ProfitScreen {
                            generation,
                            candidate_raw,
                            live_price,
                            sell_threshold_ex,
                        } => {
                            if latest_screen
                                .as_ref()
                                .is_none_or(|(g, ..)| generation >= *g)
                            {
                                latest_screen = Some((
                                    generation,
                                    candidate_raw,
                                    live_price,
                                    sell_threshold_ex,
                                ));
                            }
                        }
                        CraftJob::SolvePlan {
                            generation,
                            candidate_raw,
                            slot,
                            targets,
                            mode,
                            budget_ex,
                        } => {
                            if latest_plan.as_ref().is_none_or(|(g, ..)| generation >= *g) {
                                latest_plan = Some((
                                    generation,
                                    candidate_raw,
                                    slot,
                                    targets,
                                    mode,
                                    budget_ex,
                                ));
                            }
                        }
                        CraftJob::EvalBenchPob {
                            generation,
                            virtual_raw,
                            slot,
                        } => {
                            if latest_bench
                                .as_ref()
                                .is_none_or(|(g, _, _)| generation >= *g)
                            {
                                latest_bench = Some((generation, virtual_raw, slot));
                            }
                        }
                    }
                }

                // ── Priority 1: Interactive Virtual Bench Readonly PoB 2 Diff ──
                if let Some((bench_gen, virtual_raw, slot)) = latest_bench.take() {
                    if rt.gens.bench_pob.is_current(bench_gen) {
                        let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            let cmp = {
                                let mut eng = rt.lock_engine_foreground(&engine);
                                eng.compare_item_readonly(&virtual_raw)
                            };
                            if !rt.gens.bench_pob.is_current(bench_gen) {
                                return;
                            }
                            if let Some(ev) = cmp
                                .slots
                                .iter()
                                .find(|s| !slot.is_empty() && s.slot.eq_ignore_ascii_case(&slot))
                                .or_else(|| cmp.slots.first())
                            {
                                let d = &ev.deltas;
                                let dps_pct = if ev.skills.len() > 1 && d.rotation_old_dps > 0.0 {
                                    d.rotation_dps_pct
                                } else {
                                    d.dps_pct
                                };
                                let ehp_pct = d.ehp_pct;
                                let max_hit_delta = d.new_worst_max_hit - d.old_worst_max_hit;
                                let summary = if !ev.blockers.is_empty() {
                                    ev.blockers.join(" · ")
                                } else {
                                    format!("Slot: {} · {}", ev.slot, ev.verdict)
                                };
                                rt.ui.send(UiEvent::BenchPobDeltaReady {
                                    generation: bench_gen,
                                    dps_pct,
                                    ehp_pct,
                                    max_hit_delta,
                                    summary,
                                });
                            } else {
                                rt.ui.send(UiEvent::BenchPobDeltaReady {
                                    generation: bench_gen,
                                    dps_pct: 0.0,
                                    ehp_pct: 0.0,
                                    max_hit_delta: 0.0,
                                    summary: cmp.error.unwrap_or_else(|| {
                                        "Could not compare virtual item in PoB 2.".to_string()
                                    }),
                                });
                            }
                        }));
                        if let Err(payload) = run {
                            let msg = panic_payload_message(payload.as_ref());
                            eprintln!(
                                "Error: craft-worker panicked on bench PoB gen {bench_gen}: {msg}"
                            );
                            if rt.gens.bench_pob.is_current(bench_gen) {
                                rt.ui.send(UiEvent::BenchPobDeltaReady {
                                    generation: bench_gen,
                                    dps_pct: 0.0,
                                    ehp_pct: 0.0,
                                    max_hit_delta: 0.0,
                                    summary: format!("Virtual PoB eval failed: {msg}"),
                                });
                            }
                        }
                    }
                    continue;
                }

                // ── Priority 2: Interactive Deterministic + M2 Craft Report ──
                if let Some((job_gen, candidate_raw, slot)) = latest_report.take() {
                    if rt.gens.craft.is_current(job_gen) {
                        let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            ensure_craft_pool_loaded(&engine, &craft_svc, &rt.craft_pool_load_lock);
                            if !rt.gens.craft.is_current(job_gen) {
                                return;
                            }

                            let (league, build_path, sensitivities, guide_targets) = {
                                let mut eng = lock_engine(&engine);
                                let league =
                                    resolve_active_league(&mut eng, Some(price_svc.as_ref()), &rt);
                                let build_path = eng.active_build_path();
                                let sensitivities = eng.stat_sensitivities().to_vec();
                                let mut targets: Vec<String> = if !slot.is_empty() {
                                    eng.guide_slot_target_affixes(&slot)
                                } else {
                                    Vec::new()
                                };
                                if targets.is_empty()
                                    && !slot.is_empty()
                                    && let Some(gm) =
                                        eng.evaluate_slot_guide_match(&slot, &candidate_raw)
                                {
                                    if !gm.slot_priorities.is_empty() {
                                        targets.extend(gm.slot_priorities);
                                    } else {
                                        targets.extend(gm.matched_affixes);
                                        targets.extend(gm.missing_affixes);
                                    }
                                }
                                (league, build_path, sensitivities, targets)
                            };

                            let eff_league = price_svc.effective_league(&league);
                            let economy_opt = price_svc.cached_snapshot(&eff_league);
                            let (wallet_snap, newly_loaded) = {
                                let mut w = wallet.lock().unwrap_or_else(|e| e.into_inner());
                                let loaded = ensure_wallet_loaded(
                                    &mut w,
                                    &eff_league,
                                    &price_svc,
                                    build_path.as_deref(),
                                );
                                (w.state.clone(), loaded)
                            };
                            if newly_loaded {
                                rt.ui.send(UiEvent::WalletUpdated {
                                    wallet: Box::new(wallet_snap.clone()),
                                    refresh_craft: false,
                                });
                            }

                            if !rt.gens.craft.is_current(job_gen) {
                                return;
                            }

                            let live_current_price = price_svc
                                .try_cached_live_price_default(&candidate_raw, &eff_league)
                                .map(|est| (est.fair_ex, est.quick_sell_ex, est.patient_ex));
                            let (pool_arc, weights_arc, rules_cfg) = load_craft_handles(&craft_svc);
                            let mut report =
                                crate::craft::analyze_item_with_pool_arc_and_live_price(
                                    pool_arc.as_deref(),
                                    Some(weights_arc.as_ref()),
                                    &rules_cfg,
                                    &candidate_raw,
                                    Some(&wallet_snap),
                                    economy_opt.as_deref(),
                                    &sensitivities,
                                    &guide_targets,
                                    live_current_price,
                                );
                            let weights_arc = Some(weights_arc);
                            if !rt.gens.craft.is_current(job_gen) {
                                return;
                            }

                            if !slot.is_empty()
                                && !report.item.explicit_mods.is_empty()
                                && !report.item.unidentified
                            {
                                let mods: Vec<(usize, String)> = report
                                    .item
                                    .explicit_mods
                                    .iter()
                                    .filter(|m| {
                                        !m.is_unrevealed_desecrated && !m.line.trim().is_empty()
                                    })
                                    .take(6)
                                    .map(|m| {
                                        let target_line = if m.is_fractured
                                            && !m.line.to_ascii_lowercase().ends_with("(fractured)")
                                        {
                                            format!("{} (fractured)", m.line)
                                        } else {
                                            m.line.clone()
                                        };
                                        (m.index, target_line)
                                    })
                                    .collect();
                                if !mods.is_empty() {
                                    let risks = {
                                        let mut eng = lock_engine(&engine);
                                        eng.eval_item_mod_removals(&candidate_raw, &slot, &mods)
                                    };
                                    match risks {
                                        Ok(deltas) => report.mod_removal_risks = deltas,
                                        Err(e) => {
                                            eprintln!(
                                                "Warning: eval_item_mod_removals failed: {e}"
                                            );
                                        }
                                    }
                                }
                            }

                            if !rt.gens.craft.is_current(job_gen) {
                                return;
                            }

                            rt.ui.send(UiEvent::CraftReportReady {
                                candidate_raw,
                                slot,
                                generation: job_gen,
                                report: Box::new(report),
                                pool: pool_arc,
                                weights: weights_arc,
                                economy: economy_opt,
                            });
                        }));
                        if let Err(payload) = run {
                            let msg = panic_payload_message(payload.as_ref());
                            eprintln!(
                                "Error: craft-worker panicked on report gen {job_gen}: {msg}"
                            );
                            if rt.gens.craft.is_current(job_gen) {
                                rt.ui.send(UiEvent::CraftReportError {
                                    generation: job_gen,
                                    message: format!("Craft analysis failed: {msg}"),
                                });
                            }
                        }
                        rt.maybe_trim_process_heap();
                    }
                    continue;
                }

                // ── Priority 3: Craft M3 Dual MDP Solver + 10k Concrete MC Verification ──
                if let Some((plan_gen, candidate_raw, _slot, targets, mode, budget_ex)) =
                    latest_plan.take()
                {
                    if rt.gens.craft_plan.is_current(plan_gen) {
                        let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            ensure_craft_pool_loaded(&engine, &craft_svc, &rt.craft_pool_load_lock);
                            if !rt.gens.craft_plan.is_current(plan_gen) {
                                return;
                            }

                            let (pool_opt, weights_arc, rules_config) =
                                load_craft_handles(&craft_svc);
                            let Some(pool) = pool_opt else {
                                if rt.gens.craft_plan.is_current(plan_gen) {
                                    rt.ui.send(UiEvent::CraftPlanError {
                                        generation: plan_gen,
                                        message: "Craft modifier pool failed to load from PoB 2."
                                            .to_string(),
                                    });
                                }
                                return;
                            };

                            let (league, build_path) = {
                                let mut eng = lock_engine(&engine);
                                (
                                    resolve_active_league(&mut eng, Some(price_svc.as_ref()), &rt),
                                    eng.active_build_path(),
                                )
                            };
                            let eff_league = price_svc.effective_league(&league);
                            let economy_opt = price_svc.cached_snapshot(&eff_league);
                            let mut wallet_snap = {
                                let mut w = wallet.lock().unwrap_or_else(|e| e.into_inner());
                                let _ = ensure_wallet_loaded(
                                    &mut w,
                                    &eff_league,
                                    &price_svc,
                                    build_path.as_deref(),
                                );
                                w.state.clone()
                            };
                            wallet_snap.budget_ex = budget_ex.filter(|b| b.is_finite() && *b > 0.0);
                            if mode == crate::craft::SolveMode::SsfOwnedOnly {
                                wallet_snap.mode = crate::craft::BudgetMode::SsfOwnedOnly;
                            }

                            let item =
                                crate::craft::CraftItemState::parse(&candidate_raw, Some(&pool));
                            // Estimate realistic starting-base replacement cost so the MDP never
                            // recommends throwing away an expensive or already-Fractured base for 5 Ex!
                            let cached_base_ex = price_svc
                                .try_cached_live_price_default(&candidate_raw, &eff_league)
                                .map(|est| est.fair_ex)
                                .filter(|&v| v.is_finite() && v > 0.0);
                            let est_base_cost = if item.has_fractured() {
                                cached_base_ex.unwrap_or(250.0).max(250.0)
                            } else if let Some(px) = cached_base_ex {
                                px.clamp(3.0, 5_000.0)
                            } else if item.ilvl >= 82 {
                                20.0
                            } else if item.ilvl >= 78 {
                                8.0
                            } else {
                                5.0
                            };
                            let cfg = crate::craft::CraftSolverConfig {
                                mode,
                                rules_config,
                                base_cost_ex: est_base_cost,
                                base_stock_ssf: if item.has_fractured() { 0 } else { 3 },
                                ..Default::default()
                            };
                            let seed = 0xC4AF_7133_9001u64 ^ (targets.len() as u64);
                            let (plan_report, _policy) = crate::craft::solve_and_verify_plan(
                                &pool,
                                &item,
                                &targets,
                                &weights_arc,
                                &wallet_snap,
                                economy_opt.as_deref(),
                                &cfg,
                                10_000,
                                seed,
                            );

                            if !rt.gens.craft_plan.is_current(plan_gen) {
                                return;
                            }

                            rt.ui.send(UiEvent::CraftPlanReady {
                                candidate_raw,
                                generation: plan_gen,
                                plan: Box::new(plan_report),
                            });
                        }));
                        if let Err(payload) = run {
                            let msg = panic_payload_message(payload.as_ref());
                            eprintln!("Error: craft-worker panicked on plan gen {plan_gen}: {msg}");
                            if rt.gens.craft_plan.is_current(plan_gen) {
                                rt.ui.send(UiEvent::CraftPlanError {
                                    generation: plan_gen,
                                    message: format!("Craft planner failed: {msg}"),
                                });
                            }
                        }
                        rt.maybe_trim_process_heap();
                    }
                    continue;
                }

                // ── Priority 4: Background Profit Craft Screen for Summary Tab ──
                if let Some((screen_gen, candidate_raw, live_price, sell_threshold_ex)) =
                    latest_screen.take()
                    && rt.gens.summary_profit.is_current(screen_gen)
                    && summary_profit_prescan_eligible(&candidate_raw)
                {
                    let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        ensure_craft_pool_loaded(&engine, &craft_svc, &rt.craft_pool_load_lock);
                        if !rt.gens.summary_profit.is_current(screen_gen) {
                            return;
                        }
                        let (pool_opt, weights_arc, rules_cfg) = load_craft_handles(&craft_svc);
                        let Some(pool) = pool_opt else {
                            return;
                        };
                        let item = crate::craft::CraftItemState::parse(&candidate_raw, Some(&pool));
                        if !item.is_craftable() || item.ilvl < 65 || item.unidentified {
                            return;
                        }
                        let eff_league = price_svc.effective_league("");
                        let economy_opt = price_svc.cached_snapshot(&eff_league);
                        let div_rate = economy_opt
                            .as_deref()
                            .map(|e| e.divine_ex_rate)
                            .filter(|&r| r.is_finite() && r > 1.0)
                            .unwrap_or(100.0);
                        let live_anchor = live_price.or_else(|| {
                            price_svc
                                .try_cached_live_price_default(&candidate_raw, &eff_league)
                                .map(|est| (est.fair_ex, est.quick_sell_ex, est.patient_ex))
                        });
                        let wallet_snap = {
                            let w = wallet.lock().unwrap_or_else(|e| e.into_inner());
                            w.state.clone()
                        };
                        let tag_refs = item.effective_tag_refs();
                        let is_jewel = item.item_type.eq_ignore_ascii_case("Jewel");
                        let is_flask = item.item_type.eq_ignore_ascii_case("Flask");
                        let is_charm = item.item_type.eq_ignore_ascii_case("Charm");
                        let is_non_equip = is_jewel || is_flask || is_charm;
                        let include_veiled = !is_non_equip
                            && item.rarity == crate::types::ItemRarity::Rare
                            && (item.has_unrevealed_desecrated() || !item.has_desecrated());
                        let pools: &[crate::craft::ModPoolKind] = if is_jewel {
                            &[crate::craft::ModPoolKind::Jewel]
                        } else if is_flask {
                            &[crate::craft::ModPoolKind::Flask]
                        } else if is_charm {
                            &[crate::craft::ModPoolKind::Charm]
                        } else if include_veiled {
                            &[
                                crate::craft::ModPoolKind::Item,
                                crate::craft::ModPoolKind::Veiled,
                            ]
                        } else {
                            &[crate::craft::ModPoolKind::Item]
                        };
                        let elig = pool.eligible_mods_for_item(
                            &tag_refs,
                            item.ilvl,
                            pools,
                            None,
                            !is_non_equip,
                        );
                        let profit_rep = crate::craft::recommend_profit_moves_with_live_price(
                            &candidate_raw,
                            &pool,
                            &item,
                            &weights_arc,
                            &wallet_snap,
                            economy_opt.as_deref(),
                            &rules_cfg,
                            &elig,
                            live_anchor,
                        );
                        if !rt.gens.summary_profit.is_current(screen_gen) {
                            return;
                        }
                        let min_profit_ex = (0.20 * sell_threshold_ex).clamp(3.0, 25.0);
                        // If any top candidate is flagged SuspiciousOod OR is a large unverified
                        // endgame claim (iLv >= 75) with safe Trade2 headroom, verify on Trade2
                        // BEFORE flashing Summary!
                        let needs_trade_verify = profit_rep.moves.iter().take(2).any(|m| {
                            m.verify_probe.is_some()
                                && (m.verification
                                    == crate::craft::ProfitVerificationState::SuspiciousOod
                                    || (m.verification
                                        == crate::craft::ProfitVerificationState::MlEstimate
                                        && m.net_profit_ex >= min_profit_ex
                                        && m.profit_prob >= 0.45))
                        });
                        if needs_trade_verify
                            && item.ilvl >= 75
                            && crate::craft::has_verifiable_profit_candidates(&profit_rep)
                            && price_svc.has_profit_verify_headroom(2)
                        {
                            let _ = profit_verify_tx.send(ProfitVerifyJob {
                                mode: ProfitVerifyMode::SummaryScreen {
                                    generation: screen_gen,
                                    min_profit_ex,
                                    div_rate,
                                },
                                candidate_raw,
                                profit_report: profit_rep,
                                max_probes: 2,
                            });
                            return;
                        }
                        let signal = crate::craft::summary_profit_signal_from_report(
                            &profit_rep,
                            min_profit_ex,
                            div_rate,
                            true,
                        );
                        if rt.gens.summary_profit.is_current(screen_gen) {
                            rt.ui.send(UiEvent::SummaryProfitScreened {
                                candidate_raw,
                                generation: screen_gen,
                                signal,
                            });
                        }
                    }));
                    if let Err(payload) = run {
                        let msg = panic_payload_message(payload.as_ref());
                        eprintln!(
                            "Error: craft-worker panicked on ProfitScreen gen {screen_gen}: {msg}"
                        );
                    }
                }
            }
        })
    {
        eprintln!("Warning: failed to spawn craft-worker thread: {e}");
    }
    tx
}

pub(crate) fn spawn_doctor_worker(
    engine: Arc<Mutex<PobEngine>>,
    price_svc: Arc<PriceService>,
    craft_svc: Arc<Mutex<DaemonCraftState>>,
    rt: DaemonRuntime,
) -> mpsc::Sender<Generation<DoctorTag>> {
    let (tx, rx) = mpsc::channel::<Generation<DoctorTag>>();
    if let Err(e) = thread::Builder::new()
        .name("doctor-worker".to_string())
        .stack_size(worker_stack_medium())
        .spawn(move || {
            while let Ok(mut generation) = rx.recv() {
                while let Ok(newer) = rx.try_recv() {
                    if newer >= generation {
                        generation = newer;
                    }
                }
                if !rt.gens.doctor.is_current(generation) {
                    continue;
                }

                let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    // Lazily load CraftPool once so all 958 Liquid Emotion anoint recipes are available!
                    ensure_craft_pool_loaded(&engine, &craft_svc, &rt.craft_pool_load_lock);
                    if !rt.gens.doctor.is_current(generation) {
                        return;
                    }

                    let league = {
                        let mut eng = lock_engine(&engine);
                        resolve_active_league(&mut eng, Some(price_svc.as_ref()), &rt)
                    };
                    let eff_league = price_svc.effective_league(&league);
                    let economy_opt = price_svc.cached_snapshot(&eff_league);

                    // Lock `craft_svc` briefly ONLY to clone `Option<Arc<CraftPool>>`, drop it,
                    // then lock `engine` — NEVER hold `engine` and `craft_svc` simultaneously!
                    let pool_opt: Option<Arc<crate::craft::CraftPool>> = {
                        let csvc = craft_svc.lock().unwrap_or_else(|e| e.into_inner());
                        csvc.pool_arc()
                    };
                    // Snapshot `PobEngine` inputs briefly (<50 µs) and run `build_doctor_report`
                    // completely unlocked so clipboard/UI threads never block on doctor analysis.
                    let doctor_snap = {
                        let eng = lock_engine(&engine);
                        eng.snapshot_doctor_inputs()
                    };
                    let report = doctor_snap.build_report(
                        economy_opt.as_deref(),
                        pool_opt.as_deref(),
                        &eff_league,
                    );

                    if !rt.gens.doctor.is_current(generation) {
                        return;
                    }
                    rt.ui.send(UiEvent::BuildDoctorReady {
                        generation,
                        report: Box::new(report),
                    });
                }));
                if let Err(payload) = run {
                    let msg = panic_payload_message(payload.as_ref());
                    eprintln!("Error: doctor-worker panicked on generation {generation}: {msg}");
                    if rt.gens.doctor.is_current(generation) {
                        rt.ui.send(UiEvent::BuildDoctorError {
                            generation,
                            message: format!("Build Doctor failed: {msg}"),
                        });
                    }
                }
                rt.maybe_trim_process_heap();
            }
        })
    {
        eprintln!("Warning: failed to spawn doctor-worker thread: {e}");
    }
    tx
}

pub(crate) enum ProfitVerifyMode {
    CraftTab {
        generation: Generation<ProfitVerifyTag>,
        slot: String,
    },
    SummaryScreen {
        generation: Generation<SummaryProfitTag>,
        min_profit_ex: f64,
        div_rate: f64,
    },
}

pub(crate) struct ProfitVerifyJob {
    pub(crate) mode: ProfitVerifyMode,
    pub(crate) candidate_raw: String,
    pub(crate) profit_report: crate::craft::ProfitCraftReport,
    pub(crate) max_probes: usize,
}

/// Dedicated background worker for Layer-3 iterative Trade2 profit verification so network probes
/// never block `<10 ms` local `craft-worker` reports or Virtual Bench PoB evaluations.
pub(crate) fn spawn_profit_verify_worker(
    engine: Arc<Mutex<PobEngine>>,
    price_svc: Arc<PriceService>,
    rt: DaemonRuntime,
) -> mpsc::Sender<ProfitVerifyJob> {
    let (tx, rx) = mpsc::channel::<ProfitVerifyJob>();
    if let Err(e) = thread::Builder::new()
        .name("profit-verify".to_string())
        .stack_size(worker_stack_medium())
        .spawn(move || {
            while let Ok(first_job) = rx.recv() {
                let mut latest_craft: Option<ProfitVerifyJob> = None;
                let mut latest_summary: Option<ProfitVerifyJob> = None;
                let mut enqueue = |job: ProfitVerifyJob| match job.mode {
                    ProfitVerifyMode::CraftTab { generation, .. } => {
                        if latest_craft.as_ref().is_none_or(|cur| match cur.mode {
                            ProfitVerifyMode::CraftTab { generation: g, .. } => generation >= g,
                            _ => true,
                        }) {
                            latest_craft = Some(job);
                        }
                    }
                    ProfitVerifyMode::SummaryScreen { generation, .. } => {
                        if latest_summary.as_ref().is_none_or(|cur| match cur.mode {
                            ProfitVerifyMode::SummaryScreen { generation: g, .. } => {
                                generation >= g
                            }
                            _ => true,
                        }) {
                            latest_summary = Some(job);
                        }
                    }
                };
                enqueue(first_job);
                while let Ok(more) = rx.try_recv() {
                    enqueue(more);
                }

                // 1. Prioritize interactive Craft tab verification.
                if let Some(job) = latest_craft
                    && let ProfitVerifyMode::CraftTab {
                        generation: job_gen,
                        slot,
                    } = job.mode
                    && rt.gens.profit_verify.is_current(job_gen)
                {
                    let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        let league = {
                            let mut eng = lock_engine(&engine);
                            resolve_active_league(&mut eng, Some(price_svc.as_ref()), &rt)
                        };
                        if !rt.gens.profit_verify.is_current(job_gen) {
                            return;
                        }
                        let mut rep = job.profit_report;
                        let raw = job.candidate_raw;
                        crate::craft::verify_profit_report_iterative(
                            &price_svc,
                            &mut rep,
                            &league,
                            job.max_probes.min(3),
                            || {
                                !rt.gens.profit_verify.is_current(job_gen)
                                    || rt.shutdown.is_requested()
                            },
                            |updated| {
                                if rt.gens.profit_verify.is_current(job_gen) {
                                    rt.ui.send(UiEvent::ProfitVerificationUpdate {
                                        candidate_raw: raw.clone(),
                                        slot: slot.clone(),
                                        generation: job_gen,
                                        profit_report: Box::new(updated.clone()),
                                    });
                                }
                            },
                        );
                    }));
                    if let Err(payload) = run {
                        let msg = panic_payload_message(payload.as_ref());
                        eprintln!("Error: profit-verify worker panicked on gen {job_gen}: {msg}");
                    }
                }

                // 2. Background Summary Profit Craft screening (only notifies Summary after
                //    Trade2 confirms +EV >= materiality floor).
                if let Some(job) = latest_summary
                    && let ProfitVerifyMode::SummaryScreen {
                        generation: screen_gen,
                        min_profit_ex,
                        div_rate,
                    } = job.mode
                    && rt.gens.summary_profit.is_current(screen_gen)
                {
                    let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        let league = price_svc.effective_league("");
                        if !rt.gens.summary_profit.is_current(screen_gen) {
                            return;
                        }
                        let mut rep = job.profit_report;
                        let raw = job.candidate_raw;
                        crate::craft::verify_profit_report_iterative(
                            &price_svc,
                            &mut rep,
                            &league,
                            job.max_probes.min(2),
                            || {
                                !rt.gens.summary_profit.is_current(screen_gen)
                                    || rt.shutdown.is_requested()
                            },
                            |_| {},
                        );
                        if rt.gens.summary_profit.is_current(screen_gen) {
                            let signal = crate::craft::summary_profit_signal_from_report(
                                &rep,
                                min_profit_ex,
                                div_rate,
                                false,
                            );
                            rt.ui.send(UiEvent::SummaryProfitScreened {
                                candidate_raw: raw,
                                generation: screen_gen,
                                signal,
                            });
                        }
                    }));
                    if let Err(payload) = run {
                        let msg = panic_payload_message(payload.as_ref());
                        eprintln!(
                            "Error: profit-verify summary screen panicked on gen {screen_gen}: {msg}"
                        );
                    }
                }
            }
        })
    {
        eprintln!("Warning: failed to spawn profit-verify worker: {e}");
    }
    tx
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_ui_action_worker(
    engine: Arc<Mutex<PobEngine>>,
    price_svc: Arc<PriceService>,
    craft_svc: Arc<Mutex<DaemonCraftState>>,
    wallet: Arc<Mutex<DaemonWallet>>,
    map_session: Arc<Mutex<DaemonMapSession>>,
    last_base_stats: Arc<Mutex<std::collections::HashMap<String, f64>>>,
    craft_tx: mpsc::Sender<CraftJob>,
    profit_verify_tx: mpsc::Sender<ProfitVerifyJob>,
    doctor_tx: mpsc::Sender<Generation<DoctorTag>>,
    action_rx: mpsc::Receiver<UiAction>,
    price_dispatcher: PriceDispatcher,
    rt: DaemonRuntime,
) {
    let _ = thread::Builder::new()
        .name("ui-action".to_string())
        .stack_size(worker_stack_medium())
        .spawn(move || {
        let mut pending_next: Option<UiAction> = None;
        loop {
            let act = match pending_next.take() {
                Some(a) => a,
                None => match action_rx.recv() {
                    Ok(a) => a,
                    Err(_) => break,
                },
            };
            // Coalesce consecutive queued SetPosition / SetScale / SetAnchor actions before
            // touching disk or locking `PobEngine` (drag/zoom bursts collapse to 1 write!).
            let act = match act {
                UiAction::SetPosition { mut x, mut y } => {
                    while let Ok(next) = action_rx.try_recv() {
                        match next {
                            UiAction::SetPosition { x: nx, y: ny } => {
                                x = nx;
                                y = ny;
                            }
                            other => {
                                pending_next = Some(other);
                                break;
                            }
                        }
                    }
                    UiAction::SetPosition { x, y }
                }
                UiAction::SetScale(mut s) => {
                    while let Ok(next) = action_rx.try_recv() {
                        match next {
                            UiAction::SetScale(ns) => s = ns,
                            other => {
                                pending_next = Some(other);
                                break;
                            }
                        }
                    }
                    UiAction::SetScale(s)
                }
                UiAction::SetAnchor(mut a) => {
                    while let Ok(next) = action_rx.try_recv() {
                        match next {
                            UiAction::SetAnchor(na) => a = na,
                            other => {
                                pending_next = Some(other);
                                break;
                            }
                        }
                    }
                    UiAction::SetAnchor(a)
                }
                other => other,
            };
            let act_run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            match act {
                UiAction::Equip { item_text, slot } => {
                    let (ok, msg, arch_rep) = {
                        let mut eng = rt.lock_engine_foreground(&engine);
                        match eng.equip_item(&item_text, &slot) {
                            Ok(v) => (
                                true,
                                format!(
                                    "✓ Equipped {} in {} & saved PoB XML",
                                    v.get("itemName").and_then(|x| x.as_str()).unwrap_or("item"),
                                    slot
                                ),
                                eng.current_archetype_report(),
                            ),
                            Err(e) => (false, format!("Equip failed: {e}"), None),
                        }
                    };
                    rt.ui.send(UiEvent::EquipDone {
                        ok,
                        message: msg,
                        item_raw: item_text,
                        slot,
                        archetype_report: arch_rep.map(Box::new),
                    });
                }
                UiAction::SyncNow => {
                    let Some(in_flight_guard) = rt.sync_in_flight.try_enter() else {
                        if rt.sync_in_flight.is_in_flight() {
                            rt.ui.send(UiEvent::StatusToast {
                                message: "Sync already in progress…".to_string(),
                                is_err: false,
                            });
                        }
                        return;
                    };
                    let eng_sync = engine.clone();
                    let psvc_sync = price_svc.clone();
                    let rt_sync = rt.clone();
                    let spawned = thread::Builder::new()
                        .name("sync-now".to_string())
                        .stack_size(worker_stack_medium())
                        .spawn(move || {
                            let (ok, msg, gp, arch_rep) = {
                                let _flag_guard = in_flight_guard;
                                match std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                                    || {
                                        match run_sync_unlocked(
                                            &eng_sync,
                                            Some(psvc_sync.as_ref()),
                                            "manual",
                                            &rt_sync,
                                        ) {
                                            Ok(v) => {
                                                let ch = v
                                                    .get("character")
                                                    .and_then(|x| x.as_str())
                                                    .unwrap_or("");
                                                let lv = v
                                                    .get("level")
                                                    .and_then(|x| x.as_i64())
                                                    .unwrap_or(0);
                                                let eng_g = lock_engine(&eng_sync);
                                                let gp = eng_g.current_guide_progress();
                                                let ar = eng_g.current_archetype_report();
                                                (
                                                    true,
                                                    format!(
                                                        "✓ Synced {ch} (Lv {lv}) from PoE 2"
                                                    ),
                                                    gp,
                                                    ar,
                                                )
                                            }
                                            Err(e) => {
                                                let gp = lock_engine(&eng_sync)
                                                    .current_guide_progress();
                                                (false, format!("Sync error: {e}"), gp, None)
                                            }
                                        }
                                    },
                                )) {
                                    Ok(res) => res,
                                    Err(payload) => {
                                        let msg = panic_payload_message(payload.as_ref());
                                        eprintln!("Error: sync-now panicked: {msg}");
                                        let gp = std::panic::catch_unwind(
                                            std::panic::AssertUnwindSafe(|| {
                                                lock_engine(&eng_sync).current_guide_progress()
                                            }),
                                        )
                                        .ok()
                                        .flatten();
                                        (false, format!("Sync error: {msg}"), gp, None)
                                    }
                                }
                            };
                            // `_flag_guard` is strictly dropped BEFORE `SyncDone` so a quick
                            // subsequent click never races with the outgoing sync thread.
                            rt_sync.ui.send(UiEvent::SyncDone {
                                ok,
                                message: msg,
                                guide_progress: gp,
                                archetype_report: arch_rep.map(Box::new),
                            });
                            rt_sync.maybe_trim_process_heap();
                        });
                    if let Err(e) = spawned {
                        let gp = lock_engine(&engine).current_guide_progress();
                        rt.ui.send(UiEvent::SyncDone {
                            ok: false,
                            message: format!("Sync error: failed to spawn sync thread: {e}"),
                            guide_progress: gp,
                            archetype_report: None,
                        });
                    }
                }
                UiAction::SetAnchor(new_anchor) => {
                    if is_valid_anchor(&new_anchor) {
                        let persisted = match AppConfig::persist_ui_anchor(&new_anchor) {
                            Ok(changed) => changed,
                            Err(e) => {
                                eprintln!("Warning: failed to persist ui.anchor: {e}");
                                false
                            }
                        };
                        let pending_guide = {
                            let mut eng = lock_engine(&engine);
                            if persisted {
                                sync_engine_after_ui_self_persist(
                                    &mut eng,
                                    Some(price_svc.as_ref()),
                                    &rt,
                                );
                            }
                            eng.config.ui.anchor = new_anchor;
                            eng.config.ui.pos_x = None;
                            eng.config.ui.pos_y = None;
                            eng.pending_remote_guide_source()
                        };
                        if let Some(src) = pending_guide {
                            spawn_background_guide_fetch(engine.clone(), src, false, rt.clone());
                        }
                    }
                }
                UiAction::SetPosition { x, y } => {
                    let nx = x.max(0);
                    let ny = y.max(0);
                    let persisted = match AppConfig::persist_ui_position(nx, ny) {
                        Ok(changed) => changed,
                        Err(e) => {
                            eprintln!("Warning: failed to persist ui.pos_x/pos_y: {e}");
                            false
                        }
                    };
                    let pending_guide = {
                        let mut eng = lock_engine(&engine);
                        if persisted {
                            sync_engine_after_ui_self_persist(
                                &mut eng,
                                Some(price_svc.as_ref()),
                                &rt,
                            );
                        }
                        eng.config.ui.pos_x = Some(nx);
                        eng.config.ui.pos_y = Some(ny);
                        eng.pending_remote_guide_source()
                    };
                    if let Some(src) = pending_guide {
                        spawn_background_guide_fetch(engine.clone(), src, false, rt.clone());
                    }
                }
                UiAction::SetScale(new_scale) => {
                    let clamped = crate::config::UiConfig::clamp_scale(new_scale);
                    let rounded = (clamped * 100.0).round() / 100.0;
                    let persisted = match AppConfig::persist_ui_scale(rounded) {
                        Ok(changed) => changed,
                        Err(e) => {
                            eprintln!("Warning: failed to persist ui.scale: {e}");
                            false
                        }
                    };
                    let pending_guide = {
                        let mut eng = lock_engine(&engine);
                        if persisted {
                            sync_engine_after_ui_self_persist(
                                &mut eng,
                                Some(price_svc.as_ref()),
                                &rt,
                            );
                        }
                        eng.config.ui.scale = rounded;
                        eng.pending_remote_guide_source()
                    };
                    if let Some(src) = pending_guide {
                        spawn_background_guide_fetch(engine.clone(), src, false, rt.clone());
                    }
                }
                UiAction::SetGuideStage {
                    index,
                    slots,
                    candidate_raw,
                } => {
                    let build_name = lock_engine(&engine).active_build_name();
                    let persisted_ok = match AppConfig::persist_guide_stage(&build_name, index) {
                        Ok(_) => true,
                        Err(e) => {
                            eprintln!("Warning: failed to persist guide_stage: {e}");
                            false
                        }
                    };
                    let (gp, slot_matches, refreshed) = {
                        let mut eng = rt.lock_engine_foreground(&engine);
                        let refreshed = eng.mutate_and_reevaluate_cached(&candidate_raw, |eng| {
                            if persisted_ok {
                                let _ = eng.reload_config_if_changed();
                                price_svc.update_config(&eng.config.price);
                            }
                            eng.set_stage_override(index);
                        });
                        let gp = eng.current_guide_progress();
                        let matches = slots
                            .iter()
                            .map(|s| (s.clone(), eng.evaluate_slot_guide_match(s, &candidate_raw)))
                            .collect();
                        (gp, matches, refreshed)
                    };
                    rt.ui.send(UiEvent::GuideUpdate {
                        guide_progress: gp,
                        slot_matches,
                        candidate_raw,
                        stage_manual: Some(index.is_some()),
                        refreshed: refreshed.map(Box::new),
                        generation: None,
                    });
                }
                UiAction::SetGuideSource {
                    source,
                    slots,
                    candidate_raw,
                } => {
                    handle_ui_set_guide_source(
                        &engine,
                        &price_svc,
                        source,
                        slots,
                        candidate_raw,
                        &rt,
                    );
                }
                UiAction::PasteAndLoadGuide {
                    slots,
                    candidate_raw,
                } => match read_clipboard_guide_source() {
                    Ok(pasted) => {
                        handle_ui_set_guide_source(
                            &engine,
                            &price_svc,
                            pasted,
                            slots,
                            candidate_raw,
                            &rt,
                        );
                    }
                    Err(err) => {
                        rt.ui.send(UiEvent::GuideStatus {
                            loading: false,
                            source: None,
                            status: None,
                            error: Some(err.to_string()),
                            stage_manual: None,
                            generation: None,
                        });
                    }
                },
                UiAction::RefreshGuide {
                    slots,
                    candidate_raw,
                } => {
                    let desired = {
                        let mut eng = lock_engine(&engine);
                        let _ = eng.reload_config_if_changed();
                        eng.active_profile()
                            .guide_source
                            .map(|s| s.trim().to_string())
                            .filter(|s| !s.is_empty())
                            .or_else(|| eng.loaded_guide_source().map(|s| s.trim().to_string()))
                    };
                    if let Some(src) = desired {
                        spawn_background_guide_fetch_with_item(
                            engine.clone(),
                            src,
                            true,
                            slots,
                            candidate_raw,
                            rt.clone(),
                        );
                    } else {
                        rt.ui.send(UiEvent::GuideStatus {
                            loading: false,
                            source: None,
                            status: None,
                            error: Some("No build guide linked to refresh.".to_string()),
                            stage_manual: None,
                            generation: None,
                        });
                    }
                }
                UiAction::ClearGuide { candidate_raw } => {
                    let build_name = lock_engine(&engine).active_build_name();
                    if let Err(e) = AppConfig::persist_guide_source(None, None, Some(&build_name)) {
                        rt.ui.send(UiEvent::GuideStatus {
                            loading: false,
                            source: None,
                            status: None,
                            error: Some(format!("Failed to clear guide in config.toml: {e}")),
                            stage_manual: None,
                            generation: None,
                        });
                    } else {
                        let (inv_gen, refreshed) = {
                            let mut eng = lock_engine(&engine);
                            let inv_gen = rt.guide_fetch.invalidate();
                            let refreshed =
                                eng.mutate_and_reevaluate_cached(&candidate_raw, |eng| {
                                    let _ = eng.reload_config_if_changed();
                                    eng.set_stage_override(None);
                                    price_svc.update_config(&eng.config.price);
                                });
                            (inv_gen, refreshed)
                        };
                        rt.ui.send(UiEvent::GuideUpdate {
                            guide_progress: None,
                            slot_matches: Vec::new(),
                            candidate_raw: String::new(),
                            stage_manual: Some(false),
                            refreshed: refreshed.map(Box::new),
                            generation: Some(inv_gen),
                        });
                    }
                }
                UiAction::ToggleRotationSkill {
                    skill,
                    include,
                    candidate_raw,
                } => {
                    let refreshed = {
                        let mut eng = rt.lock_engine_foreground(&engine);
                        let cached = eng.mutate_and_reevaluate_cached(&candidate_raw, |eng| {
                            eng.set_rotation_override(&skill, Some(include));
                        });
                        match cached {
                            Some(res) => Some(res),
                            None if !candidate_raw.is_empty() && is_poe_item(&candidate_raw) => {
                                Some(eng.compare(&candidate_raw)).filter(|r| r.ok)
                            }
                            None => None,
                        }
                    };
                    if let Some(res) = refreshed {
                        let msg = if include {
                            format!("✓ Included {skill} in Σ Combo DPS")
                        } else {
                            format!("· Excluded {skill} from Σ Combo DPS")
                        };
                        rt.ui.send(UiEvent::ComparisonRefreshed {
                            result: Box::new(res),
                            status: Some(msg),
                        });
                    }
                }
                UiAction::CyclePreset { candidate_raw } => {
                    let (build_name, next) = {
                        let mut eng = rt.lock_engine_foreground(&engine);
                        let _ = eng.reload_config_if_changed();
                        let build_name = eng.active_build_name();
                        let cur = eng.active_profile().preset;
                        let next = AppConfig::next_preset_name(&cur).to_string();
                        (build_name, next)
                    };
                    if let Err(e) = AppConfig::persist_preset(&build_name, &next) {
                        eprintln!("Warning: failed to persist scoring preset: {e}");
                        rt.ui.send(UiEvent::StatusToast {
                            message: format!("Failed to save scoring preset: {e}"),
                            is_err: true,
                        });
                    } else {
                        let (refreshed_opt, price_cfg, league) = {
                            let mut eng = rt.lock_engine_foreground(&engine);
                            let cached =
                                eng.mutate_and_reevaluate_cached(&candidate_raw, |eng| {
                                    let _ = eng.reload_config_if_changed();
                                    price_svc.update_config(&eng.config.price);
                                });
                            let res_opt = match cached {
                                Some(res) => Some(res),
                                None if !candidate_raw.is_empty() && is_poe_item(&candidate_raw) => {
                                    Some(eng.compare(&candidate_raw))
                                }
                                None => None,
                            };
                            let price_cfg = eng.config.price.clone();
                            let league = if let Some(ref res) = res_opt {
                                if !res.character.last_league.trim().is_empty() {
                                    resolve_league_with_hint(
                                        &price_cfg,
                                        &res.character.last_league,
                                    )
                                } else {
                                    resolve_active_league_no_reload(
                                        &mut eng,
                                        Some(price_svc.as_ref()),
                                    )
                                }
                            } else {
                                String::new()
                            };
                            (res_opt, price_cfg, league)
                        };
                        let refreshed = refreshed_opt.map(|mut res| {
                            if price_cfg.enabled {
                                attach_sell_policy(&mut res, &price_svc, &price_cfg, &league);
                            }
                            attach_base_craft_hint(&mut res, &candidate_raw, &craft_svc);
                            Box::new(res)
                        });
                        rt.ui.send(UiEvent::PresetUpdate {
                            preset: next,
                            refreshed,
                        });
                    }
                }
                UiAction::PriceItem {
                    candidate_raw,
                    options,
                    persist_prefs,
                    generation,
                } => {
                    let (league, pending_guide, opts) = {
                        let mut eng = lock_engine(&engine);
                        let league =
                            resolve_active_league(&mut eng, Some(price_svc.as_ref()), &rt);
                        let mut opts = options.unwrap_or_else(|| PriceQueryOptions {
                            same_base: eng.config.price.same_base_default,
                            instant_only: eng.config.price.instant_only_default,
                            match_corrupted: eng.config.price.match_corrupted_default,
                            min_roll_ratio: eng.config.price.default_min_roll_ratio,
                            custom_filters: None,
                        });
                        opts.min_roll_ratio = PriceConfig::clamp_min_roll_ratio(opts.min_roll_ratio);
                        if persist_prefs {
                            eng.config.price.same_base_default = opts.same_base;
                            eng.config.price.instant_only_default = opts.instant_only;
                            eng.config.price.match_corrupted_default = opts.match_corrupted;
                            eng.config.price.default_min_roll_ratio = opts.min_roll_ratio;
                            price_svc.update_config(&eng.config.price);
                        }
                        (league, eng.pending_remote_guide_source(), opts)
                    };
                    let same_base = opts.same_base;
                    let instant_only = opts.instant_only;
                    let match_corrupted = opts.match_corrupted;
                    let clamped_ratio = opts.min_roll_ratio;
                    if let Some(src) = pending_guide {
                        spawn_background_guide_fetch(engine.clone(), src, false, rt.clone());
                    }
                    price_dispatcher.enqueue_with_generation(
                        generation,
                        candidate_raw,
                        league,
                        opts,
                        0,
                    );
                    if persist_prefs {
                        let persisted = match AppConfig::persist_price_prefs(
                            same_base,
                            instant_only,
                            match_corrupted,
                            clamped_ratio,
                        ) {
                            Ok(changed) => changed,
                            Err(e) => {
                                eprintln!("Warning: failed to persist price preferences: {e}");
                                false
                            }
                        };
                        let persist_pending = {
                            let mut eng = lock_engine(&engine);
                            if persisted {
                                reload_config_and_notify_ui(
                                    &mut eng,
                                    Some(price_svc.as_ref()),
                                    &rt,
                                );
                            }
                            eng.config.price.same_base_default = same_base;
                            eng.config.price.instant_only_default = instant_only;
                            eng.config.price.match_corrupted_default = match_corrupted;
                            eng.config.price.default_min_roll_ratio = clamped_ratio;
                            price_svc.update_config(&eng.config.price);
                            eng.pending_remote_guide_source()
                        };
                        if let Some(src) = persist_pending {
                            spawn_background_guide_fetch(engine.clone(), src, false, rt.clone());
                        }
                    }
                }
                UiAction::CycleSellStrictness => {
                    let (next_preset, cfg_snapshot, min_ex, max_ex, league) = {
                        let mut eng = lock_engine(&engine);
                        // Reload any external config edits BEFORE reading/mutating price settings
                        let league =
                            resolve_active_league(&mut eng, Some(price_svc.as_ref()), &rt);
                        let cur = SellStrictness::from_config(
                            &eng.config.price.sell_strictness,
                            eng.config.price.sell_strictness_mult,
                        );
                        let prev_fixed = eng
                            .config
                            .price
                            .fixed_sell_threshold_ex
                            .filter(|v| v.is_finite() && *v > 0.0);
                        let next_preset = if let Some(old_fixed) = prev_fixed {
                            // Cycling off a manual fixed threshold exits manual mode cleanly to a dynamic preset
                            let target = if matches!(cur, SellStrictness::Custom(_)) {
                                "balanced"
                            } else {
                                cur.preset_key()
                            };
                            eprintln!(
                                "Info: exited manual fixed_sell_threshold_ex ({old_fixed:.1} Ex) -> dynamic '{target}'"
                            );
                            target.to_string()
                        } else {
                            cur.next_preset().to_string()
                        };
                        let min_ex = eng.config.price.min_sell_ex;
                        let max_ex = eng.config.price.max_sell_ex;
                        (next_preset, eng.config.clone(), min_ex, max_ex, league)
                    };
                    let persisted_ok = match cfg_snapshot.persist_sell_strictness(
                        &next_preset,
                        None,
                        min_ex,
                        max_ex,
                        None,
                    ) {
                        Ok(()) => true,
                        Err(e) => {
                            eprintln!("Warning: failed to persist sell strictness: {e}");
                            false
                        }
                    };
                    let (price_cfg, build_file, pending_guide) = {
                        let mut eng = lock_engine(&engine);
                        if persisted_ok {
                            // Refresh eng.config_mtime & propagate any concurrent external edits
                            reload_config_and_notify_ui(&mut eng, Some(price_svc.as_ref()), &rt);
                        }
                        eng.config.price.sell_strictness = next_preset.clone();
                        eng.config.price.sell_strictness_mult = None;
                        eng.config.price.fixed_sell_threshold_ex = None;
                        price_svc.update_config(&eng.config.price);
                        let build_file = eng
                            .active_build_path()
                            .map(|p| p.to_string_lossy().to_string())
                            .unwrap_or_default();
                        let pending_guide = eng.pending_remote_guide_source();
                        (eng.config.price.clone(), build_file, pending_guide)
                    };
                    if let Some(src) = pending_guide {
                        spawn_background_guide_fetch(engine.clone(), src, false, rt.clone());
                    }
                    let wealth = if !build_file.is_empty() {
                        Some(price_svc.estimate_build_wealth(Path::new(&build_file), &league))
                    } else {
                        None
                    };
                    let div_rate = wealth
                        .as_ref()
                        .map(|w| w.divine_ex_rate)
                        .unwrap_or_else(|| price_svc.live_rates(&league).0);
                    let dummy_est = PriceEstimate {
                        ok: true,
                        divine_ex_rate: div_rate,
                        ..Default::default()
                    };
                    let sd = price_svc.evaluate_sell(
                        false,
                        Some(crate::types::SlotDecision::Bad),
                        &dummy_est,
                        wealth.as_ref(),
                        Some(&price_cfg),
                    );
                    let hint = crate::price::format_sell_threshold_hint(&sd, div_rate);
                    rt.ui.send(UiEvent::SellPolicyUpdate {
                        threshold_ex: sd.threshold_ex,
                        hint,
                        strictness: next_preset,
                    });
                }
                UiAction::RequestCraftReport {
                    candidate_raw,
                    slot,
                    generation,
                } => {
                    if rt.gens.craft.is_current(generation)
                        && let Err(e) = craft_tx.send(CraftJob::Report {
                            generation,
                            candidate_raw,
                            slot,
                        })
                    {
                        eprintln!("Error: craft-worker channel closed: {e}");
                        if rt.gens.craft.is_current(generation) {
                            rt.ui.send(UiEvent::CraftReportError {
                                generation,
                                message: "Craft worker unavailable. Restart overlay."
                                    .to_string(),
                            });
                        }
                    }
                }
                UiAction::VerifyCraftProfit {
                    candidate_raw,
                    slot,
                    generation,
                    profit_report,
                    max_probes,
                } => {
                    if rt.gens.profit_verify.is_current(generation)
                        && let Err(e) = profit_verify_tx.send(ProfitVerifyJob {
                            mode: ProfitVerifyMode::CraftTab { generation, slot },
                            candidate_raw,
                            profit_report: *profit_report,
                            max_probes,
                        })
                    {
                        eprintln!("Error: profit-verify channel closed: {e}");
                    }
                }
                UiAction::ScreenCraftProfit {
                    candidate_raw,
                    live_price,
                    sell_threshold_ex,
                    generation,
                } => {
                    if rt.gens.summary_profit.is_current(generation)
                        && let Err(e) = craft_tx.send(CraftJob::ProfitScreen {
                            generation,
                            candidate_raw,
                            live_price,
                            sell_threshold_ex,
                        })
                    {
                        eprintln!("Error: craft-worker channel closed on ScreenCraftProfit: {e}");
                    }
                }
                UiAction::SolveCraftPlan {
                    candidate_raw,
                    slot,
                    targets,
                    mode,
                    budget_ex,
                    generation,
                } => {
                    if rt.gens.craft_plan.is_current(generation)
                        && let Err(e) = craft_tx.send(CraftJob::SolvePlan {
                            generation,
                            candidate_raw,
                            slot,
                            targets,
                            mode,
                            budget_ex,
                        })
                    {
                        eprintln!("Error: craft-worker channel closed on SolveCraftPlan: {e}");
                        if rt.gens.craft_plan.is_current(generation) {
                            rt.ui.send(UiEvent::CraftPlanError {
                                generation,
                                message: "Craft planner unavailable. Restart overlay."
                                    .to_string(),
                            });
                        }
                    }
                }
                UiAction::EvalVirtualBenchPob {
                    virtual_raw,
                    slot,
                    generation,
                } => {
                    if rt.gens.bench_pob.is_current(generation)
                        && let Err(e) = craft_tx.send(CraftJob::EvalBenchPob {
                            generation,
                            virtual_raw,
                            slot,
                        })
                    {
                        eprintln!("Error: craft-worker channel closed on EvalVirtualBenchPob: {e}");
                        if rt.gens.bench_pob.is_current(generation) {
                            rt.ui.send(UiEvent::BenchPobDeltaReady {
                                generation,
                                dps_pct: 0.0,
                                ehp_pct: 0.0,
                                max_hit_delta: 0.0,
                                summary: "Virtual PoB worker unavailable.".to_string(),
                            });
                        }
                    }
                }
                UiAction::OpenCraftBuySearch {
                    item_type,
                    base_name,
                    min_ilvl,
                    targets,
                } => {
                    let league = {
                        let mut eng = lock_engine(&engine);
                        resolve_active_league(&mut eng, Some(price_svc.as_ref()), &rt)
                    };
                    let eff_league = price_svc.effective_league(&league);
                    let base_opt = (!base_name.trim().is_empty()).then_some(base_name.as_str());
                    match crate::craft::build_craft_target_trade_query(
                        &item_type,
                        base_opt,
                        min_ilvl,
                        &targets,
                        &eff_league,
                    ) {
                        Ok((_, url)) => {
                            if is_safe_open_url(&url) {
                                open_safe_url_detached(&url, &rt.ui);
                                rt.ui.send(UiEvent::StatusToast {
                                    message: "✓ Opened Trade2 Buy-Similar search".to_string(),
                                    is_err: false,
                                });
                            } else {
                                eprintln!("Refusing to open non-allowlisted craft buy URL: {url}");
                                rt.ui.send(UiEvent::StatusToast {
                                    message: "Blocked unsafe Trade2 URL.".to_string(),
                                    is_err: true,
                                });
                            }
                        }
                        Err(e) => {
                            rt.ui.send(UiEvent::StatusToast {
                                message: e.to_string(),
                                is_err: true,
                            });
                        }
                    }
                }
                UiAction::UpdateWallet {
                    mode,
                    valuation,
                    budget_ex,
                } => {
                    let (league, build_path) = {
                        let mut eng = lock_engine(&engine);
                        (
                            resolve_active_league(&mut eng, Some(price_svc.as_ref()), &rt),
                            eng.active_build_path(),
                        )
                    };
                    let snap = {
                        let mut w = wallet.lock().unwrap_or_else(|e| e.into_inner());
                        ensure_wallet_loaded(&mut w, &league, &price_svc, build_path.as_deref());
                        w.state.mode = mode;
                        w.state.valuation = valuation;
                        w.state.budget_ex = budget_ex.filter(|b| b.is_finite() && *b > 0.0);
                        w.state.updated_epoch = SystemTime::now()
                            .duration_since(UNIX_EPOCH)
                            .map(|d| d.as_secs())
                            .unwrap_or(0);
                        if let Err(e) = w.state.save() {
                            eprintln!("Warning: failed saving crafting wallet: {e}");
                        }
                        w.state.clone()
                    };
                    rt.ui.send(UiEvent::WalletUpdated {
                        wallet: Box::new(snap),
                        refresh_craft: true,
                    });
                }
                UiAction::AdjustWalletStack { name, delta } => {
                    let (league, build_path) = {
                        let mut eng = lock_engine(&engine);
                        (
                            resolve_active_league(&mut eng, Some(price_svc.as_ref()), &rt),
                            eng.active_build_path(),
                        )
                    };
                    let snap = {
                        let mut w = wallet.lock().unwrap_or_else(|e| e.into_inner());
                        ensure_wallet_loaded(&mut w, &league, &price_svc, build_path.as_deref());
                        w.state.add_to_stack(&name, delta);
                        if let Err(e) = w.state.save() {
                            eprintln!("Warning: failed saving crafting wallet: {e}");
                        }
                        w.state.clone()
                    };
                    rt.ui.send(UiEvent::WalletUpdated {
                        wallet: Box::new(snap),
                        refresh_craft: true,
                    });
                }
                UiAction::RequestBuildDoctor { generation } => {
                    if rt.gens.doctor.is_current(generation)
                        && let Err(e) = doctor_tx.send(generation)
                    {
                        eprintln!("Error: doctor-worker channel closed: {e}");
                        if rt.gens.doctor.is_current(generation) {
                            rt.ui.send(UiEvent::BuildDoctorError {
                                generation,
                                message: "Build Doctor worker unavailable. Restart overlay."
                                    .to_string(),
                            });
                        }
                    }
                }
                UiAction::CopyPriceText(text) => {
                    if let Err(err) = copy_text_to_wayland_clipboard(&text) {
                        eprintln!("Warning: {err}");
                        rt.ui.send(UiEvent::StatusToast {
                            message: err.to_string(),
                            is_err: true,
                        });
                    }
                }
                UiAction::CopyRegexText(text) => {
                    if let Err(err) = copy_text_to_wayland_clipboard(&text) {
                        eprintln!("Warning: {err}");
                        rt.ui.send(UiEvent::StatusToast {
                            message: err.to_string(),
                            is_err: true,
                        });
                    }
                }
                UiAction::ResetMapSession => {
                    let (league, client_log, char_name) = {
                        let mut eng = lock_engine(&engine);
                        (
                            resolve_active_league(&mut eng, Some(price_svc.as_ref()), &rt),
                            eng.config.resolve_client_log(),
                            eng.active_character_name(),
                        )
                    };
                    let now = now_epoch_secs();
                    let (snap, log_configured) = {
                        let mut ms = map_session.lock().unwrap_or_else(|e| e.into_inner());
                        ensure_map_session_loaded(
                            &mut ms,
                            &league,
                            &price_svc,
                            client_log.as_deref(),
                        );
                        ms.tracker.set_character_name(char_name);
                        ms.log_configured = client_log.is_some();
                        ms.tracker.reset();
                        if let Err(e) = ms.tracker.save() {
                            eprintln!("Warning: failed saving reset map session: {e}");
                        }
                        (ms.tracker.snapshot(now), ms.log_configured)
                    };
                    rt.ui.send(UiEvent::MapSessionUpdate {
                        snapshot: Box::new(snap),
                        log_configured,
                    });
                    rt.ui.send(UiEvent::StatusToast {
                        message: "✓ Map session reset".to_string(),
                        is_err: false,
                    });
                }
                UiAction::RequestMapSession => {
                    let (league, client_log, char_name, char_level, arch_rep, danger_mods) = {
                        let mut eng = lock_engine(&engine);
                        (
                            resolve_active_league(&mut eng, Some(price_svc.as_ref()), &rt),
                            eng.config.resolve_client_log(),
                            eng.active_character_name(),
                            eng.character_level(),
                            eng.current_archetype_report(),
                            eng.config.waystone.danger_mods.clone(),
                        )
                    };
                    let now = now_epoch_secs();
                    let (snap, log_configured) = {
                        let mut ms = map_session.lock().unwrap_or_else(|e| e.into_inner());
                        ensure_map_session_loaded(
                            &mut ms,
                            &league,
                            &price_svc,
                            client_log.as_deref(),
                        );
                        ms.tracker.set_character_name(char_name);
                        ms.log_configured = client_log.is_some();
                        let events = client_log
                            .as_deref()
                            .map_or(0, |p| ms.tracker.poll_client_log(p));
                        let ticked_changed = ms.tracker.tick(now);
                        if (events > 0 || ticked_changed)
                            && let Err(e) = ms.tracker.save()
                        {
                            eprintln!("Warning: failed saving map session: {e}");
                        }
                        (ms.tracker.snapshot(now), ms.log_configured)
                    };
                    let ctx = build_regex_context_from_parts(
                        &last_base_stats,
                        char_level,
                        arch_rep,
                        &danger_mods,
                    );
                    rt.ui.send(UiEvent::BuildRegexContextReady(Box::new(ctx)));
                    rt.ui.send(UiEvent::MapSessionUpdate {
                        snapshot: Box::new(snap),
                        log_configured,
                    });
                }
                UiAction::OpenUrl(url) => {
                    if is_safe_open_url(&url) {
                        open_safe_url_detached(&url, &rt.ui);
                    } else {
                        eprintln!("Refusing to open non-allowlisted URL: {url}");
                    }
                }
            }
            }));
            if let Err(payload) = act_run {
                let msg = panic_payload_message(payload.as_ref());
                eprintln!("Error: ui-action worker panicked: {msg}");
                rt.ui.send(UiEvent::StatusToast {
                    message: format!("Overlay action failed: {msg}"),
                    is_err: true,
                });
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_poller_state_key_detects_rate_log_configured_and_league_changes_while_idle() {
        let now = 1_750_000_000;
        let mut ms = DaemonMapSession::default();
        ms.tracker.league = "Standard".to_string();
        ms.tracker.divine_exalt_rate = 100.0;
        ms.log_configured = false;

        let mut key = MapPollerStateKey::from_session(&ms, now);
        assert!(!key.in_map);
        assert!(key.matches(&ms, now));

        // Economy divine/exalt rate refresh while idle in Hideout triggers broadcast.
        ms.tracker.set_divine_exalt_rate(142.5);
        assert!(!key.matches(&ms, now));
        key = MapPollerStateKey::from_session(&ms, now);
        assert!(key.matches(&ms, now));

        // Client.txt appearing / being configured while idle triggers broadcast.
        ms.log_configured = true;
        assert!(!key.matches(&ms, now));
        key = MapPollerStateKey::from_session(&ms, now);
        assert!(key.matches(&ms, now));

        // League switch while idle triggers broadcast.
        ms.tracker.league = "Dawn of the Hunt".to_string();
        assert!(!key.matches(&ms, now));
        key = MapPollerStateKey::from_session(&ms, now);
        assert!(key.matches(&ms, now));
    }

    #[test]
    fn summary_profit_prescan_rejects_uncraftable_and_low_ilvl_items() {
        let craftable_rare = "Item Class: Rings\nRarity: Rare\nDoom Band\nRuby Ring\n--------\nItem Level: 78\n--------\n+40 to Maximum Life\n";
        assert!(summary_profit_prescan_eligible(craftable_rare));

        let low_ilvl = "Item Class: Rings\nRarity: Rare\nDoom Band\nRuby Ring\n--------\nItem Level: 64\n--------\n+40 to Maximum Life\n";
        assert!(!summary_profit_prescan_eligible(low_ilvl));

        let unique_item =
            "Item Class: Rings\nRarity: Unique\nHeadhunter\nHeavy Belt\n--------\nItem Level: 82\n";
        assert!(!summary_profit_prescan_eligible(unique_item));

        for lock in ["Corrupted", "Mirrored", "Sanctified", "Unidentified"] {
            let locked = format!(
                "Item Class: Rings\nRarity: Rare\nDoom Band\nRuby Ring\n--------\nItem Level: 82\n--------\n{lock}\n"
            );
            assert!(
                !summary_profit_prescan_eligible(&locked),
                "prescan must reject {lock}"
            );
        }
    }

    #[test]
    fn valuable_drop_ex_rejects_all_offline_sources_and_scales_stacks() {
        let mut est = PriceEstimate {
            ok: true,
            loading: false,
            source: crate::types::PriceSource::OfflineModel,
            fair_ex: 50.0,
            stack_size: Some(1),
            ..Default::default()
        };
        assert_eq!(valuable_drop_ex(&est), None);

        est.source = crate::types::PriceSource::LegacyV3Offline;
        assert_eq!(valuable_drop_ex(&est), None);

        est.source = crate::types::PriceSource::Trade2Comps;
        assert_eq!(valuable_drop_ex(&est), Some(50.0));

        est.fair_ex = 0.5;
        est.stack_size = Some(4);
        assert_eq!(valuable_drop_ex(&est), Some(2.0));

        est.stack_size = Some(1);
        assert_eq!(valuable_drop_ex(&est), None);
    }
}
