use crate::cli::{prepare_sock_dir, run_sync_unlocked, runtime_sock_path};
use crate::config::{PriceConfig, SyncConfig, config_path};
use crate::pob::{PobEngine, is_poe_item, parse_item_header};
use crate::price::{PriceService, SellStrictness};
use crate::runtime::{DaemonRuntime, Generation, GuideFetchTag, LazyWorkerPool, SocketGuard};
use crate::types::{ComparisonResult, GuideProgress, ItemMeta, PriceEstimate, PriceQueryOptions};
use crate::workers::{
    DaemonCraftState, PriceDispatcher, attach_base_craft_hint, panic_payload_message,
};
use crate::{
    MAX_SOCKET_CONNS, MAX_SOCKET_REQ_BYTES, UiEvent, lock_engine, sync, watch_file_stamp,
    worker_stack_medium, worker_stack_small,
};
use serde::Serialize;
use serde_json::{Value, json};
use std::fs::{self, File};
use std::io::{BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Serialize)]
struct ComparisonEnvelopeRef<'a> {
    #[serde(flatten)]
    result: &'a ComparisonResult,
    #[serde(skip_serializing_if = "Option::is_none")]
    tablet_relic: Option<&'a crate::maps::TabletRelicReport>,
}

const GUIDE_FETCH_FAILURE_COOLDOWN: Duration = Duration::from_secs(60);

/// Single-flight background remote guide fetcher: performs ALL network HTTP (`curl`) and
/// file I/O completely unlocked via `guide::fetch_guide_unlocked`, dispatches live loading &
/// actionable error status to the HUD, then briefly locks `PobEngine` only to verify `desired`
/// still matches (or `force`), call `eng.apply_fetched_guide`, and dispatch `UiEvent::GuideUpdate`.
pub(crate) fn spawn_background_guide_fetch(
    engine: Arc<Mutex<PobEngine>>,
    source: String,
    force: bool,
    rt: DaemonRuntime,
) {
    spawn_background_guide_fetch_with_item(engine, source, force, Vec::new(), String::new(), rt);
}

pub(crate) fn spawn_background_guide_fetch_with_item(
    engine: Arc<Mutex<PobEngine>>,
    source: String,
    force: bool,
    slots: Vec<String>,
    candidate_raw: String,
    rt: DaemonRuntime,
) {
    let trimmed = source.trim().to_string();
    if trimmed.is_empty() {
        return;
    }

    let Some(lease) =
        rt.guide_fetch
            .begin_background(&trimmed, force, GUIDE_FETCH_FAILURE_COOLDOWN)
    else {
        return;
    };
    let fetch_gen = lease.generation();

    rt.ui.send(UiEvent::GuideStatus {
        loading: true,
        source: Some(trimmed.clone()),
        status: Some(if force {
            "⏳ Refreshing guide…".to_string()
        } else {
            "⏳ Loading guide…".to_string()
        }),
        error: None,
        stage_manual: None,
        generation: Some(fetch_gen),
    });

    let trimmed_thread = trimmed.clone();
    let rt_thread = rt.clone();
    let spawned = thread::Builder::new()
        .name("guide-fetch".to_string())
        .stack_size(worker_stack_medium())
        .spawn(move || {
            let trimmed_panic = trimmed_thread.clone();
            let rt_panic = rt_thread.clone();
            let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                let trimmed = trimmed_thread;
                let lease = lease;
                match crate::guide::fetch_guide_unlocked(&trimmed, force) {
                    Ok(fetched) => {
                        if !lease.is_current() {
                            return;
                        }
                        let applied = {
                            let mut eng = lock_engine(&engine);
                            let desired = eng
                                .active_profile()
                                .guide_source
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(str::to_string);
                            let still_desired = desired.as_deref() == Some(trimmed.as_str());
                            if !still_desired {
                                if lease.is_current() {
                                    rt_thread.ui.send(UiEvent::GuideStatus {
                                        loading: false,
                                        source: None,
                                        status: None,
                                        error: None,
                                        stage_manual: None,
                                        generation: Some(fetch_gen),
                                    });
                                }
                                return;
                            }
                            if !lease.is_current() {
                                return;
                            }
                            if !force
                                && eng.loaded_guide_source().map(str::trim) == Some(trimmed.as_str())
                                && eng.current_guide_progress().is_some()
                            {
                                let gp = eng.current_guide_progress();
                                let stage_manual = eng.active_profile().guide_stage.is_some();
                                let refreshed =
                                    eng.mutate_and_reevaluate_cached(&candidate_raw, |_| {});
                                let matches = if !candidate_raw.is_empty() {
                                    slots
                                        .iter()
                                        .map(|s| {
                                            (s.clone(), eng.evaluate_slot_guide_match(s, &candidate_raw))
                                        })
                                        .collect()
                                } else {
                                    Vec::new()
                                };
                                Ok((gp, matches, stage_manual, refreshed))
                            } else {
                                let mut apply_err: Option<String> = None;
                                let refreshed =
                                    eng.mutate_and_reevaluate_cached(&candidate_raw, |eng| {
                                        if let Err(e) =
                                            eng.apply_fetched_guide_opts(&trimmed, fetched, !force)
                                        {
                                            apply_err = Some(e.to_string());
                                        }
                                    });
                                match apply_err {
                                    None => {
                                        rt_thread.guide_fetch.clear_failure(&trimmed);
                                        let gp = eng.current_guide_progress();
                                        let stage_manual =
                                            eng.active_profile().guide_stage.is_some();
                                        let matches = if !candidate_raw.is_empty() {
                                            slots
                                                .iter()
                                                .map(|s| {
                                                    (
                                                        s.clone(),
                                                        eng.evaluate_slot_guide_match(
                                                            s,
                                                            &candidate_raw,
                                                        ),
                                                    )
                                                })
                                                .collect()
                                        } else {
                                            Vec::new()
                                        };
                                        Ok((gp, matches, stage_manual, refreshed))
                                    }
                                    Some(err_str) => {
                                        eprintln!(
                                            "Warning: failed to apply fetched guide {trimmed}: {err_str}"
                                        );
                                        rt_thread.guide_fetch.record_failure(&trimmed);
                                        Err(err_str)
                                    }
                                }
                            }
                        };
                        if !lease.is_current() {
                            return;
                        }
                        match applied {
                            Ok((Some(gp), slot_matches, stage_manual, refreshed)) => {
                                rt_thread.ui.send(UiEvent::GuideUpdate {
                                    guide_progress: Some(gp),
                                    slot_matches,
                                    candidate_raw,
                                    stage_manual: Some(stage_manual),
                                    refreshed: refreshed.map(Box::new),
                                    generation: Some(fetch_gen),
                                });
                            }
                            Ok((None, _, _, _)) => {
                                rt_thread.ui.send(UiEvent::GuideStatus {
                                    loading: false,
                                    source: Some(trimmed),
                                    status: None,
                                    error: Some(
                                        "Guide loaded but contained no passive tree, skills, or gear."
                                            .to_string(),
                                    ),
                                    stage_manual: None,
                                    generation: Some(fetch_gen),
                                });
                            }
                            Err(err_msg) => {
                                rt_thread.ui.send(UiEvent::GuideStatus {
                                    loading: false,
                                    source: Some(trimmed),
                                    status: None,
                                    error: Some(err_msg),
                                    stage_manual: None,
                                    generation: Some(fetch_gen),
                                });
                            }
                        }
                    }
                    Err(e) => {
                        if !lease.is_current() {
                            return;
                        }
                        let still_desired = {
                            let eng = lock_engine(&engine);
                            eng.active_profile()
                                .guide_source
                                .as_deref()
                                .map(str::trim)
                                == Some(trimmed.as_str())
                        };
                        if !still_desired {
                            if lease.is_current() {
                                rt_thread.ui.send(UiEvent::GuideStatus {
                                    loading: false,
                                    source: None,
                                    status: None,
                                    error: None,
                                    stage_manual: None,
                                    generation: Some(fetch_gen),
                                });
                            }
                            return;
                        }
                        if !lease.is_current() {
                            return;
                        }
                        let err_msg = e.to_string();
                        eprintln!(
                            "Warning: background guide fetch failed for {trimmed}: {err_msg}"
                        );
                        rt_thread.guide_fetch.record_failure(&trimmed);
                        rt_thread.ui.send(UiEvent::GuideStatus {
                            loading: false,
                            source: Some(trimmed),
                            status: None,
                            error: Some(err_msg),
                            stage_manual: None,
                            generation: Some(fetch_gen),
                        });
                    }
                }
            }));
            if let Err(payload) = run {
                let msg = panic_payload_message(payload.as_ref());
                eprintln!("Error: guide-fetch panicked for {trimmed_panic}: {msg}");
                rt_panic.guide_fetch.record_failure(&trimmed_panic);
                if rt_panic.guide_fetch.is_current(fetch_gen) {
                    rt_panic.ui.send(UiEvent::GuideStatus {
                        loading: false,
                        source: Some(trimmed_panic),
                        status: None,
                        error: Some(format!("Guide loader failed: {msg}")),
                        stage_manual: None,
                        generation: Some(fetch_gen),
                    });
                }
            }
            rt_panic.maybe_trim_process_heap();
        });
    if let Err(e) = spawned {
        eprintln!("Warning: failed to spawn background guide fetch thread: {e}");
        rt.ui.send(UiEvent::GuideStatus {
            loading: false,
            source: Some(trimmed),
            status: None,
            error: Some(format!("Failed to start guide loader: {e}")),
            stage_manual: None,
            generation: Some(fetch_gen),
        });
    }
}

