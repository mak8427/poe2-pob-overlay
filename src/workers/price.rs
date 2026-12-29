use super::maps::{DaemonMapSession, record_session_drop_ex, valuable_drop_ex};
use super::panic_payload_message;
use crate::config::{AppConfig, PriceConfig};
use crate::daemon::{
    reload_config_and_notify_ui, resolve_active_league, spawn_background_guide_fetch,
};
use crate::pob::PobEngine;
use crate::price::{PriceService, SellStrictness};
use crate::runtime::{DaemonRuntime, Generation, GenerationCounter, PriceTag, UiDispatcher};
use crate::types::{PriceEstimate, PriceQueryOptions};
use crate::{UiEvent, lock_engine, worker_stack_medium};
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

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

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_price_item(
    engine: &Arc<Mutex<PobEngine>>,
    price_svc: &PriceService,
    price_dispatcher: &PriceDispatcher,
    rt: &DaemonRuntime,
    candidate_raw: String,
    options: Option<PriceQueryOptions>,
    persist_prefs: bool,
    generation: Generation<PriceTag>,
) {
    let (league, pending_guide, opts) = {
        let mut eng = lock_engine(engine);
        let league = resolve_active_league(&mut eng, Some(price_svc), rt);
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
    price_dispatcher.enqueue_with_generation(generation, candidate_raw, league, opts, 0);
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
            let mut eng = lock_engine(engine);
            if persisted {
                reload_config_and_notify_ui(&mut eng, Some(price_svc), rt);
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

pub(super) fn handle_cycle_sell_strictness(
    engine: &Arc<Mutex<PobEngine>>,
    price_svc: &PriceService,
    rt: &DaemonRuntime,
) {
    let (next_preset, cfg_snapshot, min_ex, max_ex, league) = {
        let mut eng = lock_engine(engine);
        // Reload any external config edits BEFORE reading/mutating price settings
        let league = resolve_active_league(&mut eng, Some(price_svc), rt);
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
    let persisted_ok =
        match cfg_snapshot.persist_sell_strictness(&next_preset, None, min_ex, max_ex, None) {
            Ok(()) => true,
            Err(e) => {
                eprintln!("Warning: failed to persist sell strictness: {e}");
                false
            }
        };
    let (price_cfg, build_file, pending_guide) = {
        let mut eng = lock_engine(engine);
        if persisted_ok {
            // Refresh eng.config_mtime & propagate any concurrent external edits
            reload_config_and_notify_ui(&mut eng, Some(price_svc), rt);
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
