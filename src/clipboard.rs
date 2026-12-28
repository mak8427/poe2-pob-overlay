use crate::daemon::{
    attach_sell_policy, default_price_options, reload_config_and_notify_ui,
    resolve_active_league_no_reload, resolve_league_with_hint, spawn_background_guide_fetch,
    sync_shared_economy_into,
};
use crate::pob::{self, PobEngine, is_poe_item, parse_item_header};
use crate::price::PriceService;
use crate::runtime::{DaemonRuntime, Generation, PriceTag, ShutdownSignal};
use crate::types::{ComparisonResult, ItemMeta, PriceQueryOptions};
use crate::workers::{
    DaemonCraftState, DaemonMapSession, DaemonWallet, PriceDispatcher, attach_base_craft_hint,
    ensure_wallet_loaded, panic_payload_message, record_session_drop_ex, valuable_drop_ex,
};
use crate::{MAX_CLIPBOARD_BYTES, UiEvent, worker_stack_medium, worker_stack_small};
use std::fmt;
use std::io::{ErrorKind, Read, Write};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub(crate) const MAX_CLIPBOARD_COPY_BYTES: usize = 64 * 1024;

/// Structured error type for Wayland clipboard read/write helpers (`wl-copy` / `wl-paste`).
#[derive(Debug)]
pub(crate) enum ClipboardError {
    PayloadTooLarge {
        bytes: usize,
        max: usize,
    },
    Spawn {
        tool: &'static str,
        source: std::io::Error,
    },
    Io {
        tool: &'static str,
        source: std::io::Error,
    },
    NonZeroExit {
        tool: &'static str,
        status: ExitStatus,
    },
    TimedOut {
        tool: &'static str,
    },
    Interrupted,
    EmptyOrUnsupported,
}

impl fmt::Display for ClipboardError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PayloadTooLarge { bytes, max } => {
                write!(f, "clipboard payload too large ({bytes} bytes, max {max})")
            }
            Self::Spawn { tool, source } if *tool == "wl-paste" => write!(
                f,
                "Could not read clipboard via {tool} ({source}) — paste directly into the text box and press Enter."
            ),
            Self::Spawn { tool, source } => write!(f, "{tool} failed: {source}"),
            Self::Io { tool, source } => write!(f, "{tool} I/O failed: {source}"),
            Self::NonZeroExit { tool, status } => write!(f, "{tool} exited with {status}"),
            Self::TimedOut { tool } => write!(f, "{tool} timed out"),
            Self::Interrupted => f.write_str("wl-copy interrupted"),
            Self::EmptyOrUnsupported => f.write_str(
                "Clipboard is empty — copy a Maxroll/pobb.in/poe.ninja link, PoB code, or .xml/.build path first.",
            ),
        }
    }
}

impl std::error::Error for ClipboardError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Spawn { source, .. } | Self::Io { source, .. } => Some(source),
            Self::PayloadTooLarge { .. }
            | Self::NonZeroExit { .. }
            | Self::TimedOut { .. }
            | Self::Interrupted
            | Self::EmptyOrUnsupported => None,
        }
    }
}