pub(crate) fn reload_config_and_notify_ui(
    eng: &mut PobEngine,
    price_svc: Option<&PriceService>,
    rt: &DaemonRuntime,
) -> bool {
    if !eng.config_stamp_changed() {
        return false;
    }
    let prev_ui = eng.config.ui.clone();
    let prev_src = eng.loaded_guide_source().map(str::to_string);
    let prev_stage = eng.current_guide_stage_index();
    if eng.reload_config_if_changed() {
        rt.bump_config_revision();
        rt.live_sync.publish_config(&eng.config);
        if let Some(svc) = price_svc {
            svc.update_config(&eng.config.price);
        }
        if eng.config.ui != prev_ui {
            rt.ui.send(UiEvent::ReloadUiConfig(eng.config.ui.clone()));
        }
        let new_src = eng.loaded_guide_source().map(str::to_string);
        let new_stage = eng.current_guide_stage_index();
        if new_src != prev_src || new_stage != prev_stage {
            let new_gp = eng.current_guide_progress();
            let stage_manual = eng.active_profile().guide_stage.is_some();
            rt.ui.send(UiEvent::GuideUpdate {
                guide_progress: new_gp,
                slot_matches: Vec::new(),
                candidate_raw: String::new(),
                stage_manual: Some(stage_manual),
                refreshed: None,
                generation: None,
            });
        }
        true
    } else {
        false
    }
}

/// Refreshes `eng.config` and its internal `config_mtime` after the HUD itself persists
/// `ui.pos_x`/`ui.pos_y`/`ui.scale`/`ui.anchor`, WITHOUT dispatching a redundant
/// `UiEvent::ReloadUiConfig` back to the UI (eliminating drag/resize snap-back races).
pub(crate) fn sync_engine_after_ui_self_persist(
    eng: &mut PobEngine,
    price_svc: Option<&PriceService>,
    rt: &DaemonRuntime,
) -> bool {
    if !eng.config_stamp_changed() {
        return false;
    }
    let prev_src = eng.loaded_guide_source().map(str::to_string);
    let prev_stage = eng.current_guide_stage_index();
    if eng.reload_config_if_changed() {
        rt.bump_config_revision();
        rt.live_sync.publish_config(&eng.config);
        if let Some(svc) = price_svc {
            svc.update_config(&eng.config.price);
        }
        let new_src = eng.loaded_guide_source().map(str::to_string);
        let new_stage = eng.current_guide_stage_index();
        if new_src != prev_src || new_stage != prev_stage {
            let new_gp = eng.current_guide_progress();
            let stage_manual = eng.active_profile().guide_stage.is_some();
            rt.ui.send(UiEvent::GuideUpdate {
                guide_progress: new_gp,
                slot_matches: Vec::new(),
                candidate_raw: String::new(),
                stage_manual: Some(stage_manual),
                refreshed: None,
                generation: None,
            });
        }
        true
    } else {
        false
    }
}

