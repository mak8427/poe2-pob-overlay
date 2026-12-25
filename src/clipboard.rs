use crate::daemon::{
    attach_sell_policy, default_price_options, reload_config_and_notify_ui, resolve_active_league,
    resolve_league_with_hint, spawn_background_guide_fetch,
};
use crate::pob::{self, PobEngine, is_poe_item, parse_item_header};
use crate::price::PriceService;
use crate::types::{ComparisonResult, ItemMeta, PriceQueryOptions};
use crate::workers::{
    DaemonMapSession, DaemonWallet, PriceDispatcher, attach_base_craft_hint, ensure_wallet_loaded,
    record_session_drop_if_valuable,
};
use crate::{
    CLIPBOARD_CHILD, MAX_CLIPBOARD_BYTES, SHUTDOWN_REQUESTED, UiEvent, dispatch_ui, lock_engine,
    worker_stack_small,
};
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub(crate) const MAX_CLIPBOARD_COPY_BYTES: usize = 64 * 1024;

pub(crate) fn copy_text_to_wayland_clipboard(text: &str) -> Result<(), String> {
    if text.len() > MAX_CLIPBOARD_COPY_BYTES {
        return Err(format!(
            "clipboard payload too large ({} bytes, max {MAX_CLIPBOARD_COPY_BYTES})",
            text.len()
        ));
    }
    let payload = text.as_bytes().to_vec();
    let child = Command::new("wl-copy")
        .args(["--type", "text/plain"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("wl-copy failed: {e}"))?;
    let child_slot = Arc::new(Mutex::new(Some(child)));
    let child_bg = Arc::clone(&child_slot);
    let spawned = thread::Builder::new()
        .name("wl-copy-reaper".to_string())
        .stack_size(worker_stack_small())
        .spawn(move || {
            let taken = child_bg.lock().ok().and_then(|mut g| g.take());
            if let Some(mut c) = taken {
                if let Some(mut stdin) = c.stdin.take() {
                    if let Err(e) = stdin.write_all(&payload) {
                        eprintln!("Warning: wl-copy write failed: {e}");
                    }
                    drop(stdin);
                }
                let _ = c.wait();
            }
        });
    if let Err(e) = spawned {
        if let Some(mut c) = child_slot.lock().ok().and_then(|mut g| g.take()) {
            let _ = c.kill();
            let _ = c.wait();
        }
        return Err(format!("wl-copy helper thread failed: {e}"));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn process_clipboard_text(
    raw: &str,
    last_text: &mut String,
    last_time: &mut Option<Instant>,
    engine: &Arc<Mutex<PobEngine>>,
    price_svc: &Arc<PriceService>,
    craft_svc: &Arc<Mutex<crate::craft::CraftService>>,
    wallet: &Arc<Mutex<DaemonWallet>>,
    map_session: &Arc<Mutex<DaemonMapSession>>,
    last_base_stats: &Arc<Mutex<std::collections::HashMap<String, f64>>>,
    price_dispatcher: &PriceDispatcher,
) {
    let is_gear = is_poe_item(raw);
    let is_tab_rel = crate::maps::is_tablet_or_relic(raw);
    if !is_gear && !is_tab_rel && !PriceService::is_priceable_clipboard(raw) {
        return;
    }

    let now = Instant::now();
    let is_dup = raw == last_text.as_str()
        && last_time.is_some_and(|t| now.duration_since(t) < Duration::from_millis(500));
    if is_dup {
        return;
    }
    *last_text = raw.to_string();
    *last_time = Some(now);

    if is_gear {
        let (mut res, price_cfg, league, pending_guide) = {
            let mut eng = lock_engine(engine);
            reload_config_and_notify_ui(&mut eng, Some(price_svc.as_ref()));
            let res = eng.compare(raw);
            let price_cfg = eng.config.price.clone();
            let league = if !res.character.last_league.trim().is_empty() {
                resolve_league_with_hint(&price_cfg, &res.character.last_league)
            } else {
                resolve_active_league(&mut eng, Some(price_svc.as_ref()))
            };
            let pending_guide = eng.pending_remote_guide_source();
            (res, price_cfg, league, pending_guide)
        };
        if !res.base_stats.is_empty() {
            *last_base_stats.lock().unwrap_or_else(|e| e.into_inner()) = res.base_stats.clone();
        }
        if let Some(src) = pending_guide {
            spawn_background_guide_fetch(engine.clone(), src, false);
        }
        attach_base_craft_hint(&mut res, raw, craft_svc);

        let mut pending_price_job: Option<(u64, String, String, PriceQueryOptions, u64)> = None;
        if price_cfg.enabled {
            attach_sell_policy(&mut res, price_svc, &price_cfg, &league);

            if let Some(est) = price_svc.try_instant_economy_price(raw, &league) {
                price_dispatcher.cancel_pending();
                record_session_drop_if_valuable(map_session, price_svc, &league, raw, &est, None);
                res.price = Some(est);
            } else if res.waystone.is_none() {
                let default_opts = default_price_options(&price_cfg);
                if let Some(cached) = price_svc.try_cached_live_price(raw, &league, &default_opts) {
                    price_dispatcher.cancel_pending();
                    record_session_drop_if_valuable(
                        map_session,
                        price_svc,
                        &league,
                        raw,
                        &cached,
                        None,
                    );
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
                            league,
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
        // Dispatch Show strictly BEFORE enqueuing the worker job so even 0 ms debounce or
        // <10 µs cache hits can NEVER deliver PriceUpdate/PriceCancelled ahead of Show.
        dispatch_ui(UiEvent::Show {
            result: Box::new(res),
            price_gen,
        });
        if let Some((req_gen, candidate_raw, job_league, opts, debounce_ms)) = pending_price_job {
            price_dispatcher.enqueue_reserved(req_gen, candidate_raw, job_league, opts, debounce_ms);
        }
    } else {
        let t0 = Instant::now();
        let (price_cfg, league, build_path, sync_info, build_name, archetype_report, pending_guide) = {
            let mut eng = lock_engine(engine);
            reload_config_and_notify_ui(&mut eng, Some(price_svc.as_ref()));
            let price_cfg = eng.config.price.clone();
            let league = resolve_active_league(&mut eng, Some(price_svc.as_ref()));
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
            spawn_background_guide_fetch(engine.clone(), src, false);
        }

        let instant_est = if price_cfg.enabled {
            price_svc.try_instant_economy_price(raw, &league)
        } else {
            None
        };

        // Precursor Tablet / Trial of the Sekhemas Relic Scanner (<0.02 ms)
        if is_tab_rel {
            let eff_league = price_svc.effective_league(&league);
            let econ = price_svc.cached_snapshot(&eff_league);
            if let Some(tr_report) = crate::maps::evaluate_tablet_or_relic(raw, econ.as_deref()) {
                price_dispatcher.cancel_pending();
                if let Some(ref est) = instant_est {
                    record_session_drop_if_valuable(
                        map_session,
                        price_svc,
                        &league,
                        raw,
                        est,
                        None,
                    );
                }
                dispatch_ui(UiEvent::TabletRelicScanned {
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
                    rarity: header.rarity.clone(),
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
                dispatch_ui(UiEvent::Show {
                    result: Box::new(res),
                    price_gen: None,
                });
                return;
            }
        }

        // Passive zero-toggle Ctrl+C wallet capture (< 0.05 ms, crafting currencies only).
        // Dispatch WalletUpdated whenever the wallet loaded for the first time OR changed;
        // pass `refresh_craft: false` when about to replace the HUD with a `price_only` Show.
        let wallet_update = {
            let mut w = wallet.lock().unwrap_or_else(|e| e.into_inner());
            let newly_loaded =
                ensure_wallet_loaded(&mut w, &league, price_svc, build_path.as_deref());
            let captured = w.state.capture_from_clipboard(raw).is_some();
            if captured
                && let Err(e) = w.state.save()
            {
                eprintln!("Warning: failed saving crafting wallet: {e}");
            }
            if captured || newly_loaded {
                Some(w.state.clone())
            } else {
                None
            }
        };
        if let Some(wallet_snap) = wallet_update {
            dispatch_ui(UiEvent::WalletUpdated {
                wallet: Box::new(wallet_snap),
                refresh_craft: instant_est.is_none(),
            });
        }

        if let Some(est) = instant_est {
            price_dispatcher.cancel_pending();
            record_session_drop_if_valuable(map_session, price_svc, &league, raw, &est, None);
            let header = parse_item_header(raw);
            let item_meta = ItemMeta {
                item_name: header.name.clone(),
                base_name: if header.base.is_empty() {
                    header.name.clone()
                } else {
                    header.base.clone()
                },
                item_type: header.item_class.clone(),
                rarity: header.rarity.clone(),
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
            dispatch_ui(UiEvent::Show {
                result: Box::new(res),
                price_gen: None,
            });
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_clipboard_watcher(
    engine: Arc<Mutex<PobEngine>>,
    price_svc: Arc<PriceService>,
    craft_svc: Arc<Mutex<crate::craft::CraftService>>,
    wallet: Arc<Mutex<DaemonWallet>>,
    map_session: Arc<Mutex<DaemonMapSession>>,
    last_base_stats: Arc<Mutex<std::collections::HashMap<String, f64>>>,
    price_dispatcher: PriceDispatcher,
) {
    let _ = thread::Builder::new()
        .name("clipboard-watcher".to_string())
        .stack_size(worker_stack_small())
        .spawn(move || {
        let mut last_text = String::new();
        let mut last_time: Option<Instant> = None;
        let mut warned_spawn = false;

        loop {
            if SHUTDOWN_REQUESTED.load(Ordering::Acquire) {
                break;
            }
            let child = Command::new("wl-paste")
                .args([
                    "--type",
                    "text/plain",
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
                    thread::sleep(Duration::from_secs(2));
                    continue;
                }
            };

            let stdout_opt = proc.stdout.take();
            {
                let slot = CLIPBOARD_CHILD.get_or_init(|| Mutex::new(None));
                let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
                if SHUTDOWN_REQUESTED.load(Ordering::Acquire) {
                    let _ = proc.kill();
                    let _ = proc.wait();
                    break;
                }
                *guard = Some(proc);
            }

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
                                        let raw = String::from_utf8_lossy(&buf).to_string();
                                        buf.clear();
                                        if buf.capacity() > 65536 {
                                            buf.shrink_to(8192);
                                        }
                                        process_clipboard_text(
                                            &raw,
                                            &mut last_text,
                                            &mut last_time,
                                            &engine,
                                            &price_svc,
                                            &craft_svc,
                                            &wallet,
                                            &map_session,
                                            &last_base_stats,
                                            &price_dispatcher,
                                        );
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
                        Err(_) => break,
                    }
                }
            }
            if let Some(mut proc) = CLIPBOARD_CHILD
                .get_or_init(|| Mutex::new(None))
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                let _ = proc.kill();
                let _ = proc.wait();
            }
            if SHUTDOWN_REQUESTED.load(Ordering::Acquire) {
                break;
            }
            thread::sleep(Duration::from_secs(1));
        }
    });
}
