use super::craft::{DaemonCraftState, attach_base_craft_hint, ensure_craft_pool_loaded};
use super::panic_payload_message;
use crate::cli::run_sync_unlocked;
use crate::config::AppConfig;
use crate::daemon::{
    attach_sell_policy, resolve_active_league, resolve_active_league_no_reload,
    resolve_league_with_hint, spawn_background_guide_fetch_with_item,
};
use crate::pob::{PobEngine, is_poe_item};
use crate::price::PriceService;
use crate::runtime::{DaemonRuntime, DoctorTag, Generation};
use crate::{UiEvent, lock_engine, worker_stack_medium};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;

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

pub(super) fn handle_equip(
    engine: &Arc<Mutex<PobEngine>>,
    rt: &DaemonRuntime,
    item_text: String,
    slot: String,
) {
    let (ok, msg, arch_rep) = {
        let mut eng = rt.lock_engine_foreground(engine);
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

pub(super) fn handle_sync_now(
    engine: &Arc<Mutex<PobEngine>>,
    price_svc: &Arc<PriceService>,
    rt: &DaemonRuntime,
) {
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
                match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    match run_sync_unlocked(&eng_sync, Some(psvc_sync.as_ref()), "manual", &rt_sync)
                    {
                        Ok(v) => {
                            let ch = v.get("character").and_then(|x| x.as_str()).unwrap_or("");
                            let lv = v.get("level").and_then(|x| x.as_i64()).unwrap_or(0);
                            let eng_g = lock_engine(&eng_sync);
                            let gp = eng_g.current_guide_progress();
                            let ar = eng_g.current_archetype_report();
                            (true, format!("✓ Synced {ch} (Lv {lv}) from PoE 2"), gp, ar)
                        }
                        Err(e) => {
                            let gp = lock_engine(&eng_sync).current_guide_progress();
                            (false, format!("Sync error: {e}"), gp, None)
                        }
                    }
                })) {
                    Ok(res) => res,
                    Err(payload) => {
                        let msg = panic_payload_message(payload.as_ref());
                        eprintln!("Error: sync-now panicked: {msg}");
                        let gp = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            lock_engine(&eng_sync).current_guide_progress()
                        }))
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
        let gp = lock_engine(engine).current_guide_progress();
        rt.ui.send(UiEvent::SyncDone {
            ok: false,
            message: format!("Sync error: failed to spawn sync thread: {e}"),
            guide_progress: gp,
            archetype_report: None,
        });
    }
}

pub(super) fn handle_set_guide_stage(
    engine: &Arc<Mutex<PobEngine>>,
    price_svc: &PriceService,
    rt: &DaemonRuntime,
    index: Option<usize>,
    slots: Vec<String>,
    candidate_raw: String,
) {
    let build_name = lock_engine(engine).active_build_name();
    let persisted_ok = match AppConfig::persist_guide_stage(&build_name, index) {
        Ok(_) => true,
        Err(e) => {
            eprintln!("Warning: failed to persist guide_stage: {e}");
            false
        }
    };
    let (gp, slot_matches, refreshed) = {
        let mut eng = rt.lock_engine_foreground(engine);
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

pub(super) fn handle_refresh_guide(
    engine: &Arc<Mutex<PobEngine>>,
    rt: &DaemonRuntime,
    slots: Vec<String>,
    candidate_raw: String,
) {
    let desired = {
        let mut eng = lock_engine(engine);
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

pub(super) fn handle_clear_guide(
    engine: &Arc<Mutex<PobEngine>>,
    price_svc: &PriceService,
    rt: &DaemonRuntime,
    candidate_raw: String,
) {
    let build_name = lock_engine(engine).active_build_name();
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
            let mut eng = lock_engine(engine);
            let inv_gen = rt.guide_fetch.invalidate();
            let refreshed = eng.mutate_and_reevaluate_cached(&candidate_raw, |eng| {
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

pub(super) fn handle_toggle_rotation_skill(
    engine: &Arc<Mutex<PobEngine>>,
    rt: &DaemonRuntime,
    skill: String,
    include: bool,
    candidate_raw: String,
) {
    let refreshed = {
        let mut eng = rt.lock_engine_foreground(engine);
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

pub(super) fn handle_cycle_preset(
    engine: &Arc<Mutex<PobEngine>>,
    price_svc: &PriceService,
    craft_svc: &Arc<Mutex<DaemonCraftState>>,
    rt: &DaemonRuntime,
    candidate_raw: String,
) {
    let (build_name, next) = {
        let mut eng = rt.lock_engine_foreground(engine);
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
            let mut eng = rt.lock_engine_foreground(engine);
            let cached = eng.mutate_and_reevaluate_cached(&candidate_raw, |eng| {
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
                    resolve_league_with_hint(&price_cfg, &res.character.last_league)
                } else {
                    resolve_active_league_no_reload(&mut eng, Some(price_svc))
                }
            } else {
                String::new()
            };
            (res_opt, price_cfg, league)
        };
        let refreshed = refreshed_opt.map(|mut res| {
            if price_cfg.enabled {
                attach_sell_policy(&mut res, price_svc, &price_cfg, &league);
            }
            attach_base_craft_hint(&mut res, &candidate_raw, craft_svc);
            Box::new(res)
        });
        rt.ui.send(UiEvent::PresetUpdate {
            preset: next,
            refreshed,
        });
    }
}