pub(crate) fn resolve_league_with_hint(price_cfg: &PriceConfig, char_league: &str) -> String {
    if let Some(ref l) = price_cfg.league {
        let trimmed = l.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    let trimmed = char_league.trim();
    if !trimmed.is_empty() {
        return trimmed.to_string();
    }
    String::new()
}

pub(crate) fn sync_shared_economy_into(
    eng: &mut PobEngine,
    price_svc: &PriceService,
    league: &str,
) {
    let eff = price_svc.effective_league(league);
    let eff = if eff.trim().is_empty() {
        "Standard".to_string()
    } else {
        eff
    };
    if let Some(snap) = price_svc.cached_snapshot(&eff) {
        eng.set_shared_economy(eff, snap);
    }
}

pub(crate) fn resolve_active_league_cached(
    eng: &mut PobEngine,
    price_svc: Option<&PriceService>,
    rt: &DaemonRuntime,
) -> String {
    reload_config_and_notify_ui(eng, price_svc, rt);
    let resolved = resolve_league_with_hint(&eng.config.price, eng.cached_character_league());
    if let Some(psvc) = price_svc {
        sync_shared_economy_into(eng, psvc, &resolved);
    }
    resolved
}

pub(crate) fn resolve_active_league_no_reload(
    eng: &mut PobEngine,
    price_svc: Option<&PriceService>,
) -> String {
    if let Some(ref l) = eng.config.price.league {
        let trimmed = l.trim();
        if !trimmed.is_empty() {
            let out = trimmed.to_string();
            if let Some(psvc) = price_svc {
                sync_shared_economy_into(eng, psvc, &out);
            }
            return out;
        }
    }
    let cached = eng.cached_character_league();
    let out = if !cached.is_empty() {
        resolve_league_with_hint(&eng.config.price, cached)
    } else {
        resolve_league_with_hint(&eng.config.price, eng.character_last_league())
    };
    if let Some(psvc) = price_svc {
        sync_shared_economy_into(eng, psvc, &out);
    }
    out
}

pub(crate) fn resolve_active_league(
    eng: &mut PobEngine,
    price_svc: Option<&PriceService>,
    rt: &DaemonRuntime,
) -> String {
    reload_config_and_notify_ui(eng, price_svc, rt);
    resolve_active_league_no_reload(eng, price_svc)
}

pub(crate) fn attach_sell_policy(
    res: &mut ComparisonResult,
    price_svc: &PriceService,
    price_cfg: &PriceConfig,
    league: &str,
) {
    let wealth = if !res.build_file.is_empty() {
        Some(price_svc.estimate_build_wealth(Path::new(&res.build_file), league))
    } else {
        None
    };
    let div_rate = wealth
        .as_ref()
        .map(|w| w.divine_ex_rate)
        .unwrap_or_else(|| price_svc.live_rates(league).0);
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
        Some(price_cfg),
    );
    res.sell_threshold_ex = Some(sd.threshold_ex);
    res.sell_hint = Some(crate::price::format_sell_threshold_hint(&sd, div_rate));
    res.sell_strictness = Some(if sd.is_manual {
        "custom".to_string()
    } else {
        SellStrictness::from_config(&price_cfg.sell_strictness, price_cfg.sell_strictness_mult)
            .preset_key()
            .to_string()
    });
}

pub(crate) fn default_price_options(cfg: &PriceConfig) -> PriceQueryOptions {
    PriceQueryOptions {
        same_base: cfg.same_base_default,
        instant_only: cfg.instant_only_default,
        match_corrupted: cfg.match_corrupted_default,
        min_roll_ratio: PriceConfig::clamp_min_roll_ratio(cfg.default_min_roll_ratio),
        custom_filters: None,
    }
}

pub(crate) fn is_valid_drawer_name(s: &str) -> bool {
    matches!(
        s.trim().to_ascii_lowercase().as_str(),
        "none" | "close" | "compact" | "craft" | "doctor" | "guide" | "queue" | "price" | "maps"
    )
}