pub(crate) fn copy_text_to_wayland_clipboard(text: &str) -> Result<(), ClipboardError> {
    if text.len() > MAX_CLIPBOARD_COPY_BYTES {
        return Err(ClipboardError::PayloadTooLarge {
            bytes: text.len(),
            max: MAX_CLIPBOARD_COPY_BYTES,
        });
    }
    let payload = text.as_bytes().to_vec();
    let mut child = Command::new("wl-copy")
        .args(["--type", "text/plain"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|source| ClipboardError::Spawn {
            tool: "wl-copy",
            source,
        })?;
    let mut stdin_opt = child.stdin.take();
    let child_slot = Arc::new(Mutex::new(Some(child)));
    let child_bg = Arc::clone(&child_slot);
    let (done_tx, done_rx) = mpsc::channel::<Result<(), ClipboardError>>();
    let spawned = thread::Builder::new()
        .name("wl-copy-reaper".to_string())
        .stack_size(worker_stack_small())
        .spawn(move || {
            if let Some(mut stdin) = stdin_opt.take() {
                if let Err(source) = stdin.write_all(&payload) {
                    if let Some(mut c) = child_bg.lock().ok().and_then(|mut g| g.take()) {
                        let _ = c.kill();
                        let _ = c.wait();
                    }
                    let _ = done_tx.send(Err(ClipboardError::Io {
                        tool: "wl-copy",
                        source,
                    }));
                    return;
                }
                drop(stdin);
            }
            let deadline = Instant::now() + Duration::from_secs(2);
            const POLL_BACKOFF_MS: [u64; 5] = [2, 4, 8, 15, 20];
            let mut poll_idx = 0usize;
            loop {
                let status_res = {
                    let mut guard = child_bg.lock().unwrap_or_else(|e| e.into_inner());
                    let Some(c) = guard.as_mut() else {
                        let _ = done_tx.send(Err(ClipboardError::Interrupted));
                        return;
                    };
                    c.try_wait()
                };
                match status_res {
                    Ok(Some(status)) => {
                        let _ = child_bg.lock().ok().and_then(|mut g| g.take());
                        if status.success() {
                            let _ = done_tx.send(Ok(()));
                        } else {
                            let _ = done_tx.send(Err(ClipboardError::NonZeroExit {
                                tool: "wl-copy",
                                status,
                            }));
                        }
                        return;
                    }
                    Ok(None) => {
                        if Instant::now() >= deadline {
                            if let Some(mut c) = child_bg.lock().ok().and_then(|mut g| g.take()) {
                                let _ = c.kill();
                                let _ = c.wait();
                            }
                            let _ = done_tx.send(Err(ClipboardError::TimedOut { tool: "wl-copy" }));
                            return;
                        }
                        let sleep_ms = POLL_BACKOFF_MS[poll_idx.min(POLL_BACKOFF_MS.len() - 1)];
                        poll_idx = poll_idx.saturating_add(1);
                        thread::sleep(Duration::from_millis(sleep_ms));
                    }
                    Err(source) => {
                        if let Some(mut c) = child_bg.lock().ok().and_then(|mut g| g.take()) {
                            let _ = c.kill();
                            let _ = c.wait();
                        }
                        let _ = done_tx.send(Err(ClipboardError::Io {
                            tool: "wl-copy",
                            source,
                        }));
                        return;
                    }
                }
            }
        });
    if let Err(source) = spawned {
        if let Some(mut c) = child_slot.lock().ok().and_then(|mut g| g.take()) {
            let _ = c.kill();
            let _ = c.wait();
        }
        return Err(ClipboardError::Spawn {
            tool: "wl-copy helper thread",
            source,
        });
    }
    match done_rx.recv_timeout(Duration::from_millis(2500)) {
        Ok(res) => res,
        Err(_) => {
            if let Some(mut c) = child_slot.lock().ok().and_then(|mut g| g.take()) {
                let _ = c.kill();
                let _ = c.wait();
            }
            Err(ClipboardError::TimedOut { tool: "wl-copy" })
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClipboardItemKind {
    TabletOrRelic,
    Gear,
    PriceableOnly,
}

fn classify_clipboard_text(raw: &str) -> Option<ClipboardItemKind> {
    if crate::maps::is_tablet_or_relic(raw) {
        Some(ClipboardItemKind::TabletOrRelic)
    } else if is_poe_item(raw) {
        Some(ClipboardItemKind::Gear)
    } else if PriceService::is_priceable_clipboard(raw) {
        Some(ClipboardItemKind::PriceableOnly)
    } else {
        None
    }
}

#[allow(clippy::too_many_arguments)]
fn process_clipboard_text(
    raw: &str,
    kind: ClipboardItemKind,
    last_text: &mut String,
    last_time: &mut Option<Instant>,
    engine: &Arc<Mutex<PobEngine>>,
    price_svc: &Arc<PriceService>,
    craft_svc: &Arc<Mutex<DaemonCraftState>>,
    wallet: &Arc<Mutex<DaemonWallet>>,
    map_session: &Arc<Mutex<DaemonMapSession>>,
    last_base_stats: &Arc<Mutex<std::collections::HashMap<String, f64>>>,
    price_dispatcher: &PriceDispatcher,
    rt: &DaemonRuntime,
) {
    let now = Instant::now();
    let is_dup = raw == last_text.as_str()
        && last_time.is_some_and(|t| now.duration_since(t) < Duration::from_millis(500));
    if is_dup {
        return;
    }
    *last_text = raw.to_string();
    *last_time = Some(now);

    // 1. Precursor Tablet / Trial of the Sekhemas Relic Scanner BEFORE `Gear` (<0.02 ms)
    if kind == ClipboardItemKind::TabletOrRelic {
        let t0 = Instant::now();
        let (price_cfg, league, sync_info, build_name, archetype_report, pending_guide) = {
            let mut eng = rt.lock_engine_foreground(engine);
            reload_config_and_notify_ui(&mut eng, Some(price_svc.as_ref()), rt);
            let price_cfg = eng.config.price.clone();
            let league = resolve_active_league_no_reload(&mut eng, Some(price_svc.as_ref()));
            let sync_info = eng.sync_info();
            let build_name = eng.active_build_name();
            let archetype_report = eng.current_archetype_report();
            let pending_guide = eng.pending_remote_guide_source();
            (
                price_cfg,
                league,
                sync_info,
                build_name,
                archetype_report,
                pending_guide,
            )
        };
        if let Some(src) = pending_guide {
            spawn_background_guide_fetch(engine.clone(), src, false, rt.clone());
        }

        let eff_league = price_svc.effective_league(&league);
        let econ = price_svc.cached_snapshot(&eff_league);
        if let Some(tr_report) = crate::maps::evaluate_tablet_or_relic(raw, econ.as_deref()) {
            let instant_est = if price_cfg.enabled {
                price_svc.try_instant_economy_price(raw, &league)
            } else {
                None
            };
            let drop_ex = instant_est.as_ref().and_then(valuable_drop_ex);
            price_dispatcher.cancel_pending();
            rt.ui.send(UiEvent::TabletRelicScanned {
                raw_text: raw.to_string(),
                report: Box::new(tr_report),
            });
            let header = parse_item_header(raw);
            let item_meta = ItemMeta {
                item_name: header.name.clone(),
                base_name: if header.base.is_empty() {
                    header.name.clone()
                } else {
                    header.base.clone()
                },
                item_type: header.item_class.clone(),
                rarity: header.rarity,
                ..Default::default()
            };
            let timestamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs_f64())
                .unwrap_or(0.0);
            let elapsed_ms = (t0.elapsed().as_secs_f64() * 10_000.0).round() / 10.0;
            let res = ComparisonResult {
                ok: true,
                timestamp,
                elapsed_ms,
                build_name,
                item_header: header,
                item_meta,
                candidate_raw: raw.to_string(),
                sync_info,
                price: instant_est,
                price_only: false,
                archetype_report,
                ..Default::default()
            };
            // Dispatch HUD Show strictly BEFORE any disk fsync in map session persistence.
            rt.ui.send(UiEvent::Show {
                result: Box::new(res),
                price_gen: None,
            });
            if let Some(total_ex) = drop_ex {
                record_session_drop_ex(
                    map_session,
                    price_svc,
                    &league,
                    raw,
                    total_ex,
                    None,
                    &rt.ui,
                );
            }
            return;
        }
    }

    // 2. Equippable PoE 2 Gear / Jewel / Waystone evaluation
    if kind == ClipboardItemKind::Gear
        || (kind == ClipboardItemKind::TabletOrRelic && is_poe_item(raw))
    {
        // Warm cached economy snapshot from disk BEFORE taking the global `PobEngine` mutex
        // so cold disk reads never stall PoB worker threads.
        let _ = price_svc.cached_snapshot("");
        let (mut res, price_cfg, league, pending_guide) = {
            let mut eng = rt.lock_engine_foreground(engine);
            reload_config_and_notify_ui(&mut eng, Some(price_svc.as_ref()), rt);
            // Always sync shared economy into PoB BEFORE eng.compare(raw)!
            let pre_league =
                resolve_league_with_hint(&eng.config.price, eng.cached_character_league());
            sync_shared_economy_into(&mut eng, price_svc.as_ref(), &pre_league);
            let res = eng.compare(raw);
            let price_cfg = eng.config.price.clone();
            let league = if !res.character.last_league.trim().is_empty() {
                let lg = resolve_league_with_hint(&price_cfg, &res.character.last_league);
                if !lg.eq_ignore_ascii_case(&pre_league) {
                    sync_shared_economy_into(&mut eng, price_svc.as_ref(), &lg);
                }
                lg
            } else {
                let lg = resolve_active_league_no_reload(&mut eng, None);
                if !lg.eq_ignore_ascii_case(&pre_league) {
                    sync_shared_economy_into(&mut eng, price_svc.as_ref(), &lg);
                }
                lg
            };
            let pending_guide = eng.pending_remote_guide_source();
            (res, price_cfg, league, pending_guide)
        };
        if !res.base_stats.is_empty() {
            let mut guard = last_base_stats.lock().unwrap_or_else(|e| e.into_inner());
            if res.reloaded_build || guard.is_empty() {
                *guard = res.base_stats.clone();
            }
        }
        if let Some(src) = pending_guide {
            spawn_background_guide_fetch(engine.clone(), src, false, rt.clone());
        }
        attach_base_craft_hint(&mut res, raw, craft_svc);

        let mut pending_price_job: Option<(
            Generation<PriceTag>,
            String,
            String,
            PriceQueryOptions,
            u64,
        )> = None;
        let mut drop_ex_after_show: Option<f64> = None;
        if price_cfg.enabled {
            attach_sell_policy(&mut res, price_svc, &price_cfg, &league);

            if let Some(est) = price_svc.try_instant_economy_price(raw, &league) {
                price_dispatcher.cancel_pending();
                drop_ex_after_show = valuable_drop_ex(&est);
                res.price = Some(est);
            } else if res.waystone.is_none() {
                let default_opts = default_price_options(&price_cfg);
                if let Some(cached) = price_svc.try_cached_live_price(raw, &league, &default_opts) {
                    price_dispatcher.cancel_pending();
                    drop_ex_after_show = valuable_drop_ex(&cached);
                    res.price = Some(cached);
                } else {
                    let mut placeholder =
                        price_svc.build_loading_placeholder(raw, &league, &default_opts);
                    let is_unidentified = raw.lines().any(|l| l.trim() == "Unidentified");
                    if price_cfg.auto_price_rares && !is_unidentified {
                        let req_gen = price_dispatcher.reserve_generation(raw);
                        res.price = Some(placeholder);
                        pending_price_job = Some((
                            req_gen,
                            raw.to_string(),
                            league.clone(),
                            default_opts,
                            price_cfg.rare_debounce_ms,
                        ));
                    } else {
                        price_dispatcher.cancel_pending();
                        placeholder.loading = false;
                        if !is_unidentified && placeholder.ok && placeholder.ange_safety.is_none() {
                            placeholder.ange_safety =
                                crate::price::compute_ange_safety(raw, &placeholder);
                        }
                        // Keep instant offline-model estimate (`ok: true`) when available;
                        // Unidentified/Uniques/non-gear already have `ok: false`.
                        res.price = Some(placeholder);
                    }
                }
            } else {
                price_dispatcher.cancel_pending();
            }
        } else {
            price_dispatcher.cancel_pending();
        }

        let price_gen = pending_price_job.as_ref().map(|(g, _, _, _, _)| *g);
        // Dispatch Show strictly BEFORE enqueuing the worker job AND strictly BEFORE any
        // map-session fsync so HUD latency stays minimal and PriceUpdate never races Show.
        rt.ui.send(UiEvent::Show {
            result: Box::new(res),
            price_gen,
        });
        if let Some((req_gen, candidate_raw, job_league, opts, debounce_ms)) = pending_price_job {
            price_dispatcher.enqueue_reserved(
                req_gen,
                candidate_raw,
                job_league,
                opts,
                debounce_ms,
            );
        }
        if let Some(total_ex) = drop_ex_after_show {
            record_session_drop_ex(map_session, price_svc, &league, raw, total_ex, None, &rt.ui);
        }
    } else {
        // 3. Currency / Exchange / Stackables / Non-equipment priceable items
        let t0 = Instant::now();
        let (price_cfg, league, build_path, sync_info, build_name, archetype_report, pending_guide) = {
            let mut eng = rt.lock_engine_foreground(engine);
            reload_config_and_notify_ui(&mut eng, Some(price_svc.as_ref()), rt);
            let price_cfg = eng.config.price.clone();
            let league = resolve_active_league_no_reload(&mut eng, Some(price_svc.as_ref()));
            let build_path = eng.active_build_path();
            let sync_info = eng.sync_info();
            let build_name = eng.active_build_name();
            let archetype_report = eng.current_archetype_report();
            let pending_guide = eng.pending_remote_guide_source();
            (
                price_cfg,
                league,
                build_path,
                sync_info,
                build_name,
                archetype_report,
                pending_guide,
            )
        };
        if let Some(src) = pending_guide {
            spawn_background_guide_fetch(engine.clone(), src, false, rt.clone());
        }

        let instant_est = if price_cfg.enabled {
            price_svc.try_instant_economy_price(raw, &league)
        } else {
            None
        };

        // Passive zero-toggle Ctrl+C wallet capture in memory first; defer fsync save until AFTER Show!
        let (wallet_update, wallet_needs_save) = {
            let mut w = wallet.lock().unwrap_or_else(|e| e.into_inner());
            let newly_loaded =
                ensure_wallet_loaded(&mut w, &league, price_svc, build_path.as_deref());
            let captured = w.state.capture_from_clipboard(raw).is_some();
            let snap = (captured || newly_loaded).then(|| w.state.clone());
            (snap, captured)
        };
        if let Some(wallet_snap) = wallet_update {
            rt.ui.send(UiEvent::WalletUpdated {
                wallet: Box::new(wallet_snap),
                refresh_craft: instant_est.is_none(),
            });
        }

        let drop_ex = instant_est.as_ref().and_then(valuable_drop_ex);

        if let Some(est) = instant_est {
            price_dispatcher.cancel_pending();
            let header = parse_item_header(raw);
            let item_meta = ItemMeta {
                item_name: header.name.clone(),
                base_name: if header.base.is_empty() {
                    header.name.clone()
                } else {
                    header.base.clone()
                },
                item_type: header.item_class.clone(),
                rarity: header.rarity,
                ..Default::default()
            };
            let is_unidentified = raw.lines().any(|l| l.trim() == "Unidentified");
            let item_demand = if !is_unidentified {
                Some(pob::archetypes::BuildArchetypeAtlas::embedded().match_clipboard_item(raw))
            } else {
                None
            };
            let timestamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs_f64())
                .unwrap_or(0.0);
            let elapsed_ms = (t0.elapsed().as_secs_f64() * 10_000.0).round() / 10.0;
            let res = ComparisonResult {
                ok: true,
                timestamp,
                elapsed_ms,
                build_name,
                item_header: header,
                item_meta,
                candidate_raw: raw.to_string(),
                sync_info,
                price: Some(est),
                price_only: true,
                archetype_report,
                item_demand,
                ..Default::default()
            };
            // Dispatch Show strictly BEFORE disk fsyncs (wallet.save / record_session_drop)!
            rt.ui.send(UiEvent::Show {
                result: Box::new(res),
                price_gen: None,
            });
        }

        if wallet_needs_save {
            save_locked_wallet(wallet);
        }
        if let Some(total_ex) = drop_ex {
            record_session_drop_ex(map_session, price_svc, &league, raw, total_ex, None, &rt.ui);
        }
    }
}

fn save_locked_wallet(wallet: &Arc<Mutex<DaemonWallet>>) {
    let w = wallet.lock().unwrap_or_else(|e| e.into_inner());
    if let Err(e) = w.state.save() {
        eprintln!("Warning: failed saving crafting wallet: {e}");
    }
}

struct ClipboardMailbox {
    slot: Mutex<(Option<(String, ClipboardItemKind)>, bool)>,
    cv: Condvar,
    shutdown: ShutdownSignal,
}

impl ClipboardMailbox {
    fn new(shutdown: ShutdownSignal) -> Self {
        Self {
            slot: Mutex::new((None, false)),
            cv: Condvar::new(),
            shutdown,
        }
    }

    fn publish_latest(&self, raw: String, kind: ClipboardItemKind) {
        let mut guard = self.slot.lock().unwrap_or_else(|e| e.into_inner());
        guard.0 = Some((raw, kind));
        self.cv.notify_one();
    }

    fn close(&self) {
        let mut guard = self.slot.lock().unwrap_or_else(|e| e.into_inner());
        guard.1 = true;
        self.cv.notify_all();
    }

    fn take_next(&self) -> Option<(String, ClipboardItemKind)> {
        let mut guard = self.slot.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(item) = guard.0.take() {
                return Some(item);
            }
            if guard.1 || self.shutdown.is_requested() {
                return None;
            }
            guard = self.cv.wait(guard).unwrap_or_else(|e| e.into_inner());
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_clipboard_watcher(
    engine: Arc<Mutex<PobEngine>>,
    price_svc: Arc<PriceService>,
    craft_svc: Arc<Mutex<DaemonCraftState>>,
    wallet: Arc<Mutex<DaemonWallet>>,
    map_session: Arc<Mutex<DaemonMapSession>>,
    last_base_stats: Arc<Mutex<std::collections::HashMap<String, f64>>>,
    price_dispatcher: PriceDispatcher,
    rt: DaemonRuntime,
) {
    let mailbox = Arc::new(ClipboardMailbox::new(rt.shutdown.clone()));
    let eval_mailbox = Arc::clone(&mailbox);
    let eval_rt = rt.clone();

    // Consumer thread: evaluates ONLY the latest clipboard item, eliminating FIFO head-of-line
    // backlog during rapid dump-tab Ctrl+C bursts!
    let _ = thread::Builder::new()
        .name("clipboard-eval".to_string())
        .stack_size(worker_stack_medium())
        .spawn(move || {
            let mut last_text = String::new();
            let mut last_time: Option<Instant> = None;
            while let Some((raw, kind)) = eval_mailbox.take_next() {
                if eval_rt.shutdown.is_requested() {
                    break;
                }
                let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    process_clipboard_text(
                        &raw,
                        kind,
                        &mut last_text,
                        &mut last_time,
                        &engine,
                        &price_svc,
                        &craft_svc,
                        &wallet,
                        &map_session,
                        &last_base_stats,
                        &price_dispatcher,
                        &eval_rt,
                    );
                }));
                if let Err(payload) = run {
                    let msg = panic_payload_message(payload.as_ref());
                    eprintln!("Error: clipboard-eval panicked: {msg}");
                    price_dispatcher.cancel_pending();
                    eval_rt.ui.send(UiEvent::StatusToast {
                        message: format!("Clipboard evaluation failed: {msg}"),
                        is_err: true,
                    });
                }
            }
        });

    // Producer thread: drains wl-paste stdout continuously and overwrites the latest-wins mailbox.
    let _ = thread::Builder::new()
        .name("clipboard-reader".to_string())
        .stack_size(worker_stack_small())
        .spawn(move || {
            let mut warned_spawn = false;
            let mut backoff_secs: u64 = 1;

            loop {
                if rt.shutdown.is_requested() {
                    break;
                }
                let spawn_started = Instant::now();
                let child = Command::new("wl-paste")
                    .args([
                        "--type",
                        "text",
                        "--watch",
                        "awk",
                        "1; END{printf \"%c\", 0}",
                    ])
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn();

                let mut proc = match child {
                    Ok(p) => {
                        warned_spawn = false;
                        p
                    }
                    Err(e) => {
                        if !warned_spawn {
                            eprintln!(
                                "Warning: failed to spawn wl-paste ({e}); clipboard watching disabled until wl-clipboard is available"
                            );
                            warned_spawn = true;
                        }
                        if rt.shutdown.wait_timeout(Duration::from_secs(backoff_secs.max(2))) {
                            break;
                        }
                        backoff_secs = (backoff_secs.saturating_mul(2)).min(30);
                        continue;
                    }
                };

                let stdout_opt = proc.stdout.take();
                if !rt.clipboard_child.replace(proc) || rt.shutdown.is_requested() {
                    rt.clipboard_child.kill_and_reap();
                    break;
                }

                let mut received_frame = false;
                if let Some(mut stdout) = stdout_opt {
                    let mut buf = Vec::<u8>::with_capacity(8192);
                    let mut chunk = [0u8; 4096];
                    let mut discarding = false;
                    loop {
                        match stdout.read(&mut chunk) {
                            Ok(0) => break,
                            Ok(n) => {
                                let mut slice = &chunk[..n];
                                while !slice.is_empty() {
                                    if discarding {
                                        if let Some(pos) = slice.iter().position(|&b| b == 0) {
                                            slice = &slice[pos + 1..];
                                            discarding = false;
                                        } else {
                                            break;
                                        }
                                        continue;
                                    }

                                    if let Some(pos) = slice.iter().position(|&b| b == 0) {
                                        if buf.len() + pos <= MAX_CLIPBOARD_BYTES {
                                            buf.extend_from_slice(&slice[..pos]);
                                            let raw = String::from_utf8_lossy(&buf).into_owned();
                                            buf.clear();
                                            if buf.capacity() > 65536 {
                                                buf.shrink_to(8192);
                                            }
                                            received_frame = true;
                                            if let Some(kind) = classify_clipboard_text(&raw) {
                                                mailbox.publish_latest(raw, kind);
                                            }
                                        } else {
                                            buf.clear();
                                            if buf.capacity() > 65536 {
                                                buf.shrink_to(8192);
                                            }
                                        }
                                        slice = &slice[pos + 1..];
                                    } else {
                                        if buf.len() + slice.len() > MAX_CLIPBOARD_BYTES {
                                            buf.clear();
                                            if buf.capacity() > 65536 {
                                                buf.shrink_to(8192);
                                            }
                                            discarding = true;
                                        } else {
                                            buf.extend_from_slice(slice);
                                        }
                                        break;
                                    }
                                }
                            }
                            Err(ref e) if e.kind() == ErrorKind::Interrupted => continue,
                            Err(_) => break,
                        }
                    }
                }
                rt.clipboard_child.kill_and_reap();
                if rt.shutdown.is_requested() {
                    break;
                }
                if received_frame || spawn_started.elapsed() >= Duration::from_secs(5) {
                    backoff_secs = 1;
                } else {
                    backoff_secs = (backoff_secs.saturating_mul(2)).min(30);
                }
                if rt.shutdown.wait_timeout(Duration::from_secs(backoff_secs)) {
                    break;
                }
            }
            mailbox.close();
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static CLIPBOARD_TEST_SEQ: AtomicU64 = AtomicU64::new(1);

    struct TempCacheEnvGuard {
        dir: PathBuf,
        prev_xdg_cache: Option<OsString>,
    }

    impl TempCacheEnvGuard {
        fn new(prefix: &str) -> Self {
            let seq = CLIPBOARD_TEST_SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "poe2_clipboard_{prefix}_{}_{}",
                std::process::id(),
                seq
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("create temp cache dir");
            let prev_xdg_cache = std::env::var_os("XDG_CACHE_HOME");
            // SAFETY: callers hold `crate::config::test_env_lock()`.
            unsafe {
                std::env::set_var("XDG_CACHE_HOME", &dir);
            }
            Self {
                dir,
                prev_xdg_cache,
            }
        }
    }

    impl Drop for TempCacheEnvGuard {
        fn drop(&mut self) {
            // SAFETY: callers hold `crate::config::test_env_lock()`.
            unsafe {
                match &self.prev_xdg_cache {
                    Some(v) => std::env::set_var("XDG_CACHE_HOME", v),
                    None => std::env::remove_var("XDG_CACHE_HOME"),
                }
            }
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn save_locked_wallet_preserves_concurrent_ui_wallet_edits_on_disk() {
        let _env_lock = crate::test_env_lock();
        let _cache = TempCacheEnvGuard::new("wallet_save");
        let league = "TestWalletRaceLeague";

        let wallet = Arc::new(Mutex::new(DaemonWallet::default()));
        {
            let mut w = wallet.lock().unwrap();
            w.state = crate::craft::WalletState::new(league);
            w.state.add_to_stack("Exalted Orb", 42);
        }

        // Simulate a concurrent `ui-action` wallet edit arriving between clipboard capture
        // and deferred post-Show persistence.
        {
            let mut w = wallet.lock().unwrap();
            w.state.budget_ex = Some(777.0);
            w.state.add_to_stack("Divine Orb", 5);
            w.state.save().expect("ui-action save");
        }

        // Deferred clipboard save re-acquires `wallet.lock()` and persists live state instead
        // of clobbering disk with a stale pre-Show clone.
        save_locked_wallet(&wallet);

        let path = crate::craft::WalletState::path_for_league(league);
        let reloaded = crate::craft::WalletState::load_from_path_for_league(&path, league)
            .expect("reload wallet from disk");
        assert_eq!(reloaded.owned_qty("Exalted Orb"), 42);
        assert_eq!(reloaded.owned_qty("Divine Orb"), 5);
        assert_eq!(reloaded.budget_ex, Some(777.0));
    }

    #[test]
    fn clipboard_error_variants_display_and_sources() {
        use std::error::Error as _;

        let too_large = ClipboardError::PayloadTooLarge {
            bytes: MAX_CLIPBOARD_COPY_BYTES + 10,
            max: MAX_CLIPBOARD_COPY_BYTES,
        };
        assert!(too_large.to_string().contains("too large"));
        assert!(too_large.source().is_none());

        let paste_spawn = ClipboardError::Spawn {
            tool: "wl-paste",
            source: std::io::Error::new(std::io::ErrorKind::NotFound, "missing"),
        };
        assert!(paste_spawn.to_string().contains("wl-paste"));
        assert!(paste_spawn.source().is_some());

        let copy_io = ClipboardError::Io {
            tool: "wl-copy",
            source: std::io::Error::new(std::io::ErrorKind::BrokenPipe, "pipe"),
        };
        assert!(copy_io.to_string().contains("wl-copy"));
        assert!(copy_io.source().is_some());

        let empty = ClipboardError::EmptyOrUnsupported;
        assert!(empty.to_string().contains("Clipboard is empty"));
        assert!(empty.source().is_none());
    }
}