fn handle_control_connection(
    mut stream: UnixStream,
    engine: Arc<Mutex<PobEngine>>,
    price_svc: Arc<PriceService>,
    craft_svc: Arc<Mutex<DaemonCraftState>>,
    last_base_stats: Arc<Mutex<std::collections::HashMap<String, f64>>>,
    price_dispatcher: PriceDispatcher,
    rt: DaemonRuntime,
) {
    let deadline = Instant::now() + Duration::from_secs(5);
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    let limit = MAX_SOCKET_REQ_BYTES as usize;
    let mut buf = Vec::with_capacity(512);
    let mut chunk = [0u8; 4096];
    loop {
        let now = Instant::now();
        if now >= deadline {
            let _ = stream.write_all(br#"{"ok":false,"error":"socket request timed out"}"#);
            return;
        }
        let _ = stream.set_read_timeout(Some(deadline.saturating_duration_since(now)));
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if buf.len() + n > limit {
                    let _ = stream.write_all(
                        br#"{"ok":false,"error":"socket request exceeds 256 KiB limit"}"#,
                    );
                    return;
                }
                buf.extend_from_slice(&chunk[..n]);
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                let _ = stream.write_all(br#"{"ok":false,"error":"socket request timed out"}"#);
                return;
            }
            Err(e) => {
                let err = serde_json::to_vec(&json!({
                    "ok": false,
                    "error": format!("socket read error: {e}")
                }))
                .unwrap_or_default();
                let _ = stream.write_all(&err);
                return;
            }
        }
    }
    let raw = match String::from_utf8(buf) {
        Ok(s) => s,
        Err(_) => {
            let _ = stream.write_all(br#"{"ok":false,"error":"invalid UTF-8 in socket request"}"#);
            return;
        }
    };
    let req: Value = match serde_json::from_str(&raw) {
        Ok(v @ Value::Object(_)) => v,
        Ok(_) => {
            let _ =
                stream.write_all(br#"{"ok":false,"error":"socket request must be a JSON object"}"#);
            return;
        }
        Err(e) => {
            let err = serde_json::to_vec(&json!({
                "ok": false,
                "error": format!("invalid JSON in socket request: {e}")
            }))
            .unwrap_or_default();
            let _ = stream.write_all(&err);
            return;
        }
    };
    let action = match req.get("action") {
        None | Some(Value::Null) => "compare",
        Some(Value::String(s)) => s.as_str(),
        Some(_) => {
            let _ = stream
                .write_all(br#"{"ok":false,"error":"invalid 'action' field: expected string"}"#);
            return;
        }
    };

    let out_bytes: Vec<u8> = match action {
        "ping" => {
            let (v, pending_guide) = {
                let mut eng = rt.lock_engine_foreground(&engine);
                reload_config_and_notify_ui(&mut eng, Some(price_svc.as_ref()), &rt);
                let v = eng.ping();
                let pending = eng.pending_remote_guide_source();
                (v, pending)
            };
            if let Some(src) = pending_guide {
                spawn_background_guide_fetch(engine.clone(), src, false, rt.clone());
            }
            serde_json::to_vec(&v).unwrap_or_default()
        }
        "hide" => {
            rt.ui.send(UiEvent::Hide);
            br#"{"ok":true}"#.to_vec()
        }
        "reload_ui" => {
            let (ui_cfg, ui_notified, pending_guide) = {
                let mut eng = lock_engine(&engine);
                let prev_ui = eng.config.ui.clone();
                let reloaded = reload_config_and_notify_ui(&mut eng, Some(price_svc.as_ref()), &rt);
                price_svc.update_config(&eng.config.price);
                (
                    eng.config.ui.clone(),
                    reloaded && eng.config.ui != prev_ui,
                    eng.pending_remote_guide_source(),
                )
            };
            if !ui_notified {
                rt.ui.send(UiEvent::ReloadUiConfig(ui_cfg));
            }
            if let Some(src) = pending_guide {
                spawn_background_guide_fetch(engine.clone(), src, false, rt.clone());
            }
            br#"{"ok":true}"#.to_vec()
        }
        "toggle_pin" => {
            rt.ui.send(UiEvent::TogglePin);
            br#"{"ok":true}"#.to_vec()
        }
        "toggle_compact" => {
            rt.ui.send(UiEvent::ToggleCompact);
            br#"{"ok":true}"#.to_vec()
        }
        "next_tab" => {
            rt.ui.send(UiEvent::NextTab);
            br#"{"ok":true}"#.to_vec()
        }
        "prev_tab" => {
            rt.ui.send(UiEvent::PrevTab);
            br#"{"ok":true}"#.to_vec()
        }
        "hist_prev" => {
            rt.ui.send(UiEvent::HistPrev);
            br#"{"ok":true}"#.to_vec()
        }
        "hist_next" => {
            rt.ui.send(UiEvent::HistNext);
            br#"{"ok":true}"#.to_vec()
        }
        "set_drawer" => {
            let drawer = req
                .get("drawer")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let sub_tab = req
                .get("sub_tab")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            if !is_valid_drawer_name(&drawer) {
                serde_json::to_vec(&json!({
                    "ok": false,
                    "error": format!("Invalid drawer '{drawer}'; expected none|close|compact|craft|doctor|guide|queue|price|maps"),
                }))
                .unwrap_or_default()
            } else {
                rt.ui.send(UiEvent::SetDrawer {
                    drawer: drawer.clone(),
                    sub_tab: sub_tab.clone(),
                });
                serde_json::to_vec(&json!({
                    "ok": true,
                    "drawer": drawer,
                    "sub_tab": sub_tab,
                }))
                .unwrap_or_default()
            }
        }
        "sync" => {
            let v = match run_sync_unlocked(&engine, Some(price_svc.as_ref()), "rpc", &rt) {
                Ok(v) => {
                    let ch = v.get("character").and_then(|x| x.as_str()).unwrap_or("");
                    let lv = v.get("level").and_then(|x| x.as_i64()).unwrap_or(0);
                    let (gp, ar) = {
                        let eng_g = lock_engine(&engine);
                        (
                            eng_g.current_guide_progress(),
                            eng_g.current_archetype_report(),
                        )
                    };
                    rt.ui.send(UiEvent::SyncDone {
                        ok: true,
                        message: format!("✓ Synced {ch} (Lv {lv}) from PoE 2"),
                        guide_progress: gp,
                        archetype_report: ar.map(Box::new),
                    });
                    v
                }
                Err(e) => {
                    let gp = lock_engine(&engine).current_guide_progress();
                    rt.ui.send(UiEvent::SyncDone {
                        ok: false,
                        message: format!("Sync error: {e}"),
                        guide_progress: gp,
                        archetype_report: None,
                    });
                    json!({ "ok": false, "error": e })
                }
            };
            serde_json::to_vec(&v).unwrap_or_default()
        }
        "equip" => {
            let item_text = req.get("item_text").and_then(|v| v.as_str()).unwrap_or("");
            let slot = req.get("slot").and_then(|v| v.as_str()).unwrap_or("");
            let (v, equip_notify) = {
                let mut eng = rt.lock_engine_foreground(&engine);
                match eng.equip_item(item_text, slot) {
                    Ok(v) => {
                        let ok = v.get("ok").and_then(|b| b.as_bool()).unwrap_or(true);
                        let notify = if ok {
                            let item_name =
                                v.get("itemName").and_then(|x| x.as_str()).unwrap_or("item");
                            Some((
                                format!("✓ Equipped {item_name} in {slot} & saved PoB XML"),
                                eng.current_archetype_report(),
                            ))
                        } else {
                            None
                        };
                        (v, notify)
                    }
                    Err(e) => (json!({ "ok": false, "error": e.to_string() }), None),
                }
            };
            if let Some((msg, arch_rep)) = equip_notify {
                rt.ui.send(UiEvent::EquipDone {
                    ok: true,
                    message: msg,
                    item_raw: item_text.to_string(),
                    slot: slot.to_string(),
                    archetype_report: arch_rep.map(Box::new),
                });
            }
            serde_json::to_vec(&v).unwrap_or_default()
        }
        "reload_guide" => {
            let force_param = req.get("force").and_then(|v| v.as_bool());

            enum ReloadPlan {
                AlreadyUpToDate(Box<Option<GuideProgress>>),
                Cleared(Generation<GuideFetchTag>),
                Fetch { desired: String, force: bool },
            }

            let plan = {
                let mut eng = lock_engine(&engine);
                let cfg_reloaded =
                    reload_config_and_notify_ui(&mut eng, Some(price_svc.as_ref()), &rt);
                let desired_src = eng
                    .active_profile()
                    .guide_source
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                let force_refresh = force_param.unwrap_or(!cfg_reloaded);

                match desired_src {
                    None => {
                        let inv_gen = rt.guide_fetch.invalidate();
                        ReloadPlan::Cleared(inv_gen)
                    }
                    Some(desired) => {
                        let already_loaded = !force_refresh
                            && eng.loaded_guide_source().map(str::trim) == Some(desired.as_str())
                            && eng.current_guide_progress().is_some();
                        if already_loaded {
                            ReloadPlan::AlreadyUpToDate(Box::new(eng.current_guide_progress()))
                        } else {
                            ReloadPlan::Fetch {
                                desired,
                                force: force_refresh,
                            }
                        }
                    }
                }
            };

            let v = match plan {
                ReloadPlan::AlreadyUpToDate(gp) => {
                    let gp = *gp;
                    let sm = lock_engine(&engine).active_profile().guide_stage.is_some();
                    if gp.is_some() {
                        rt.ui.send(UiEvent::GuideUpdate {
                            guide_progress: gp.clone(),
                            slot_matches: Vec::new(),
                            candidate_raw: String::new(),
                            stage_manual: Some(sm),
                            refreshed: None,
                            generation: None,
                        });
                    }
                    json!({ "ok": true, "guide": gp })
                }
                ReloadPlan::Cleared(inv_gen) => {
                    rt.ui.send(UiEvent::GuideUpdate {
                        guide_progress: None,
                        slot_matches: Vec::new(),
                        candidate_raw: String::new(),
                        stage_manual: Some(false),
                        refreshed: None,
                        generation: Some(inv_gen),
                    });
                    json!({ "ok": true, "guide": Value::Null })
                }
                ReloadPlan::Fetch { desired, force } => {
                    let lease = rt.guide_fetch.begin_rpc_fetch(&desired, force);
                    let fetch_gen = lease.generation();
                    rt.ui.send(UiEvent::GuideStatus {
                        loading: true,
                        source: Some(desired.clone()),
                        status: Some(if force {
                            "⏳ Refreshing guide…".to_string()
                        } else {
                            "⏳ Loading guide…".to_string()
                        }),
                        error: None,
                        stage_manual: None,
                        generation: Some(fetch_gen),
                    });
                    // Perform ALL network HTTP and file I/O completely unlocked!
                    let resp = match crate::guide::fetch_guide_unlocked(&desired, force) {
                        Ok(fetched) => {
                            if !lease.is_current() {
                                json!({
                                    "ok": false,
                                    "error": "Guide reload superseded by a newer request",
                                })
                            } else {
                                let applied = {
                                    let mut eng = lock_engine(&engine);
                                    let still_desired =
                                        eng.active_profile().guide_source.as_deref().map(str::trim)
                                            == Some(desired.as_str());
                                    if !still_desired {
                                        let gp = eng.current_guide_progress();
                                        Err((
                                            false,
                                            gp,
                                            "Guide source changed during reload".to_string(),
                                        ))
                                    } else if !lease.is_current() {
                                        let gp = eng.current_guide_progress();
                                        Err((
                                            false,
                                            gp,
                                            "Guide reload superseded by a newer request"
                                                .to_string(),
                                        ))
                                    } else {
                                        match eng
                                            .apply_fetched_guide_opts(&desired, fetched, !force)
                                        {
                                            Ok(()) => {
                                                rt.guide_fetch.clear_failure(&desired);
                                                let gp = eng.current_guide_progress();
                                                let sm = eng.active_profile().guide_stage.is_some();
                                                Ok((gp, sm))
                                            }
                                            Err(e) => {
                                                let msg = e.to_string();
                                                rt.guide_fetch.record_failure(&desired);
                                                Err((true, None, msg))
                                            }
                                        }
                                    }
                                };
                                match applied {
                                    Ok((Some(gp), sm)) => {
                                        if lease.is_current() {
                                            rt.ui.send(UiEvent::GuideUpdate {
                                                guide_progress: Some(gp.clone()),
                                                slot_matches: Vec::new(),
                                                candidate_raw: String::new(),
                                                stage_manual: Some(sm),
                                                refreshed: None,
                                                generation: Some(fetch_gen),
                                            });
                                        }
                                        json!({ "ok": true, "guide": gp })
                                    }
                                    Ok((None, _)) => {
                                        if lease.is_current() {
                                            rt.ui.send(UiEvent::GuideStatus {
                                                loading: false,
                                                source: Some(desired),
                                                status: None,
                                                error: Some(
                                                    "Guide loaded but contained no passive tree, skills, or gear."
                                                        .to_string(),
                                                ),
                                                stage_manual: None,
                                                generation: Some(fetch_gen),
                                            });
                                        }
                                        json!({ "ok": true, "guide": Value::Null })
                                    }
                                    Err((still_desired, gp, msg)) => {
                                        if lease.is_current() {
                                            if still_desired {
                                                rt.ui.send(UiEvent::GuideStatus {
                                                    loading: false,
                                                    source: Some(desired),
                                                    status: None,
                                                    error: Some(msg.clone()),
                                                    stage_manual: None,
                                                    generation: Some(fetch_gen),
                                                });
                                            } else {
                                                rt.ui.send(UiEvent::GuideStatus {
                                                    loading: false,
                                                    source: None,
                                                    status: None,
                                                    error: None,
                                                    stage_manual: None,
                                                    generation: Some(fetch_gen),
                                                });
                                            }
                                        }
                                        if gp.is_some() {
                                            json!({ "ok": false, "error": msg, "guide": gp })
                                        } else {
                                            json!({ "ok": false, "error": msg })
                                        }
                                    }
                                }
                            }
                        }
                        Err(e) => {
                            let msg = e.to_string();
                            if lease.is_current() {
                                let still_desired = {
                                    let eng = lock_engine(&engine);
                                    eng.active_profile().guide_source.as_deref().map(str::trim)
                                        == Some(desired.as_str())
                                };
                                if lease.is_current() {
                                    if still_desired {
                                        rt.guide_fetch.record_failure(&desired);
                                        rt.ui.send(UiEvent::GuideStatus {
                                            loading: false,
                                            source: Some(desired),
                                            status: None,
                                            error: Some(msg.clone()),
                                            stage_manual: None,
                                            generation: Some(fetch_gen),
                                        });
                                    } else {
                                        rt.ui.send(UiEvent::GuideStatus {
                                            loading: false,
                                            source: None,
                                            status: None,
                                            error: None,
                                            stage_manual: None,
                                            generation: Some(fetch_gen),
                                        });
                                    }
                                }
                            }
                            json!({ "ok": false, "error": msg })
                        }
                    };
                    rt.maybe_trim_process_heap();
                    resp
                }
            };
            serde_json::to_vec(&v).unwrap_or_default()
        }
        "guide" => {
            let (v, pending_guide) = {
                let mut eng = lock_engine(&engine);
                reload_config_and_notify_ui(&mut eng, Some(price_svc.as_ref()), &rt);
                let v = json!({ "ok": true, "guide": eng.current_guide_progress() });
                let pending = eng.pending_remote_guide_source();
                (v, pending)
            };
            if let Some(src) = pending_guide {
                spawn_background_guide_fetch(engine.clone(), src, false, rt.clone());
            }
            serde_json::to_vec(&v).unwrap_or_default()
        }
        "price" => {
            let item_text = req.get("item_text").and_then(|v| v.as_str()).unwrap_or("");
            if item_text.trim().is_empty() {
                br#"{"ok":false,"error":"missing item_text"}"#.to_vec()
            } else {
                let (price_cfg, league, pending_guide) = {
                    let mut eng = rt.lock_engine_foreground(&engine);
                    reload_config_and_notify_ui(&mut eng, Some(price_svc.as_ref()), &rt);
                    let cfg = eng.config.price.clone();
                    let league = req
                        .get("league")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| {
                            resolve_active_league_no_reload(&mut eng, Some(price_svc.as_ref()))
                        });
                    let pending = eng.pending_remote_guide_source();
                    (cfg, league, pending)
                };
                if let Some(src) = pending_guide {
                    spawn_background_guide_fetch(engine.clone(), src, false, rt.clone());
                }
                let explicit_options = req.get("options").is_some_and(|v| !v.is_null());
                let mut opts: PriceQueryOptions = req
                    .get("options")
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or_else(|| default_price_options(&price_cfg));
                opts.min_roll_ratio = PriceConfig::clamp_min_roll_ratio(opts.min_roll_ratio);
                let skip_economy = explicit_options
                    && is_poe_item(item_text)
                    && (opts.custom_filters.is_some()
                        || opts.same_base
                        || opts.instant_only
                        || opts.match_corrupted);
                let est = if !skip_economy {
                    price_svc
                        .try_instant_economy_price(item_text, &league)
                        .unwrap_or_else(|| price_svc.price_item_live(item_text, &league, opts))
                } else {
                    price_svc.price_item_live(item_text, &league, opts)
                };
                serde_json::to_vec(&est).unwrap_or_else(|e| {
                    serde_json::to_vec(&json!({ "ok": false, "error": e.to_string() }))
                        .unwrap_or_default()
                })
            }
        }
        "compare" => {
            let item_text = req.get("item_text").and_then(|v| v.as_str()).unwrap_or("");
            let show_ui = req.get("show_ui").and_then(|v| v.as_bool()).unwrap_or(true);
            if crate::maps::is_tablet_or_relic(item_text) {
                let (price_cfg, league, sync_info, build_name, archetype_report) = {
                    let mut eng = rt.lock_engine_foreground(&engine);
                    reload_config_and_notify_ui(&mut eng, Some(price_svc.as_ref()), &rt);
                    let cfg = eng.config.price.clone();
                    let lg = resolve_active_league_no_reload(&mut eng, Some(price_svc.as_ref()));
                    (
                        cfg,
                        lg,
                        eng.sync_info(),
                        eng.active_build_name(),
                        eng.current_archetype_report(),
                    )
                };
                let eff_league = price_svc.effective_league(&league);
                let econ = price_svc.cached_snapshot(&eff_league);
                if let Some(tr_report) =
                    crate::maps::evaluate_tablet_or_relic(item_text, econ.as_deref())
                {
                    let instant_est = if price_cfg.enabled {
                        price_svc.try_instant_economy_price(item_text, &league)
                    } else {
                        None
                    };
                    let header = parse_item_header(item_text);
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
                    let res = ComparisonResult {
                        ok: true,
                        build_name,
                        item_header: header,
                        item_meta,
                        candidate_raw: item_text.to_string(),
                        sync_info,
                        price: instant_est,
                        price_only: false,
                        archetype_report,
                        ..Default::default()
                    };
                    let envelope = ComparisonEnvelopeRef {
                        result: &res,
                        tablet_relic: Some(&tr_report),
                    };
                    let bytes = serde_json::to_vec(&envelope).unwrap_or_else(|e| {
                        serde_json::to_vec(&json!({ "ok": false, "error": e.to_string() }))
                            .unwrap_or_default()
                    });
                    if show_ui {
                        price_dispatcher.cancel_pending();
                        rt.ui.send(UiEvent::TabletRelicScanned {
                            raw_text: item_text.to_string(),
                            report: Box::new(tr_report),
                        });
                        rt.ui.send(UiEvent::Show {
                            result: Box::new(res),
                            price_gen: None,
                        });
                    }
                    bytes
                } else {
                    br#"{"ok":false,"ignored":true}"#.to_vec()
                }
            } else if !is_poe_item(item_text) {
                br#"{"ok":false,"ignored":true}"#.to_vec()
            } else {
                let (mut res, price_cfg, league, pending_guide) = {
                    let mut eng = rt.lock_engine_foreground(&engine);
                    reload_config_and_notify_ui(&mut eng, Some(price_svc.as_ref()), &rt);
                    let pre_league =
                        resolve_league_with_hint(&eng.config.price, eng.cached_character_league());
                    sync_shared_economy_into(&mut eng, price_svc.as_ref(), &pre_league);
                    let res = eng.compare(item_text);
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
                    let pending = eng.pending_remote_guide_source();
                    (res, price_cfg, league, pending)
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
                attach_base_craft_hint(&mut res, item_text, &craft_svc);
                if price_cfg.enabled {
                    attach_sell_policy(&mut res, &price_svc, &price_cfg, &league);
                    if let Some(est) = price_svc.try_instant_economy_price(item_text, &league) {
                        res.price = Some(est);
                    } else if res.waystone.is_none() {
                        let opts = default_price_options(&price_cfg);
                        if let Some(cached) =
                            price_svc.try_cached_live_price(item_text, &league, &opts)
                        {
                            res.price = Some(cached);
                        } else {
                            let mut placeholder =
                                price_svc.build_loading_placeholder(item_text, &league, &opts);
                            placeholder.loading = false;
                            res.price = Some(placeholder);
                        }
                    }
                }
                let bytes = serde_json::to_vec(&res).unwrap_or_else(|e| {
                    serde_json::to_vec(&json!({ "ok": false, "error": e.to_string() }))
                        .unwrap_or_default()
                });
                if show_ui {
                    price_dispatcher.cancel_pending();
                    rt.ui.send(UiEvent::Show {
                        result: Box::new(res),
                        price_gen: None,
                    });
                }
                bytes
            }
        }
        other => serde_json::to_vec(&json!({
            "ok": false,
            "error": format!("unknown action '{other}'"),
        }))
        .unwrap_or_default(),
    };

    let _ = stream.write_all(&out_bytes);
}

pub(crate) fn spawn_control_socket(
    engine: Arc<Mutex<PobEngine>>,
    price_svc: Arc<PriceService>,
    craft_svc: Arc<Mutex<DaemonCraftState>>,
    last_base_stats: Arc<Mutex<std::collections::HashMap<String, f64>>>,
    price_dispatcher: PriceDispatcher,
    rt: DaemonRuntime,
) {
    let sock_path = runtime_sock_path();
    let _ = thread::Builder::new()
        .name("control-socket".to_string())
        .stack_size(worker_stack_small())
        .spawn(move || {
            if rt.shutdown.is_requested() {
                return;
            }
            if let Err(e) = prepare_sock_dir(&sock_path) {
                eprintln!("failed to prepare socket dir for {:?}: {e}", sock_path);
                return;
            }
            if rt.shutdown.is_requested() {
                return;
            }
            let _ = fs::remove_file(&sock_path);
            let listener = match UnixListener::bind(&sock_path) {
                Ok(l) => l,
                Err(e) => {
                    eprintln!("failed to bind {:?}: {e}", sock_path);
                    return;
                }
            };
            let Some(guard) = SocketGuard::from_bound_path(sock_path.clone()) else {
                eprintln!(
                    "control-socket: bound path {:?} is missing or not a Unix socket; aborting",
                    sock_path
                );
                drop(listener);
                return;
            };
            if let Err(e) = fs::set_permissions(&sock_path, fs::Permissions::from_mode(0o600)) {
                eprintln!(
                    "error: failed to chmod 0600 {:?}: {e}; refusing to listen",
                    sock_path
                );
                drop(listener);
                drop(guard);
                return;
            }
            if !rt.register_socket_guard_unless_shutdown(guard) {
                drop(listener);
                return;
            }
            println!("poe2-pob-overlay listening on {:?}", sock_path);

            let worker_pool = LazyWorkerPool::new(
                "socket-conn",
                worker_stack_medium(),
                MAX_SOCKET_CONNS,
                Duration::from_secs(30),
                rt.shutdown.clone(),
            );

            loop {
                if rt.shutdown.is_requested() {
                    break;
                }
                let mut stream = match listener.accept() {
                    Ok((s, _)) => s,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(e) => {
                        if rt.shutdown.is_requested() {
                            break;
                        }
                        eprintln!("control-socket: accept error ({e}); backing off briefly");
                        thread::sleep(Duration::from_millis(50));
                        continue;
                    }
                };
                if rt.shutdown.is_requested() {
                    break;
                }
                #[cfg(any(
                    target_os = "linux",
                    target_os = "macos",
                    target_os = "freebsd",
                    target_os = "openbsd"
                ))]
                {
                    let expected_uid = poe2_core::platform::current_euid();
                    match poe2_core::platform::unix_stream_peer_uid(&stream) {
                        Some(peer_uid) if peer_uid == expected_uid => {}
                        Some(peer_uid) => {
                            eprintln!(
                                "control-socket: rejecting connection from unexpected peer UID {peer_uid}"
                            );
                            continue;
                        }
                        None => {
                            eprintln!(
                                "control-socket: rejecting connection with unavailable peer credentials"
                            );
                            continue;
                        }
                    }
                }
                #[cfg(all(
                    unix,
                    not(any(
                        target_os = "linux",
                        target_os = "macos",
                        target_os = "freebsd",
                        target_os = "openbsd"
                    ))
                ))]
                if let Some(peer_uid) = poe2_core::platform::unix_stream_peer_uid(&stream)
                    && peer_uid != poe2_core::platform::current_euid()
                {
                    eprintln!(
                        "control-socket: rejecting connection from unexpected peer UID {peer_uid}"
                    );
                    continue;
                }
                let Some(permit) = rt.socket_permits.try_acquire(MAX_SOCKET_CONNS) else {
                    let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
                    let _ = stream.write_all(
                        br#"{"ok":false,"error":"too many concurrent socket requests"}"#,
                    );
                    continue;
                };
                let eng = engine.clone();
                let psvc = price_svc.clone();
                let csvc = craft_svc.clone();
                let lbs = last_base_stats.clone();
                let pdisp = price_dispatcher.clone();
                let conn_rt = rt.clone();
                if let Err(e) = worker_pool.execute(move || {
                    let _permit = permit;
                    handle_control_connection(stream, eng, psvc, csvc, lbs, pdisp, conn_rt);
                }) {
                    eprintln!("control-socket: failed to dispatch connection worker: {e}");
                }
            }
        });
}

pub(crate) fn spawn_config_watcher(
    engine: Arc<Mutex<PobEngine>>,
    price_svc: Arc<PriceService>,
    rt: DaemonRuntime,
) {
    let _ = thread::Builder::new()
        .name("config-watcher".to_string())
        .stack_size(worker_stack_small())
        .spawn(move || {
            let path = config_path();
            let mut last_stamp = watch_file_stamp(&path);
            loop {
                if rt.shutdown.wait_timeout(Duration::from_secs(2)) {
                    break;
                }
                let cur_stamp = watch_file_stamp(&path);
                if cur_stamp != last_stamp {
                    last_stamp = cur_stamp;
                    let pending_guide = {
                        let mut eng = lock_engine(&engine);
                        reload_config_and_notify_ui(&mut eng, Some(price_svc.as_ref()), &rt);
                        eng.pending_remote_guide_source()
                    };
                    if let Some(src) = pending_guide {
                        spawn_background_guide_fetch(engine.clone(), src, false, rt.clone());
                    }
                }
            }
        });
}

pub(crate) fn start_client_log_watcher(
    engine: Arc<Mutex<PobEngine>>,
    price_svc: Arc<PriceService>,
    initial_sync_cfg: SyncConfig,
    initial_log_path: Option<PathBuf>,
    rt: DaemonRuntime,
) {
    rt.live_sync
        .publish_from_parts(&initial_sync_cfg, initial_log_path);
    let _ = thread::Builder::new()
        .name("client-log-sync".to_string())
        .stack_size(worker_stack_medium())
        .spawn(move || {
            let mut seen_rev: u64 = u64::MAX;
            let mut settings = rt.live_sync.snapshot();
            let mut active_log_path: Option<PathBuf> = None;
            let mut pos: u64 = 0;
            let mut open_reader: Option<(u64, BufReader<File>)> = None;
            let mut byte_buf: Vec<u8> = Vec::with_capacity(1024);
            let mut last_sync: Option<Instant> = None;
            let mut pending_reason: Option<&'static str> = None;
            let mut missing_log_ticks: u32 = 0;
            let mut logged_missing = false;

            loop {
                if rt.shutdown.is_requested() {
                    break;
                }
                let cur_rev = rt.live_sync.revision();
                if cur_rev != seen_rev {
                    seen_rev = cur_rev;
                    settings = rt.live_sync.snapshot();
                    if settings.log_path != active_log_path {
                        active_log_path = settings.log_path.clone();
                        open_reader = None;
                        pending_reason = None;
                        pos = active_log_path
                            .as_deref()
                            .and_then(|p| fs::metadata(p).ok())
                            .map(|m| m.len())
                            .unwrap_or(0);
                        if settings.auto_sync
                            && let Some(ref lp) = active_log_path
                        {
                            println!("Watching PoE 2 Client.txt at {:?}", lp);
                            logged_missing = false;
                        }
                    } else if settings.auto_sync && active_log_path.is_some() && !logged_missing {
                        // Already logged when active_log_path was set
                    }
                }

                if !settings.auto_sync {
                    open_reader = None;
                    pending_reason = None;
                    if rt.live_sync.wait_for_change(seen_rev, &rt.shutdown) {
                        break;
                    }
                    continue;
                }

                let Some(ref log_path) = active_log_path else {
                    if !logged_missing {
                        println!(
                            "PoE 2 Client.txt not found yet; retrying every 30s (set [sync] client_log_path in config.toml if needed)"
                        );
                        logged_missing = true;
                    }
                    if rt.shutdown.wait_timeout(Duration::from_secs(2)) {
                        break;
                    }
                    missing_log_ticks = missing_log_ticks.wrapping_add(1);
                    if missing_log_ticks.is_multiple_of(15) {
                        let pending_guide = {
                            let mut eng = lock_engine(&engine);
                            reload_config_and_notify_ui(&mut eng, Some(price_svc.as_ref()), &rt);
                            rt.live_sync.publish_config(&eng.config);
                            eng.pending_remote_guide_source()
                        };
                        if let Some(src) = pending_guide {
                            spawn_background_guide_fetch(engine.clone(), src, false, rt.clone());
                        }
                    }
                    continue;
                };

                if rt.shutdown.wait_timeout(Duration::from_millis(1500)) {
                    break;
                }

                if let Some(reason) = sync::drain_client_log_lines(
                    log_path,
                    &mut pos,
                    &mut open_reader,
                    &mut byte_buf,
                ) && pending_reason != Some("level up")
                {
                    pending_reason = Some(reason);
                }

                if let Some(reason) = pending_reason {
                    let cooldown_ok = last_sync.is_none_or(|t| {
                        t.elapsed() >= Duration::from_secs(settings.cooldown_secs)
                    });
                    if cooldown_ok {
                        pending_reason = None;
                        if settings.zone_settle_ms > 0
                            && rt
                                .shutdown
                                .wait_timeout(Duration::from_millis(settings.zone_settle_ms))
                        {
                            break;
                        }
                        let (auto_sync_enabled, pending_guide) = {
                            let mut eng = lock_engine(&engine);
                            reload_config_and_notify_ui(&mut eng, Some(price_svc.as_ref()), &rt);
                            (eng.config.sync.auto_sync, eng.pending_remote_guide_source())
                        };
                        if let Some(src) = pending_guide {
                            spawn_background_guide_fetch(engine.clone(), src, false, rt.clone());
                        }
                        if !auto_sync_enabled {
                            continue;
                        }
                        let effective_reason = match sync::drain_client_log_lines(
                            log_path,
                            &mut pos,
                            &mut open_reader,
                            &mut byte_buf,
                        ) {
                            Some("level up") => "level up",
                            _ => reason,
                        };
                        match run_sync_unlocked(
                            &engine,
                            Some(price_svc.as_ref()),
                            effective_reason,
                            &rt,
                        ) {
                            Ok(v) => {
                                let ch =
                                    v.get("character").and_then(|x| x.as_str()).unwrap_or("");
                                let lv = v.get("level").and_then(|x| x.as_i64()).unwrap_or(0);
                                println!("Auto-sync ({effective_reason}) ok: {ch} Lv {lv}");
                                let (gp, ar) = {
                                    let eng_g = lock_engine(&engine);
                                    (
                                        eng_g.current_guide_progress(),
                                        eng_g.current_archetype_report(),
                                    )
                                };
                                rt.ui.send(UiEvent::SyncDone {
                                    ok: true,
                                    message: format!(
                                        "✓ Auto-synced {ch} (Lv {lv}) ({effective_reason})"
                                    ),
                                    guide_progress: gp,
                                    archetype_report: ar.map(Box::new),
                                });
                            }
                            Err(e) => {
                                eprintln!("Auto-sync ({effective_reason}) error: {e}");
                                let gp = lock_engine(&engine).current_guide_progress();
                                rt.ui.send(UiEvent::SyncDone {
                                    ok: false,
                                    message: format!("Auto-sync ({effective_reason}) error: {e}"),
                                    guide_progress: gp,
                                    archetype_report: None,
                                });
                            }
                        }
                        last_sync = Some(Instant::now());
                        rt.maybe_trim_process_heap();
                    }
                }
            }
        });
}
