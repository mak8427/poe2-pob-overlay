mod affix;
mod config;
mod craft;
mod focus_watch;
mod game_watch;
mod guide;
pub mod maps;
mod pob;
mod price;
mod sync;
mod trade_http;
mod types;
mod ui;

use crate::config::{AppConfig, PriceConfig, UiConfig, config_path};
use crate::pob::{PobEngine, is_poe_item, parse_item_header};
use crate::price::{PriceService, SellStrictness};
use crate::types::{
    ComparisonResult, GuideItemMatch, GuideProgress, ItemMeta, PriceEstimate, PriceQueryOptions,
};
use crate::ui::{OverlayUi, UiAction};
use gtk4::Application;
use gtk4::glib;
use gtk4::prelude::*;
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::env;
use std::fs;
use std::io::{IsTerminal, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const MAX_CLIPBOARD_BYTES: usize = 128 * 1024;
const MAX_SOCKET_REQ_BYTES: u64 = 256 * 1024;
const MAX_SOCKET_CONNS: usize = 16;

static ACTIVE_SOCKET_CONNS: AtomicUsize = AtomicUsize::new(0);
static NEXT_PRICE_GEN: AtomicU64 = AtomicU64::new(1);
static CRAFT_REQ_GEN: AtomicU64 = AtomicU64::new(0);
static CRAFT_PLAN_GEN: AtomicU64 = AtomicU64::new(0);
static BENCH_POB_GEN: AtomicU64 = AtomicU64::new(0);
static DOCTOR_REQ_GEN: AtomicU64 = AtomicU64::new(0);
static SHUTDOWN_REQUESTED: AtomicBool = AtomicBool::new(false);
static SOCKET_IDENTITY: OnceLock<Mutex<Option<(u64, u64)>>> = OnceLock::new();
static DAEMON_ENGINE: OnceLock<Arc<Mutex<PobEngine>>> = OnceLock::new();
static CLIPBOARD_CHILD: OnceLock<Mutex<Option<std::process::Child>>> = OnceLock::new();

#[cfg(all(target_os = "linux", target_env = "gnu"))]
mod glibc_mem {
    use std::ffi::c_int;

    // glibc `<malloc.h>` constant limiting per-thread malloc arenas (`M_ARENA_MAX = -8`).
    const M_ARENA_MAX: c_int = -8;

    unsafe extern "C" {
        fn mallopt(param: c_int, value: c_int) -> c_int;
        fn malloc_trim(pad: usize) -> c_int;
    }

    /// Cap glibc per-thread malloc arenas to 2 before worker threads spawn so idle background
    /// threads do not hoard multi-megabyte per-arena heaps.
    pub(crate) fn configure_arenas() {
        // SAFETY: invoked once on the main thread before spawning threads or initializing GTK.
        unsafe {
            let _ = mallopt(M_ARENA_MAX, 2);
        }
    }

    /// Return unused glibc heap pages back to the OS kernel (thread-safe in glibc).
    pub(crate) fn trim_heap() {
        // SAFETY: `malloc_trim(0)` is a standard glibc thread-safe memory reclamation call.
        unsafe {
            let _ = malloc_trim(0);
        }
    }
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
mod glibc_mem {
    pub(crate) fn configure_arenas() {}
    pub(crate) fn trim_heap() {}
}

pub(crate) fn trim_process_heap() {
    glibc_mem::trim_heap();
}

/// Resolves the `GSK_RENDERER` value to set before GTK4 initializes.
/// An explicit non-empty `GSK_RENDERER` environment variable always wins (`None` = do not overwrite);
/// `[ui] renderer = "auto"` also returns `None` to let GTK4 auto-select.
fn resolve_effective_gsk_renderer(
    env_gsk_renderer: Option<&str>,
    ui_cfg: &UiConfig,
) -> Option<&'static str> {
    if env_gsk_renderer.is_some_and(|v| !v.trim().is_empty()) {
        return None;
    }
    ui_cfg.gsk_renderer_override()
}

pub(crate) fn next_price_generation() -> u64 {
    NEXT_PRICE_GEN.fetch_add(1, Ordering::AcqRel).max(1)
}

pub(crate) fn next_craft_generation() -> u64 {
    CRAFT_REQ_GEN.fetch_add(1, Ordering::AcqRel) + 1
}

pub(crate) fn next_craft_plan_generation() -> u64 {
    CRAFT_PLAN_GEN.fetch_add(1, Ordering::AcqRel) + 1
}

pub(crate) fn next_bench_pob_generation() -> u64 {
    BENCH_POB_GEN.fetch_add(1, Ordering::AcqRel) + 1
}

pub(crate) fn next_doctor_generation() -> u64 {
    DOCTOR_REQ_GEN.fetch_add(1, Ordering::AcqRel) + 1
}

struct SocketConnGuard;
impl Drop for SocketConnGuard {
    fn drop(&mut self) {
        ACTIVE_SOCKET_CONNS.fetch_sub(1, Ordering::AcqRel);
    }
}

pub(crate) enum UiEvent {
    Show {
        result: Box<ComparisonResult>,
        price_gen: Option<u64>,
    },
    Hide,
    SyncDone {
        ok: bool,
        message: String,
        guide_progress: Option<GuideProgress>,
        archetype_report: Option<Box<pob::archetypes::BuildArchetypeReport>>,
    },
    EquipDone {
        ok: bool,
        message: String,
        item_raw: String,
        slot: String,
        archetype_report: Option<Box<pob::archetypes::BuildArchetypeReport>>,
    },
    GuideUpdate {
        guide_progress: Option<GuideProgress>,
        slot_matches: Vec<(String, Option<GuideItemMatch>)>,
        candidate_raw: String,
        stage_manual: Option<bool>,
        refreshed: Option<Box<ComparisonResult>>,
    },
    GuideStatus {
        loading: bool,
        source: Option<String>,
        status: Option<String>,
        error: Option<String>,
        stage_manual: Option<bool>,
    },
    PresetUpdate {
        preset: String,
        refreshed: Option<Box<ComparisonResult>>,
    },
    ComparisonRefreshed {
        result: Box<ComparisonResult>,
        status: Option<String>,
    },
    PriceUpdate {
        candidate_raw: String,
        estimate: Box<PriceEstimate>,
        generation: u64,
    },
    PriceCancelled {
        candidate_raw: String,
        generation: u64,
    },
    SellPolicyUpdate {
        threshold_ex: f64,
        hint: String,
        strictness: String,
    },
    CraftReportReady {
        candidate_raw: String,
        slot: String,
        generation: u64,
        report: Box<crate::craft::DeterministicCraftReport>,
        pool: Option<Arc<crate::craft::CraftPool>>,
        weights: Option<Arc<crate::craft::WeightTable>>,
        economy: Option<Arc<crate::price::economy::EconomySnapshot>>,
    },
    CraftReportError {
        generation: u64,
        message: String,
    },
    CraftPlanReady {
        candidate_raw: String,
        generation: u64,
        plan: Box<crate::craft::CraftPlanReport>,
    },
    CraftPlanError {
        generation: u64,
        message: String,
    },
    BenchPobDeltaReady {
        generation: u64,
        dps_pct: f64,
        ehp_pct: f64,
        max_hit_delta: f64,
        summary: String,
    },
    WalletUpdated {
        wallet: Box<crate::craft::WalletState>,
        refresh_craft: bool,
    },
    BuildDoctorReady {
        generation: u64,
        report: Box<crate::types::BuildDoctorReport>,
    },
    BuildDoctorError {
        generation: u64,
        message: String,
    },
    MapSessionUpdate {
        snapshot: Box<crate::maps::MapSessionSnapshot>,
        log_configured: bool,
    },
    BuildRegexContextReady(Box<crate::maps::BuildRegexContext>),
    TabletRelicScanned {
        raw_text: String,
        report: Box<crate::maps::TabletRelicReport>,
    },
    SetDrawer {
        drawer: String,
        sub_tab: Option<String>,
    },
    StatusToast {
        message: String,
        is_err: bool,
    },
    ReloadUiConfig(UiConfig),
    FocusChanged(focus_watch::FocusSnapshot),
    TogglePin,
    ToggleCompact,
    NextTab,
    PrevTab,
    HistPrev,
    HistNext,
    Shutdown(String),
}

thread_local! {
    static OVERLAY_UI: RefCell<Option<OverlayUi>> = const { RefCell::new(None) };
    static OVERLAY_APP: RefCell<Option<Application>> = const { RefCell::new(None) };
    static HOLD_GUARD: RefCell<Option<gtk4::gio::ApplicationHoldGuard>> = const { RefCell::new(None) };
}

pub(crate) fn dispatch_ui(ev: UiEvent) {
    glib::MainContext::default().invoke(move || {
        if let UiEvent::Shutdown(reason) = ev {
            eprintln!("Shutting down cleanly: {reason}");
            SHUTDOWN_REQUESTED.store(true, Ordering::Release);
            OVERLAY_UI.with(|cell| {
                if let Some(ui) = cell.borrow().as_ref() {
                    ui.hide();
                }
            });
            HOLD_GUARD.with(|cell| {
                *cell.borrow_mut() = None;
            });
            OVERLAY_APP.with(|cell| {
                if let Some(app) = cell.borrow().as_ref() {
                    app.quit();
                }
            });
            return;
        }
        let ui = OVERLAY_UI.with(|cell| cell.borrow().clone());
        let Some(ui) = ui else {
            return;
        };
        match ev {
            UiEvent::Show { result, price_gen } => ui.show_result(*result, price_gen),
            UiEvent::Hide => ui.hide(),
            UiEvent::SyncDone {
                ok,
                message,
                guide_progress,
                archetype_report,
            } => ui.notify_sync_done(
                ok,
                &message,
                guide_progress,
                archetype_report.map(|b| *b),
            ),
            UiEvent::EquipDone {
                ok,
                message,
                item_raw,
                slot,
                archetype_report,
            } => ui.notify_equip_done(
                ok,
                &message,
                &item_raw,
                &slot,
                archetype_report.map(|b| *b),
            ),
            UiEvent::GuideUpdate {
                guide_progress,
                slot_matches,
                candidate_raw,
                stage_manual,
                refreshed,
            } => ui.show_guide_update(
                guide_progress,
                slot_matches,
                &candidate_raw,
                stage_manual,
                refreshed.map(|b| *b),
            ),
            UiEvent::GuideStatus {
                loading,
                source,
                status,
                error,
                stage_manual,
            } => ui.show_guide_status(loading, source, status, error, stage_manual),
            UiEvent::PresetUpdate { preset, refreshed } => {
                ui.apply_preset_update(preset, refreshed.map(|b| *b))
            }
            UiEvent::ComparisonRefreshed { result, status } => {
                ui.apply_comparison_refresh(*result, status)
            }
            UiEvent::PriceUpdate {
                candidate_raw,
                estimate,
                generation,
            } => ui.show_price_update(&candidate_raw, *estimate, generation),
            UiEvent::PriceCancelled {
                candidate_raw,
                generation,
            } => ui.cancel_price_loading(&candidate_raw, generation),
            UiEvent::SellPolicyUpdate {
                threshold_ex,
                hint,
                strictness,
            } => ui.update_sell_policy(threshold_ex, hint, strictness),
            UiEvent::CraftReportReady {
                candidate_raw,
                slot,
                generation,
                report,
                pool,
                weights,
                economy,
            } => ui.show_craft_report(candidate_raw, slot, generation, *report, pool, weights, economy),
            UiEvent::CraftReportError {
                generation,
                message,
            } => {
                ui.clear_craft_loading(generation);
                ui.show_status_toast(&message, true);
            }
            UiEvent::CraftPlanReady {
                candidate_raw,
                generation,
                plan,
            } => {
                ui.show_craft_plan_ready(candidate_raw, generation, *plan);
            }
            UiEvent::CraftPlanError {
                generation,
                message,
            } => {
                ui.show_craft_plan_error(generation, message.clone());
                ui.show_status_toast(&message, true);
            }
            UiEvent::BenchPobDeltaReady {
                generation,
                dps_pct,
                ehp_pct,
                max_hit_delta,
                summary,
            } => {
                ui.show_bench_pob_delta(generation, dps_pct, ehp_pct, max_hit_delta, summary);
            }
            UiEvent::WalletUpdated {
                wallet,
                refresh_craft,
            } => ui.update_wallet(*wallet, refresh_craft),
            UiEvent::BuildDoctorReady { generation, report } => {
                ui.show_build_doctor_report(generation, *report)
            }
            UiEvent::BuildDoctorError {
                generation,
                message,
            } => {
                ui.clear_doctor_loading(generation);
                ui.show_status_toast(&message, true);
            }
            UiEvent::MapSessionUpdate {
                snapshot,
                log_configured,
            } => ui.update_map_session(*snapshot, log_configured),
            UiEvent::BuildRegexContextReady(ctx) => ui.update_build_regex_context(*ctx),
            UiEvent::TabletRelicScanned { raw_text, report } => {
                ui.show_tablet_relic_scanned(raw_text, *report)
            }
            UiEvent::SetDrawer { drawer, sub_tab } => {
                ui.apply_set_drawer(&drawer, sub_tab.as_deref())
            }
            UiEvent::StatusToast { message, is_err } => ui.show_status_toast(&message, is_err),
            UiEvent::ReloadUiConfig(cfg) => ui.reload_ui_config(&cfg),
            UiEvent::FocusChanged(snap) => ui.handle_focus_change(snap),
            UiEvent::TogglePin => ui.toggle_pin(),
            UiEvent::ToggleCompact => ui.toggle_compact(),
            UiEvent::NextTab => ui.step_tab(1),
            UiEvent::PrevTab => ui.step_tab(-1),
            UiEvent::HistPrev => ui.step_history(-1),
            UiEvent::HistNext => ui.step_history(1),
            UiEvent::Shutdown(_) => unreachable!(),
        }
    });
}

pub(crate) fn lock_engine(engine: &Arc<Mutex<PobEngine>>) -> MutexGuard<'_, PobEngine> {
    engine.lock().unwrap_or_else(|e| e.into_inner())
}

const GUIDE_FETCH_FAILURE_COOLDOWN: Duration = Duration::from_secs(60);

#[derive(Default)]
struct GuideFetchState {
    in_flight: Option<(String, u64)>,
    last_failed: Option<(String, Instant)>,
}

static GUIDE_FETCH_STATE: OnceLock<Mutex<GuideFetchState>> = OnceLock::new();
static GUIDE_FETCH_GEN: AtomicU64 = AtomicU64::new(0);

fn guide_fetch_state() -> &'static Mutex<GuideFetchState> {
    GUIDE_FETCH_STATE.get_or_init(|| Mutex::new(GuideFetchState::default()))
}

struct GuideFetchGuard {
    generation: u64,
}

impl Drop for GuideFetchGuard {
    fn drop(&mut self) {
        let mut st = guide_fetch_state().lock().unwrap_or_else(|e| e.into_inner());
        if st.in_flight.as_ref().is_some_and(|(_, g)| *g == self.generation) {
            st.in_flight = None;
        }
    }
}

fn clear_guide_fetch_failure(source: &str) {
    let trimmed = source.trim();
    let mut st = guide_fetch_state().lock().unwrap_or_else(|e| e.into_inner());
    if st.last_failed.as_ref().is_some_and(|(s, _)| s == trimmed) {
        st.last_failed = None;
    }
}

fn record_guide_fetch_failure(source: &str) {
    let mut st = guide_fetch_state().lock().unwrap_or_else(|e| e.into_inner());
    st.last_failed = Some((source.trim().to_string(), Instant::now()));
}

/// Single-flight background remote guide fetcher: performs ALL network HTTP (`curl`) and
/// file I/O completely unlocked via `guide::fetch_guide_unlocked`, dispatches live loading &
/// actionable error status to the HUD, then briefly locks `PobEngine` only to verify `desired`
/// still matches (or `force`), call `eng.apply_fetched_guide`, and dispatch `UiEvent::GuideUpdate`.
pub(crate) fn spawn_background_guide_fetch(
    engine: Arc<Mutex<PobEngine>>,
    source: String,
    force: bool,
) {
    spawn_background_guide_fetch_with_item(engine, source, force, Vec::new(), String::new());
}

#[inline]
fn worker_stack_small() -> usize {
    if cfg!(debug_assertions) {
        512 * 1024
    } else {
        256 * 1024
    }
}

#[inline]
fn worker_stack_medium() -> usize {
    if cfg!(debug_assertions) {
        1024 * 1024
    } else {
        512 * 1024
    }
}

#[cfg(unix)]
type WatchFileStamp = (Option<SystemTime>, u64, u64, u64);
#[cfg(not(unix))]
type WatchFileStamp = (Option<SystemTime>, u64);

fn watch_file_stamp(path: &Path) -> Option<WatchFileStamp> {
    let md = fs::metadata(path).ok()?;
    #[cfg(unix)]
    {
        Some((md.modified().ok(), md.len(), md.ino(), md.dev()))
    }
    #[cfg(not(unix))]
    {
        Some((md.modified().ok(), md.len()))
    }
}

fn spawn_background_guide_fetch_with_item(
    engine: Arc<Mutex<PobEngine>>,
    source: String,
    force: bool,
    slots: Vec<String>,
    candidate_raw: String,
) {
    let trimmed = source.trim().to_string();
    if trimmed.is_empty() {
        return;
    }

    let my_gen = {
        let mut st = guide_fetch_state().lock().unwrap_or_else(|e| e.into_inner());
        if !force {
            if st.in_flight.as_ref().is_some_and(|(s, _)| s == &trimmed) {
                return;
            }
            if st
                .last_failed
                .as_ref()
                .is_some_and(|(s, ts)| s == &trimmed && ts.elapsed() < GUIDE_FETCH_FAILURE_COOLDOWN)
            {
                return;
            }
        } else {
            st.last_failed = None;
        }
        let next = GUIDE_FETCH_GEN.fetch_add(1, Ordering::AcqRel) + 1;
        st.in_flight = Some((trimmed.clone(), next));
        next
    };

    dispatch_ui(UiEvent::GuideStatus {
        loading: true,
        source: Some(trimmed.clone()),
        status: Some(if force {
            "⏳ Refreshing guide…".to_string()
        } else {
            "⏳ Loading guide…".to_string()
        }),
        error: None,
        stage_manual: None,
    });

    let trimmed_thread = trimmed.clone();
    let spawned = thread::Builder::new()
        .name("guide-fetch".to_string())
        .stack_size(worker_stack_medium())
        .spawn(move || {
            let trimmed = trimmed_thread;
            let _guard = GuideFetchGuard { generation: my_gen };
            match crate::guide::fetch_guide_unlocked(&trimmed, force) {
                Ok(fetched) => {
                    if GUIDE_FETCH_GEN.load(Ordering::Acquire) != my_gen {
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
                            if GUIDE_FETCH_GEN.load(Ordering::Acquire) == my_gen {
                                dispatch_ui(UiEvent::GuideStatus {
                                    loading: false,
                                    source: None,
                                    status: None,
                                    error: None,
                                    stage_manual: None,
                                });
                            }
                            return;
                        }
                        if GUIDE_FETCH_GEN.load(Ordering::Acquire) != my_gen {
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
                                    .map(|s| (s.clone(), eng.evaluate_slot_guide_match(s, &candidate_raw)))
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
                                    clear_guide_fetch_failure(&trimmed);
                                    let gp = eng.current_guide_progress();
                                    let stage_manual = eng.active_profile().guide_stage.is_some();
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
                                }
                                Some(err_str) => {
                                    eprintln!(
                                        "Warning: failed to apply fetched guide {trimmed}: {err_str}"
                                    );
                                    record_guide_fetch_failure(&trimmed);
                                    Err(err_str)
                                }
                            }
                        }
                    };
                    if GUIDE_FETCH_GEN.load(Ordering::Acquire) != my_gen {
                        return;
                    }
                    match applied {
                        Ok((Some(gp), slot_matches, stage_manual, refreshed)) => {
                            dispatch_ui(UiEvent::GuideUpdate {
                                guide_progress: Some(gp),
                                slot_matches,
                                candidate_raw,
                                stage_manual: Some(stage_manual),
                                refreshed: refreshed.map(Box::new),
                            });
                        }
                        Ok((None, _, _, _)) => {
                            dispatch_ui(UiEvent::GuideStatus {
                                loading: false,
                                source: Some(trimmed),
                                status: None,
                                error: Some(
                                    "Guide loaded but contained no passive tree, skills, or gear."
                                        .to_string(),
                                ),
                                stage_manual: None,
                            });
                        }
                        Err(err_msg) => {
                            dispatch_ui(UiEvent::GuideStatus {
                                loading: false,
                                source: Some(trimmed),
                                status: None,
                                error: Some(err_msg),
                                stage_manual: None,
                            });
                        }
                    }
                }
                Err(e) => {
                    if GUIDE_FETCH_GEN.load(Ordering::Acquire) != my_gen {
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
                        if GUIDE_FETCH_GEN.load(Ordering::Acquire) == my_gen {
                            dispatch_ui(UiEvent::GuideStatus {
                                loading: false,
                                source: None,
                                status: None,
                                error: None,
                                stage_manual: None,
                            });
                        }
                        return;
                    }
                    if GUIDE_FETCH_GEN.load(Ordering::Acquire) != my_gen {
                        return;
                    }
                    let err_msg = e.to_string();
                    eprintln!("Warning: background guide fetch failed for {trimmed}: {err_msg}");
                    record_guide_fetch_failure(&trimmed);
                    dispatch_ui(UiEvent::GuideStatus {
                        loading: false,
                        source: Some(trimmed),
                        status: None,
                        error: Some(err_msg),
                        stage_manual: None,
                    });
                }
            }
            trim_process_heap();
        });
    if let Err(e) = spawned {
        let mut st = guide_fetch_state().lock().unwrap_or_else(|e| e.into_inner());
        if st.in_flight.as_ref().is_some_and(|(_, g)| *g == my_gen) {
            st.in_flight = None;
        }
        eprintln!("Warning: failed to spawn background guide fetch thread: {e}");
        dispatch_ui(UiEvent::GuideStatus {
            loading: false,
            source: Some(trimmed),
            status: None,
            error: Some(format!("Failed to start guide loader: {e}")),
            stage_manual: None,
        });
    }
}

pub(crate) fn reload_config_and_notify_ui(
    eng: &mut PobEngine,
    price_svc: Option<&PriceService>,
) -> bool {
    let prev_src = eng.loaded_guide_source().map(str::to_string);
    let prev_stage = eng.current_guide_progress().map(|g| g.active_stage_index);
    if eng.reload_config_if_changed() {
        if let Some(svc) = price_svc {
            svc.update_config(&eng.config.price);
        }
        dispatch_ui(UiEvent::ReloadUiConfig(eng.config.ui.clone()));
        let new_src = eng.loaded_guide_source().map(str::to_string);
        let new_gp = eng.current_guide_progress();
        let new_stage = new_gp.as_ref().map(|g| g.active_stage_index);
        if new_src != prev_src || new_stage != prev_stage {
            let stage_manual = eng.active_profile().guide_stage.is_some();
            dispatch_ui(UiEvent::GuideUpdate {
                guide_progress: new_gp,
                slot_matches: Vec::new(),
                candidate_raw: String::new(),
                stage_manual: Some(stage_manual),
                refreshed: None,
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
fn sync_engine_after_ui_self_persist(
    eng: &mut PobEngine,
    price_svc: Option<&PriceService>,
) -> bool {
    let prev_src = eng.loaded_guide_source().map(str::to_string);
    let prev_stage = eng.current_guide_progress().map(|g| g.active_stage_index);
    if eng.reload_config_if_changed() {
        if let Some(svc) = price_svc {
            svc.update_config(&eng.config.price);
        }
        let new_src = eng.loaded_guide_source().map(str::to_string);
        let new_gp = eng.current_guide_progress();
        let new_stage = new_gp.as_ref().map(|g| g.active_stage_index);
        if new_src != prev_src || new_stage != prev_stage {
            let stage_manual = eng.active_profile().guide_stage.is_some();
            dispatch_ui(UiEvent::GuideUpdate {
                guide_progress: new_gp,
                slot_matches: Vec::new(),
                candidate_raw: String::new(),
                stage_manual: Some(stage_manual),
                refreshed: None,
            });
        }
        true
    } else {
        false
    }
}

fn resolve_cli_price_league(
    price_cfg: &PriceConfig,
    detect_live: impl FnOnce() -> anyhow::Result<String>,
) -> String {
    let configured = resolve_league_with_hint(price_cfg, "");
    if !configured.is_empty() {
        return configured;
    }
    if let Ok(detected) = detect_live() {
        let trimmed = detected.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    String::new()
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

fn sync_shared_economy_into(eng: &mut PobEngine, price_svc: &PriceService, league: &str) {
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
) -> String {
    reload_config_and_notify_ui(eng, price_svc);
    let resolved = resolve_league_with_hint(&eng.config.price, eng.cached_character_league());
    if let Some(psvc) = price_svc {
        sync_shared_economy_into(eng, psvc, &resolved);
    }
    resolved
}

pub(crate) fn resolve_active_league(
    eng: &mut PobEngine,
    price_svc: Option<&PriceService>,
) -> String {
    reload_config_and_notify_ui(eng, price_svc);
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
        let ping = eng.ping();
        let char_league = ping
            .get("character")
            .and_then(|c| c.get("lastLeague"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        resolve_league_with_hint(&eng.config.price, char_league)
    };
    if let Some(psvc) = price_svc {
        sync_shared_economy_into(eng, psvc, &out);
    }
    out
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
        Some("bad"),
        &dummy_est,
        wealth.as_ref(),
        Some(price_cfg),
    );
    res.sell_threshold_ex = Some(sd.threshold_ex);
    res.sell_hint = Some(crate::ui::format::format_sell_threshold_hint(&sd, div_rate));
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

const MAX_TRADE_PATH_URL_LEN: usize = 2048;
const MAX_WIKI_URL_LEN: usize = 1024;
const MAX_WEIGHTED_TRADE_URL_LEN: usize = 16384;

#[inline]
fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Strictly validates an RFC 3986 ASCII unreserved + `%XX` component and returns its decoded bytes.
/// Rejects non-ASCII, shell metacharacters, malformed `%XX`, and encoded control characters
/// (`0x00..=0x1F`, `0x7F`). When `forbid_path_escapes` is true (path segments), also rejects
/// `.`, `..`, literal `..`, and percent-encoded `.` (`%2e`), `/` (`%2f`), `\` (`%5c`), `%` (`%25`).
fn validate_and_decode_rfc3986_component(s: &str, forbid_path_escapes: bool) -> Option<Vec<u8>> {
    if s.is_empty() || !s.is_ascii() {
        return None;
    }
    if forbid_path_escapes && (s == "." || s == ".." || s.contains("..")) {
        return None;
    }
    let bytes = s.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_nibble(bytes[i + 1])?;
            let lo = hex_nibble(bytes[i + 2])?;
            let val = (hi << 4) | lo;
            if val <= 0x1F || val == 0x7F {
                return None;
            }
            if forbid_path_escapes && matches!(val, b'.' | b'/' | b'\\' | b'%') {
                return None;
            }
            decoded.push(val);
            i += 3;
        } else if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            decoded.push(b);
            i += 1;
        } else {
            return None;
        }
    }
    Some(decoded)
}

fn is_safe_trade_url(url: &str) -> bool {
    const PREFIX: &str = "https://www.pathofexile.com/trade2/";
    let Some(rest) = url.strip_prefix(PREFIX) else {
        return false;
    };
    if rest.is_empty() || url.len() > MAX_TRADE_PATH_URL_LEN {
        return false;
    }
    rest.split('/')
        .all(|seg| validate_and_decode_rfc3986_component(seg, true).is_some())
}

/// Validates PoB Weighted-Sum Trade2 search URLs (`.../trade2/search/poe2/<league>?q=%7B...%7D`).
fn is_safe_weighted_trade_url(url: &str) -> bool {
    const PREFIX: &str = "https://www.pathofexile.com/trade2/search/poe2/";
    let Some(rest) = url.strip_prefix(PREFIX) else {
        return false;
    };
    if url.len() > MAX_WEIGHTED_TRADE_URL_LEN {
        return false;
    }
    let Some((league_seg, query_val)) = rest.split_once("?q=") else {
        return false;
    };
    if validate_and_decode_rfc3986_component(league_seg, true).is_none() {
        return false;
    }
    let q_bytes = query_val.as_bytes();
    if !query_val.is_ascii()
        || q_bytes.len() < 6
        || !q_bytes[..3].eq_ignore_ascii_case(b"%7b")
        || !q_bytes[q_bytes.len() - 3..].eq_ignore_ascii_case(b"%7d")
    {
        return false;
    }
    let Some(decoded_bytes) = validate_and_decode_rfc3986_component(query_val, false) else {
        return false;
    };
    let Ok(decoded_str) = std::str::from_utf8(&decoded_bytes) else {
        return false;
    };
    matches!(serde_json::from_str::<Value>(decoded_str), Ok(Value::Object(_)))
}

fn is_safe_wiki_url(url: &str) -> bool {
    const PREFIX: &str = "https://www.poe2wiki.net/wiki/";
    let Some(rest) = url.strip_prefix(PREFIX) else {
        return false;
    };
    if rest.is_empty() || url.len() > MAX_WIKI_URL_LEN {
        return false;
    }
    rest.split('/')
        .all(|seg| validate_and_decode_rfc3986_component(seg, true).is_some())
}

fn is_safe_open_url(url: &str) -> bool {
    is_safe_trade_url(url) || is_safe_weighted_trade_url(url) || is_safe_wiki_url(url)
}

fn run_sync_unlocked(
    engine: &Arc<Mutex<PobEngine>>,
    price_svc: Option<&PriceService>,
    reason: &str,
) -> Result<Value, String> {
    let (req, pending_guide) = {
        let mut eng = lock_engine(engine);
        reload_config_and_notify_ui(&mut eng, price_svc);
        let pending = eng.pending_remote_guide_source();
        match eng.prepare_sync_request() {
            Ok(req) => (req, pending),
            Err(e) => {
                let msg = e.to_string();
                eng.record_sync_error(&msg);
                drop(eng);
                if let Some(src) = pending {
                    spawn_background_guide_fetch(engine.clone(), src, false);
                }
                return Err(msg);
            }
        }
    };
    if let Some(src) = pending_guide {
        spawn_background_guide_fetch(engine.clone(), src, false);
    }
    let fetched = match crate::sync::fetch_character_for_sync(&req) {
        Ok(f) => f,
        Err(e) => {
            let msg = e.to_string();
            lock_engine(engine).record_sync_error(&msg);
            return Err(msg);
        }
    };
    let mut eng = lock_engine(engine);
    if eng.active_build_path().as_deref() == Some(fetched.target_xml.as_path())
        && let Err(e) = crate::sync::backup_build_xml(&fetched.target_xml)
    {
        eprintln!(
            "Warning: failed to back up {:?} before sync: {e}",
            fetched.target_xml
        );
    }
    match eng.apply_sync_result(fetched, reason) {
        Ok(v) => Ok(v),
        Err(e) => {
            let msg = e.to_string();
            eng.record_sync_error(&msg);
            Err(msg)
        }
    }
}

fn current_uid() -> u32 {
    if let Ok(meta) = fs::metadata("/proc/self") {
        return meta.uid();
    }
    if let Some(uid) = env::var("UID").ok().and_then(|s| s.parse::<u32>().ok()) {
        return uid;
    }
    Command::new("id")
        .arg("-u")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(0)
}

fn runtime_sock_path() -> PathBuf {
    if let Some(dir) = env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir).join("pob-overlay.sock");
    }
    PathBuf::from(format!("/tmp/poe2-pob-overlay-{}", current_uid())).join("pob-overlay.sock")
}

fn verify_sock_dir_owned(parent: &Path) -> std::io::Result<()> {
    let meta = fs::symlink_metadata(parent)?;
    if !meta.file_type().is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            format!("refusing to use non-directory socket dir {:?}", parent),
        ));
    }
    if meta.uid() != current_uid() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("socket dir {:?} is not owned by current user", parent),
        ));
    }
    Ok(())
}

fn prepare_sock_dir(sock_path: &Path) -> std::io::Result<()> {
    let Some(parent) = sock_path.parent() else {
        return Ok(());
    };
    let using_tmp_fallback = env::var_os("XDG_RUNTIME_DIR").is_none_or(|v| v.is_empty());
    if using_tmp_fallback {
        match fs::DirBuilder::new().mode(0o700).create(parent) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        verify_sock_dir_owned(parent)?;
        fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;
    } else if !parent.exists() {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)?;
    }
    Ok(())
}

fn send_daemon_rpc(payload: Value) -> Result<Value, String> {
    let sock_path = runtime_sock_path();
    let using_tmp_fallback = env::var_os("XDG_RUNTIME_DIR").is_none_or(|v| v.is_empty());
    if using_tmp_fallback
        && let Some(parent) = sock_path.parent()
    {
        match verify_sock_dir_owned(parent) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(format!("Overlay daemon not running ({e})"));
            }
            Err(e) => return Err(format!("Unsafe daemon socket directory ({e})")),
        }
        if let Ok(sm) = fs::symlink_metadata(&sock_path)
            && (sm.file_type().is_symlink() || sm.uid() != current_uid())
        {
            return Err(format!(
                "Refusing to connect to unsafe socket {:?}",
                sock_path
            ));
        }
    }
    let mut stream = UnixStream::connect(&sock_path)
        .map_err(|e| format!("Overlay daemon not running ({e})"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(20)));
    let bytes = serde_json::to_vec(&payload).map_err(|e| e.to_string())?;
    stream.write_all(&bytes).map_err(|e| e.to_string())?;
    let _ = stream.shutdown(std::net::Shutdown::Write);
    let mut out = String::new();
    stream.read_to_string(&mut out).map_err(|e| e.to_string())?;
    serde_json::from_str(&out).map_err(|e| format!("Invalid daemon response: {e}"))
}

fn is_valid_preset(s: &str) -> bool {
    matches!(
        s.to_lowercase().as_str(),
        "balanced" | "tank" | "hc" | "hardcore" | "dps" | "boss" | "glass" | "speed" | "mapper" | "rf"
    )
}

fn is_valid_theme(s: &str) -> bool {
    matches!(
        s.to_lowercase().as_str(),
        "poe2" | "poe-gold" | "poe" | "noctalia" | "obsidian"
    )
}

fn is_valid_anchor(s: &str) -> bool {
    matches!(
        s,
        "top-right" | "top-left" | "bottom-right" | "bottom-left"
    )
}

fn detect_active_build_name_for_cli(cfg: &AppConfig) -> Option<String> {
    if let Ok(v) = send_daemon_rpc(json!({ "action": "ping" }))
        && let Some(build_path) = v.get("build").and_then(|b| b.as_str()).filter(|s| !s.is_empty())
        && let Some(stem) = Path::new(build_path).file_stem().and_then(|s| s.to_str())
        && !stem.is_empty()
    {
        return Some(stem.to_string());
    }
    let builds_dir = cfg.resolve_builds_dir();
    let rd = fs::read_dir(&builds_dir).ok()?;
    let mut newest: Option<(SystemTime, String)> = None;
    for entry in rd.flatten() {
        let p = entry.path();
        if p.extension().and_then(|e| e.to_str()) != Some("xml") {
            continue;
        }
        let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let mt = fs::metadata(&p)
            .and_then(|m| m.modified())
            .unwrap_or(UNIX_EPOCH);
        if newest.as_ref().is_none_or(|(best_t, _)| mt > *best_t) {
            newest = Some((mt, stem.to_string()));
        }
    }
    newest.map(|(_, stem)| stem)
}

fn percent_decode_file_uri_path(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && bytes[i + 1].is_ascii_hexdigit()
            && bytes[i + 2].is_ascii_hexdigit()
            && let Ok(val) = u8::from_str_radix(&raw[i + 1..i + 3], 16)
        {
            out.push(val);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Normalizes text pasted from clipboard or typed into the HUD Guide Source box:
/// trims surrounding whitespace/quotes and converts `file://` URIs copied from Linux file managers
/// into plain local filesystem paths.
fn normalize_pasted_guide_source(raw: &str) -> String {
    let trimmed = raw
        .trim()
        .trim_matches(|c| c == '"' || c == '\'')
        .trim();
    // If the user copied multiple lines (e.g. a file manager URI list), take the first non-empty line
    // unless it looks like a multi-line raw PoB code / XML.
    if trimmed.contains('\n') && !trimmed.starts_with('<') {
        let first = trimmed.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
        if first.starts_with("http://")
            || first.starts_with("https://")
            || first.starts_with("file://")
            || first.starts_with('/')
            || first.starts_with("~/")
        {
            return normalize_pasted_guide_source(first);
        }
    }
    if let Some(rest) = trimmed
        .strip_prefix("file://localhost")
        .or_else(|| trimmed.strip_prefix("file://"))
    {
        return percent_decode_file_uri_path(rest);
    }
    trimmed.to_string()
}

fn read_clipboard_guide_source() -> Result<String, String> {
    let out = match Command::new("wl-paste")
        .args(["--no-newline", "--type", "text/plain"])
        .output()
    {
        Ok(o) if o.status.success() && !o.stdout.is_empty() => o,
        _ => Command::new("wl-paste")
            .arg("--no-newline")
            .output()
            .map_err(|e| {
                format!(
                    "Could not read clipboard via wl-paste ({e}) — paste directly into the text box and press Enter."
                )
            })?,
    };
    if !out.status.success() {
        return Err(
            "Clipboard is empty — copy a Maxroll/pobb.in/poe.ninja link, PoB code, or .xml/.build path first."
                .to_string(),
        );
    }
    let normalized = normalize_pasted_guide_source(&String::from_utf8_lossy(&out.stdout));
    if normalized.is_empty() {
        return Err(
            "Clipboard is empty — copy a Maxroll/pobb.in/poe.ninja link, PoB code, or .xml/.build path first."
                .to_string(),
        );
    }
    Ok(normalized)
}

fn handle_ui_set_guide_source(
    engine: &Arc<Mutex<PobEngine>>,
    price_svc: &Arc<PriceService>,
    raw_source: String,
    slots: Vec<String>,
    candidate_raw: String,
) {
    let trimmed = normalize_pasted_guide_source(&raw_source);
    if trimmed.is_empty() {
        dispatch_ui(UiEvent::GuideStatus {
            loading: false,
            source: None,
            status: None,
            error: Some(
                "Paste a guide URL, PoB share code, or local .xml/.build path first.".to_string(),
            ),
            stage_manual: None,
        });
        return;
    }

    dispatch_ui(UiEvent::GuideStatus {
        loading: true,
        source: Some(trimmed.clone()),
        status: Some("⏳ Loading guide…".to_string()),
        error: None,
        stage_manual: Some(false),
    });

    let build_name = lock_engine(engine).active_build_name();
    if let Err(e) = AppConfig::persist_guide_source(Some(&trimmed), None, Some(&build_name)) {
        dispatch_ui(UiEvent::GuideStatus {
            loading: false,
            source: Some(trimmed),
            status: None,
            error: Some(format!("Failed to save guide to config.toml: {e}")),
            stage_manual: None,
        });
        return;
    }

    let instant_loaded = {
        let mut eng = lock_engine(engine);
        let refreshed = eng.mutate_and_reevaluate_cached(&candidate_raw, |eng| {
            let _ = eng.reload_config_if_changed();
            eng.set_stage_override(None);
            price_svc.update_config(&eng.config.price);
        });
        if eng.loaded_guide_source().map(str::trim) == Some(trimmed.as_str())
            && let Some(gp) = eng.current_guide_progress()
        {
            GUIDE_FETCH_GEN.fetch_add(1, Ordering::AcqRel);
            clear_guide_fetch_failure(&trimmed);
            let matches = if !candidate_raw.is_empty() {
                slots
                    .iter()
                    .map(|s| (s.clone(), eng.evaluate_slot_guide_match(s, &candidate_raw)))
                    .collect()
            } else {
                Vec::new()
            };
            Some((gp, matches, refreshed))
        } else {
            None
        }
    };

    if let Some((gp, slot_matches, refreshed)) = instant_loaded {
        dispatch_ui(UiEvent::GuideUpdate {
            guide_progress: Some(gp),
            slot_matches,
            candidate_raw,
            stage_manual: Some(false),
            refreshed: refreshed.map(Box::new),
        });
    } else {
        // Explicit user submit bypasses failure cooldown so invalid URLs/files always show their exact error!
        spawn_background_guide_fetch_with_item(
            engine.clone(),
            trimmed,
            true,
            slots,
            candidate_raw,
        );
    }
}

fn load_config_for_cli_mutation() -> Result<AppConfig, String> {
    let p = config_path();
    if p.exists() {
        AppConfig::try_load()
            .map(|(c, _)| c)
            .map_err(|e| {
                format!(
                    "Refusing to overwrite {}: {e}\nFix the TOML syntax error first.",
                    p.display()
                )
            })
    } else {
        Ok(AppConfig::default())
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct DaemonLaunchOpts {
    follow_game: bool,
    always_on: bool,
}

fn parse_daemon_args(args: &[String]) -> Result<Option<DaemonLaunchOpts>, String> {
    if args.len() <= 1 {
        return Ok(Some(DaemonLaunchOpts::default()));
    }
    let slice = match args[1].as_str() {
        "daemon" => &args[2..],
        "--follow-game" | "--always-on" => &args[1..],
        _ => return Ok(None),
    };
    let mut opts = DaemonLaunchOpts::default();
    for flag in slice {
        match flag.as_str() {
            "--follow-game" => opts.follow_game = true,
            "--always-on" => opts.always_on = true,
            other => {
                return Err(format!(
                    "Unknown daemon option '{other}'. Run `poe2-pob-overlay --help`."
                ));
            }
        }
    }
    if opts.always_on {
        opts.follow_game = false;
    }
    Ok(Some(opts))
}

fn handle_cli(args: &[String]) -> Option<i32> {
    match parse_daemon_args(args) {
        Ok(Some(_)) => return None,
        Err(msg) => {
            eprintln!("{msg}");
            return Some(2);
        }
        Ok(None) => {}
    }
    match args[1].as_str() {
        "help" | "-h" | "--help" => {
            println!(
                "poe2-pob-overlay v{VERSION} — Fullscreen PoE 2 PoB HUD with live sync, market pricing & guides\n\n\
Usage:\n  \
  poe2-pob-overlay [--follow-game|--always-on]  Start background daemon + Wayland overlay\n  \
  poe2-pob-overlay is-game-running          Exit 0 if Path of Exile 2 is running, else 1\n  \
  poe2-pob-overlay status                   Show active build, profile, guide & sync status\n  \
  poe2-pob-overlay sync                     Sync live character from GGG API right now\n  \
  poe2-pob-overlay price [item|file|-]      Price check clipboard item (or arg/file/stdin) as JSON\n  \
  poe2-pob-overlay validate-pricing <json>  Run offline Rust pricing estimator on a JSON snapshot\n  \
  poe2-pob-overlay set-guide <url|path> [build_match]  Attach Maxroll / pobb.in / poe.ninja / .build / .xml guide\n  \
  poe2-pob-overlay clear-guide [build_match]           Remove linked build guide from active/target profile\n  \
  poe2-pob-overlay preset <balanced|tank|dps|speed> [build_match]  Change scoring preset\n  \
  poe2-pob-overlay theme <poe2|noctalia|obsidian>  Change overlay visual theme (live hot-reload)\n  \
  poe2-pob-overlay anchor <top-right|top-left|bottom-right|bottom-left>  Change HUD corner (live hot-reload)\n  \
  poe2-pob-overlay toggle-pin|toggle-compact|next-tab|prev-tab|hist-prev|hist-next|hide|reload-ui  Control running HUD\n  \
  poe2-pob-overlay trade-setup              Open 1-click Firefox Trade Ranker bookmarklet page\n  \
  poe2-pob-overlay doctor                   Verify PoB 2, LuaJIT, OAuth, wl-paste & daemon setup\n  \
  poe2-pob-overlay config-path              Print config.toml path\n"
            );
            Some(0)
        }
        "is-game-running" => Some(if game_watch::is_poe2_running() { 0 } else { 1 }),
        "doctor" => {
            let cfg_p = config_path();
            let cfg = if cfg_p.exists() {
                match AppConfig::try_load() {
                    Ok((c, _)) => {
                        println!("[OK]   config.toml: {}", cfg_p.display());
                        c
                    }
                    Err(e) => {
                        println!("[FAIL] config.toml parse error: {e}");
                        AppConfig::default()
                    }
                }
            } else {
                println!("[INFO] config.toml not created yet ({})", cfg_p.display());
                AppConfig::default()
            };
            let chk = |ok: bool, label: &str, detail: String| {
                println!("[{}] {label}: {detail}", if ok { "OK  " } else { "WARN" });
            };
            let pob_dir = cfg.resolve_pob_dir();
            chk(pob_dir.exists(), "PoB 2 dir", pob_dir.display().to_string());
            let builds_dir = cfg.resolve_builds_dir();
            let xml_count = fs::read_dir(&builds_dir)
                .map(|rd| {
                    rd.flatten()
                        .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("xml"))
                        .count()
                })
                .unwrap_or(0);
            chk(
                builds_dir.exists() && xml_count > 0,
                "PoB 2 builds",
                format!("{} ({xml_count} .xml files)", builds_dir.display()),
            );
            let settings_xml = cfg.resolve_settings_xml();
            let has_tok = fs::read_to_string(&settings_xml)
                .is_ok_and(|s| s.contains("lastToken=\"") && !s.contains("lastToken=\"\""));
            chk(
                has_tok,
                "GGG OAuth token",
                format!("{} (authorized={has_tok})", settings_xml.display()),
            );
            let bridge = cfg.resolve_bridge_lua();
            let sib_json = bridge.with_file_name("json.lua");
            chk(
                bridge.exists() && sib_json.exists(),
                "Lua bridge",
                format!("{} (json.lua={})", bridge.display(), sib_json.exists()),
            );
            let luajit = cfg.resolve_luajit();
            let luajit_ok = Command::new(&luajit)
                .arg("-v")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success());
            chk(luajit_ok, "LuaJIT", luajit);
            let wl_ok = Command::new("wl-paste")
                .arg("--version")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success());
            chk(wl_ok, "wl-paste", "wl-clipboard".to_string());
            let awk_ok = Command::new("awk")
                .arg("BEGIN { exit 0 }")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success());
            chk(awk_ok, "awk", "POSIX awk (clipboard framing)".to_string());
            let clog = cfg.resolve_client_log();
            chk(
                clog.is_some(),
                "PoE 2 Client.txt",
                clog.map(|p| p.display().to_string()).unwrap_or_else(|| {
                    "not found (set [sync] client_log_path in config.toml)".to_string()
                }),
            );
            let poe2_running = game_watch::is_poe2_running();
            if poe2_running {
                println!("[OK]   PoE 2 process: running");
            } else {
                println!(
                    "[INFO] PoE 2 process: not running (overlay auto-starts when PoE 2 launches)"
                );
            }
            let daemon_ok = send_daemon_rpc(json!({ "action": "ping" })).is_ok();
            let path_unit_enabled = Command::new("systemctl")
                .args(["--user", "is-enabled", "poe2-pob-overlay.path"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success());
            if daemon_ok {
                chk(
                    true,
                    "Daemon socket",
                    format!(
                        "{} (trade HTTP: http://127.0.0.1:{}/)",
                        runtime_sock_path().display(),
                        trade_http::resolve_port(&cfg)
                    ),
                );
            } else if path_unit_enabled && !poe2_running {
                println!(
                    "[OK]   Daemon mode: on-demand armed (poe2-pob-overlay.path — starts with PoE 2)"
                );
            } else {
                chk(
                    false,
                    "Daemon socket",
                    format!(
                        "{} (trade HTTP: http://127.0.0.1:{}/)",
                        runtime_sock_path().display(),
                        trade_http::resolve_port(&cfg)
                    ),
                );
            }
            Some(0)
        }
        "trade-setup" => {
            let cfg = AppConfig::try_load().map(|(c, _)| c).unwrap_or_default();
            let url = format!("http://127.0.0.1:{}/", trade_http::resolve_port(&cfg));
            if send_daemon_rpc(json!({ "action": "ping" })).is_err() {
                eprintln!(
                    "Warning: poe2-pob-overlay daemon does not appear to be running.\n\
                     Start it with: systemctl --user start poe2-pob-overlay.service"
                );
            }
            println!("Opening {url}");
            let _ = Command::new("xdg-open").arg(&url).spawn();
            Some(0)
        }
        "config-path" => {
            println!("{}", config_path().display());
            Some(0)
        }
        "status" => match send_daemon_rpc(json!({ "action": "ping" })) {
            Ok(v) => {
                println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
                Some(0)
            }
            Err(e) => {
                eprintln!("{e}");
                Some(1)
            }
        },
        "sync" => match send_daemon_rpc(json!({ "action": "sync" })) {
            Ok(v) => {
                println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
                let ok = v.get("ok").and_then(|b| b.as_bool()).unwrap_or(false);
                Some(if ok { 0 } else { 1 })
            }
            Err(e) => {
                eprintln!("{e}");
                Some(1)
            }
        },
        "hide" | "reload-ui" | "toggle-pin" | "toggle-compact" | "next-tab" | "prev-tab"
        | "hist-prev" | "hist-next" => {
            let rpc_action = args[1].replace('-', "_");
            match send_daemon_rpc(json!({ "action": rpc_action })) {
                Ok(v) => {
                    println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
                    Some(0)
                }
                Err(e) => {
                    eprintln!("{e}");
                    Some(1)
                }
            }
        }
        "set-drawer" => {
            let Some(drawer) = args.get(2) else {
                eprintln!(
                    "Usage: poe2-pob-overlay set-drawer <none|craft|doctor|queue|maps> [sub_tab]"
                );
                return Some(2);
            };
            let mut payload = json!({ "action": "set_drawer", "drawer": drawer });
            if let Some(sub) = args.get(3) {
                payload["sub_tab"] = json!(sub);
            }
            match send_daemon_rpc(payload) {
                Ok(v) => {
                    println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
                    let ok = v.get("ok").and_then(|b| b.as_bool()).unwrap_or(false);
                    Some(if ok { 0 } else { 1 })
                }
                Err(e) => {
                    eprintln!("{e}");
                    Some(1)
                }
            }
        }
        "set-guide" => {
            let Some(url) = args.get(2) else {
                eprintln!("Usage: poe2-pob-overlay set-guide <url|path> [build_match]");
                return Some(2);
            };
            let explicit_match = args.get(3).map(String::as_str);
            let mut cfg = match load_config_for_cli_mutation() {
                Ok(c) => c,
                Err(e) => {
                    eprintln!("{e}");
                    return Some(1);
                }
            };
            let active_build = if explicit_match.is_none() {
                detect_active_build_name_for_cli(&cfg)
            } else {
                None
            };
            let target = cfg.set_guide_source(url, explicit_match, active_build.as_deref());
            if let Err(e) = cfg.save() {
                eprintln!("Failed to save config: {e}");
                return Some(1);
            }
            println!("Saved guide for profile '{target}': {url}");
            if let Ok(v) = send_daemon_rpc(json!({ "action": "reload_guide", "force": false })) {
                println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
                if v.get("ok").and_then(|b| b.as_bool()) == Some(false) {
                    return Some(1);
                }
            }
            Some(0)
        }
        "clear-guide" => {
            let explicit_match = args.get(2).map(String::as_str);
            let mut cfg = match load_config_for_cli_mutation() {
                Ok(c) => c,
                Err(e) => {
                    eprintln!("{e}");
                    return Some(1);
                }
            };
            let active_build = if explicit_match.is_none() {
                detect_active_build_name_for_cli(&cfg)
            } else {
                None
            };
            let target = cfg.clear_guide_source(explicit_match, active_build.as_deref());
            if let Err(e) = cfg.save() {
                eprintln!("Failed to save config: {e}");
                return Some(1);
            }
            println!("Cleared build guide for profile '{target}'");
            if let Ok(v) = send_daemon_rpc(json!({ "action": "reload_guide", "force": false })) {
                println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
            }
            Some(0)
        }
        "preset" => {
            let Some(preset) = args.get(2) else {
                eprintln!("Usage: poe2-pob-overlay preset <balanced|tank|dps|speed> [build_match]");
                return Some(2);
            };
            if !is_valid_preset(preset) {
                eprintln!(
                    "Invalid preset '{preset}'. Valid presets: balanced, tank (hc/hardcore), dps (boss/glass), speed (mapper/rf)."
                );
                return Some(2);
            }
            let norm_preset = AppConfig::normalize_preset_name(preset);
            let explicit_match = args.get(3).map(String::as_str);
            let mut cfg = match load_config_for_cli_mutation() {
                Ok(c) => c,
                Err(e) => {
                    eprintln!("{e}");
                    return Some(1);
                }
            };
            let active_build = if explicit_match.is_none() {
                detect_active_build_name_for_cli(&cfg)
            } else {
                None
            };
            let target = cfg.set_preset(norm_preset, explicit_match, active_build.as_deref());
            if let Err(e) = cfg.save() {
                eprintln!("Failed to save config: {e}");
                return Some(1);
            }
            println!("Updated preset for '{target}' -> {norm_preset}");
            let _ = send_daemon_rpc(json!({ "action": "ping" }));
            Some(0)
        }
        "theme" => {
            let Some(theme) = args.get(2) else {
                eprintln!("Usage: poe2-pob-overlay theme <poe2|noctalia|obsidian>");
                return Some(2);
            };
            if !is_valid_theme(theme) {
                eprintln!("Invalid theme '{theme}'. Valid themes: poe2 (poe-gold), noctalia, obsidian.");
                return Some(2);
            }
            let norm_theme = theme.to_lowercase();
            let mut cfg = match load_config_for_cli_mutation() {
                Ok(c) => c,
                Err(e) => {
                    eprintln!("{e}");
                    return Some(1);
                }
            };
            cfg.ui.theme = norm_theme.clone();
            if let Err(e) = cfg.save() {
                eprintln!("Failed to save config: {e}");
                return Some(1);
            }
            if send_daemon_rpc(json!({ "action": "reload_ui" })).is_ok() {
                println!("Updated theme -> {norm_theme} (applied live)");
            } else {
                println!("Updated theme -> {norm_theme} (will apply when daemon starts)");
            }
            Some(0)
        }
        "anchor" => {
            let Some(anchor) = args.get(2) else {
                eprintln!("Usage: poe2-pob-overlay anchor <top-right|top-left|bottom-right|bottom-left>");
                return Some(2);
            };
            if !is_valid_anchor(anchor) {
                eprintln!(
                    "Invalid anchor '{anchor}'. Valid anchors: top-right, top-left, bottom-right, bottom-left."
                );
                return Some(2);
            }
            let mut cfg = match load_config_for_cli_mutation() {
                Ok(c) => c,
                Err(e) => {
                    eprintln!("{e}");
                    return Some(1);
                }
            };
            cfg.ui.anchor = anchor.clone();
            cfg.ui.pos_x = None;
            cfg.ui.pos_y = None;
            if let Err(e) = cfg.save() {
                eprintln!("Failed to save config: {e}");
                return Some(1);
            }
            if send_daemon_rpc(json!({ "action": "reload_ui" })).is_ok() {
                println!("Updated anchor -> {anchor} (applied live)");
            } else {
                println!("Updated anchor -> {anchor} (will apply when daemon starts)");
            }
            Some(0)
        }
        "price" => {
            let item_text = match read_price_cli_input(args.get(2).map(String::as_str)) {
                Ok(t) => t,
                Err(e) => {
                    eprintln!("{e}");
                    return Some(1);
                }
            };
            if item_text.trim().is_empty() {
                eprintln!("No item text provided (clipboard is empty).");
                return Some(1);
            }
            match send_daemon_rpc(json!({
                "action": "price",
                "item_text": item_text,
            })) {
                Ok(v) => {
                    println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
                    let ok = v.get("ok").and_then(|b| b.as_bool()).unwrap_or(false);
                    Some(if ok { 0 } else { 1 })
                }
                Err(_) => {
                    let cfg = AppConfig::try_load().map(|(c, _)| c).unwrap_or_default();
                    let league = resolve_cli_price_league(
                        &cfg.price,
                        crate::price::economy::detect_current_league,
                    );
                    let svc = PriceService::new(&cfg.price);
                    let opts = default_price_options(&cfg.price);
                    let est = svc
                        .try_instant_economy_price(&item_text, &league)
                        .unwrap_or_else(|| svc.price_item_live(&item_text, &league, opts));
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&est).unwrap_or_default()
                    );
                    Some(if est.ok { 0 } else { 1 })
                }
            }
        }
        "validate-pricing" => {
            let Some(path) = args.get(2) else {
                eprintln!("Usage: poe2-pob-overlay validate-pricing <json_path>");
                return Some(2);
            };
            let raw = if path == "-" {
                let mut buf = String::new();
                match std::io::stdin().read_to_string(&mut buf) {
                    Ok(_) => buf,
                    Err(e) => {
                        eprintln!("Failed to read stdin: {e}");
                        return Some(1);
                    }
                }
            } else {
                match fs::read_to_string(path) {
                    Ok(s) => s,
                    Err(e) => {
                        eprintln!("Failed to read {path}: {e}");
                        return Some(1);
                    }
                }
            };
            match crate::price::estimate_from_json_snapshot(&raw) {
                Ok(out_json) => {
                    println!("{out_json}");
                    Some(0)
                }
                Err(e) => {
                    eprintln!("{e}");
                    Some(1)
                }
            }
        }
        other => {
            eprintln!("Unknown command '{other}'. Run `poe2-pob-overlay --help`.");
            Some(2)
        }
    }
}

fn read_price_cli_input(arg: Option<&str>) -> Result<String, String> {
    if let Some(a) = arg {
        if a == "-" {
            let mut buf = String::new();
            std::io::stdin()
                .read_to_string(&mut buf)
                .map_err(|e| format!("Failed to read stdin: {e}"))?;
            return Ok(buf);
        }
        if !a.contains('\n') && Path::new(a).is_file() {
            return fs::read_to_string(a).map_err(|e| format!("Failed to read {a}: {e}"));
        }
        return Ok(a.to_string());
    }

    if !std::io::stdin().is_terminal() {
        let mut buf = String::new();
        if std::io::stdin().read_to_string(&mut buf).is_ok() && !buf.trim().is_empty() {
            return Ok(buf);
        }
    }

    let out = match Command::new("wl-paste")
        .args(["--type", "text/plain"])
        .output()
    {
        Ok(o) if o.status.success() && !o.stdout.is_empty() => o,
        _ => Command::new("wl-paste").output().map_err(|e| {
            format!(
                "Failed to run wl-paste ({e}); pass item text, a file path, or pipe via stdin"
            )
        })?,
    };
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "wl-paste exited with status {}: {}",
            out.status,
            stderr.trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

struct PriceJob {
    candidate_raw: String,
    league: String,
    options: PriceQueryOptions,
    debounce_ms: u64,
    generation: u64,
}

#[derive(Default)]
struct ActivePriceState {
    generation: u64,
    active_raw: Option<String>,
}

/// Returns `None` if `job_gen` is still current, `Some(true)` if superseded by a different item
/// (or cancellation) and the UI should clear the old spinner, or `Some(false)` if superseded by
/// a newer request for the exact same `candidate_raw`.
fn check_price_superseded(
    state: &Mutex<ActivePriceState>,
    job_gen: u64,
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
    tx: mpsc::Sender<PriceJob>,
    state: Arc<Mutex<ActivePriceState>>,
}

impl PriceDispatcher {
    fn reserve_generation(&self, candidate_raw: &str) -> u64 {
        let generation = next_price_generation();
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if generation > st.generation {
            st.generation = generation;
            st.active_raw = Some(candidate_raw.to_string());
        }
        generation
    }

    fn enqueue_reserved_inner(
        &self,
        generation: u64,
        candidate_raw: String,
        league: String,
        options: PriceQueryOptions,
        debounce_ms: u64,
    ) -> Option<(String, u64)> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.generation != generation {
            let should_cancel = st.active_raw.as_deref() != Some(candidate_raw.as_str());
            drop(st);
            return should_cancel.then_some((candidate_raw, generation));
        }
        // Keep `self.state` locked across unbounded `tx.send` so channel FIFO order strictly
        // matches monotonic `generation` ordering under concurrent producers.
        let _ = self.tx.send(PriceJob {
            candidate_raw,
            league,
            options,
            debounce_ms,
            generation,
        });
        None
    }

    fn enqueue_reserved(
        &self,
        generation: u64,
        candidate_raw: String,
        league: String,
        options: PriceQueryOptions,
        debounce_ms: u64,
    ) {
        if let Some((raw, gen_id)) =
            self.enqueue_reserved_inner(generation, candidate_raw, league, options, debounce_ms)
        {
            dispatch_ui(UiEvent::PriceCancelled {
                candidate_raw: raw,
                generation: gen_id,
            });
        }
    }

    fn enqueue_with_generation_inner(
        &self,
        generation: u64,
        candidate_raw: String,
        league: String,
        options: PriceQueryOptions,
        debounce_ms: u64,
    ) -> Option<(String, u64)> {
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
        let _ = self.tx.send(PriceJob {
            candidate_raw,
            league,
            options,
            debounce_ms,
            generation,
        });
        None
    }

    fn enqueue_with_generation(
        &self,
        generation: u64,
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
            dispatch_ui(UiEvent::PriceCancelled {
                candidate_raw: raw,
                generation: gen_id,
            });
        }
    }

    pub(crate) fn cancel_pending(&self) {
        let generation = next_price_generation();
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if generation > st.generation {
            st.generation = generation;
            st.active_raw = None;
        }
    }
}

fn drain_latest_price_job(
    mut job: PriceJob,
    rx: &mpsc::Receiver<PriceJob>,
) -> (PriceJob, Vec<(String, u64)>) {
    let mut drained: Vec<(String, u64)> = Vec::new();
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

fn spawn_price_worker(
    price_svc: Arc<PriceService>,
    map_session: Arc<Mutex<DaemonMapSession>>,
) -> PriceDispatcher {
    let (tx, rx) = mpsc::channel::<PriceJob>();
    let state = Arc::new(Mutex::new(ActivePriceState::default()));
    let worker_state = state.clone();

    let _ = thread::Builder::new()
        .name("price-worker".to_string())
        .stack_size(worker_stack_small())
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
                            dispatch_ui(UiEvent::PriceCancelled {
                                candidate_raw: dropped_raw,
                                generation: dropped_gen,
                            });
                        }
                    }
            }

            if let Some(should_cancel) =
                check_price_superseded(&worker_state, job.generation, &job.candidate_raw)
            {
                if should_cancel {
                    dispatch_ui(UiEvent::PriceCancelled {
                        candidate_raw: job.candidate_raw,
                        generation: job.generation,
                    });
                }
                continue;
            }
            if job.debounce_ms > 0 {
                let deadline = Instant::now() + Duration::from_millis(job.debounce_ms);
                let mut cancel_action: Option<bool> = None;
                while Instant::now() < deadline {
                    if let Some(should_cancel) =
                        check_price_superseded(&worker_state, job.generation, &job.candidate_raw)
                    {
                        cancel_action = Some(should_cancel);
                        break;
                    }
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    thread::sleep(remaining.min(Duration::from_millis(50)));
                }
                if cancel_action.is_none() {
                    cancel_action =
                        check_price_superseded(&worker_state, job.generation, &job.candidate_raw);
                }
                if let Some(should_cancel) = cancel_action {
                    if should_cancel {
                        dispatch_ui(UiEvent::PriceCancelled {
                            candidate_raw: job.candidate_raw,
                            generation: job.generation,
                        });
                    }
                    continue;
                }
            }
            let est = price_svc.price_item_live(&job.candidate_raw, &job.league, job.options);
            record_session_drop_if_valuable(
                &map_session,
                &price_svc,
                &job.league,
                &job.candidate_raw,
                &est,
                None,
            );
            if let Some(should_cancel) =
                check_price_superseded(&worker_state, job.generation, &job.candidate_raw)
            {
                if should_cancel {
                    dispatch_ui(UiEvent::PriceCancelled {
                        candidate_raw: job.candidate_raw,
                        generation: job.generation,
                    });
                }
                continue;
            }
            dispatch_ui(UiEvent::PriceUpdate {
                candidate_raw: job.candidate_raw,
                estimate: Box::new(est),
                generation: job.generation,
            });
        }
    });

    PriceDispatcher { tx, state }
}

fn attach_base_craft_hint(
    res: &mut ComparisonResult,
    raw: &str,
    craft_svc: &Arc<Mutex<crate::craft::CraftService>>,
) {
    if res.waystone.is_some() || res.price_only {
        return;
    }
    // NEVER block regular Ctrl+C on a locked CraftService: use try_lock() and fall back to
    // pool=None (which still evaluates curated PoE 2 1.0 iLvl 81/82 & Drop-Tier hints in <0.1 ms).
    let hint = match craft_svc.try_lock() {
        Ok(svc) => svc.evaluate_base(raw),
        Err(_) => crate::craft::evaluate_base_craft_hint_raw(raw, None),
    };
    if hint.worth_crafting
        || !hint.missed_breakpoints.is_empty()
        || hint.drop_tier_note.is_some()
    {
        res.base_craft_hint = Some(hint);
    }
}

#[derive(Default)]
struct DaemonWallet {
    loaded_league: Option<String>,
    state: crate::craft::WalletState,
}

#[derive(Default)]
struct DaemonMapSession {
    loaded_league: Option<String>,
    /// Last explicit non-empty league passed by a foreground handler or config/character source.
    /// `None` when operating in auto-detect mode so a temporary `"Standard"` fallback on tick 0
    /// never pins the poller away from the live detected league.
    explicit_league: Option<String>,
    tracker: crate::maps::SessionTracker,
    seeded_log_path: Option<PathBuf>,
    log_configured: bool,
}

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn ensure_map_session_loaded(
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
    let div_rate = price_svc
        .cached_snapshot(&eff_league)
        .map(|s| s.divine_ex_rate)
        .filter(|r| r.is_finite() && *r > 1.0)
        .unwrap_or_else(|| price_svc.live_rates(&eff_league).0);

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
    } else if div_rate.is_finite() && div_rate > 1.0 {
        ms.tracker.set_divine_exalt_rate(div_rate);
    }

    if let Some(lp) = client_log {
        ms.log_configured = true;
        if ms.seeded_log_path.as_deref() != Some(lp) {
            ms.tracker.seek_to_end(lp);
            ms.seeded_log_path = Some(lp.to_path_buf());
        }
    }
}

/// Passively logs a valued `Ctrl+C` drop (`>= 1.0 Ex` from confirmed economy or live pricing)
/// into the active [`maps::SessionTracker`], with sliding-window dedup preventing double counts.
fn record_session_drop_if_valuable(
    map_session: &Arc<Mutex<DaemonMapSession>>,
    price_svc: &PriceService,
    league: &str,
    raw: &str,
    est: &PriceEstimate,
    client_log: Option<&Path>,
) -> bool {
    if !est.ok || est.loading || est.source == crate::price::SOURCE_OFFLINE_MODEL {
        return false;
    }
    let qty = est.stack_size.unwrap_or(1).max(1) as f64;
    let total_ex = est.fair_ex * qty;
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
        dispatch_ui(UiEvent::MapSessionUpdate {
            snapshot: Box::new(snap),
            log_configured,
        });
        true
    } else {
        false
    }
}

fn build_regex_context_for_engine(
    engine: &Arc<Mutex<PobEngine>>,
    last_base_stats: &Arc<Mutex<std::collections::HashMap<String, f64>>>,
) -> crate::maps::BuildRegexContext {
    let base_stats = last_base_stats
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let (char_level, arch_rep, danger_mods) = {
        let mut eng = lock_engine(engine);
        let ping = eng.ping();
        let lv = ping
            .get("character")
            .and_then(|c| c.get("level"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as u32;
        (
            lv,
            eng.current_archetype_report(),
            eng.config.waystone.danger_mods.clone(),
        )
    };
    let mut ctx = crate::maps::BuildRegexContext::from_build_state(
        &base_stats,
        char_level,
        arch_rep.as_ref(),
        &danger_mods,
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

fn spawn_map_session_poller(
    engine: Arc<Mutex<PobEngine>>,
    price_svc: Arc<PriceService>,
    map_session: Arc<Mutex<DaemonMapSession>>,
    initial_league: String,
    initial_client_log: Option<PathBuf>,
) {
    let _ = thread::Builder::new()
        .name("map-session-poller".to_string())
        .stack_size(worker_stack_small())
        .spawn(move || {
            let mut league = initial_league;
            let mut client_log = initial_client_log;
            let mut ticks_since_log_probe: u32 = 0;
            let cfg_path = config_path();
            let mut last_cfg_stamp = watch_file_stamp(&cfg_path);
            let mut economy_synced = false;

            // Initial load & broadcast
            let (mut last_state_key, mut last_broadcast_epoch) = {
                let now = now_epoch_secs();
                let mut ms = map_session.lock().unwrap_or_else(|e| e.into_inner());
                ensure_map_session_loaded(&mut ms, &league, &price_svc, client_log.as_deref());
                ms.log_configured = client_log.is_some();
                let snap = ms.tracker.snapshot(now);
                let init_key = (
                    snap.in_map,
                    snap.active_zone.clone(),
                    snap.maps_completed,
                    snap.deaths,
                    snap.drops_logged,
                );
                dispatch_ui(UiEvent::MapSessionUpdate {
                    snapshot: Box::new(snap),
                    log_configured: ms.log_configured,
                });
                (Some(init_key), now)
            };

            loop {
                thread::sleep(Duration::from_secs(2));
                if SHUTDOWN_REQUESTED.load(Ordering::Acquire) {
                    break;
                }

                ticks_since_log_probe = ticks_since_log_probe.wrapping_add(1);
                let cur_cfg_stamp = watch_file_stamp(&cfg_path);
                let cfg_changed = cur_cfg_stamp != last_cfg_stamp;
                if cfg_changed {
                    last_cfg_stamp = cur_cfg_stamp;
                }
                let periodic_probe = ticks_since_log_probe.is_multiple_of(15);
                let should_sync_econ =
                    !economy_synced && price_svc.cached_snapshot(&price_svc.effective_league(&league)).is_some();
                let probed_engine =
                    cfg_changed || should_sync_econ || (periodic_probe && client_log.is_none());
                if probed_engine {
                    let (found_log, fresh_league) = {
                        let mut eng = lock_engine(&engine);
                        let lg = resolve_active_league_cached(&mut eng, Some(price_svc.as_ref()));
                        let log_opt = if client_log.is_none() || cfg_changed {
                            eng.config.resolve_client_log()
                        } else {
                            None
                        };
                        (log_opt, lg)
                    };
                    if should_sync_econ {
                        economy_synced = true;
                    }
                    if found_log.is_some() {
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
                    } else if let Some(ref exp) = ms.explicit_league
                        && !exp.is_empty()
                        && !exp.eq_ignore_ascii_case(&league)
                    {
                        // Follow explicit foreground league changes without ever pinning a
                        // transient `"Standard"` auto-detect fallback.
                        league = exp.clone();
                    }
                    ensure_map_session_loaded(&mut ms, &league, &price_svc, client_log.as_deref());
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
                    // Zero-alloc state key check BEFORE cloning full session history!
                    let (in_map, active_zone, maps_completed, deaths, drops_logged) =
                        ms.tracker.state_key(now);
                    let changed = match last_state_key.as_ref() {
                        Some((p_in, p_zone, p_maps, p_deaths, p_drops)) => {
                            *p_in != in_map
                                || p_zone.as_str() != active_zone
                                || *p_maps != maps_completed
                                || *p_deaths != deaths
                                || *p_drops != drops_logged
                        }
                        None => true,
                    };
                    let periodic_in_map =
                        in_map && now.saturating_sub(last_broadcast_epoch) >= 5;
                    if changed || periodic_in_map {
                        let snap = ms.tracker.snapshot(now);
                        last_state_key = Some((
                            snap.in_map,
                            snap.active_zone.clone(),
                            snap.maps_completed,
                            snap.deaths,
                            snap.drops_logged,
                        ));
                        last_broadcast_epoch = now;
                        Some((snap, ms.log_configured))
                    } else {
                        None
                    }
                };
                if let Some((snap, log_configured)) = to_broadcast {
                    dispatch_ui(UiEvent::MapSessionUpdate {
                        snapshot: Box::new(snap),
                        log_configured,
                    });
                }
            }
        });
}

fn is_valid_drawer_name(s: &str) -> bool {
    matches!(
        s.trim().to_ascii_lowercase().as_str(),
        "none" | "close" | "compact" | "craft" | "doctor" | "guide" | "queue" | "price" | "maps"
    )
}

/// Lazily loads `~/.cache/poe2-pob-overlay/wallet_<league>.json` on first currency `Ctrl+C`,
/// Craft open, or Wallet edit. If no wallet file exists yet for the league, auto-seeds
/// `budget_ex` to `25%` of `CharacterWealth` (minimum 50 Ex).
fn ensure_wallet_loaded(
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

static CRAFT_POOL_LOAD_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
static SYNC_NOW_IN_FLIGHT: AtomicBool = AtomicBool::new(false);

struct AtomicFlagGuard(&'static AtomicBool);

impl Drop for AtomicFlagGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

fn panic_payload_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "unexpected worker panic".to_string()
    }
}

/// Lazily loads PoB 2's PoE 2 1.0 `CraftPool` once (single-flight across craft & doctor workers);
/// releases `PobEngine` lock BEFORE JSON parse and never holds `engine` and `craft_svc` together.
fn ensure_craft_pool_loaded(
    engine: &Arc<Mutex<PobEngine>>,
    craft_svc: &Arc<Mutex<crate::craft::CraftService>>,
) {
    if craft_svc
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_pool_loaded()
    {
        return;
    }
    let _single_flight = CRAFT_POOL_LOAD_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if craft_svc
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_pool_loaded()
    {
        return;
    }
    let exported_bytes = {
        let mut eng = lock_engine(engine);
        eng.load_or_export_craft_pool_bytes()
    };
    match exported_bytes {
        Ok(bytes) => {
            match serde_json::from_slice::<crate::craft::CraftPoolExport>(&bytes) {
                Ok(export) => {
                    drop(bytes);
                    craft_svc
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .load_pool_from_export(export);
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

const MAX_CLIPBOARD_COPY_BYTES: usize = 64 * 1024;

fn copy_text_to_wayland_clipboard(text: &str) -> Result<(), String> {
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

enum CraftJob {
    Report {
        generation: u64,
        candidate_raw: String,
        slot: String,
    },
    SolvePlan {
        generation: u64,
        candidate_raw: String,
        slot: String,
        targets: Vec<crate::craft::solver::CraftTargetSpec>,
        mode: crate::craft::solver::SolveMode,
        budget_ex: Option<f64>,
    },
    EvalBenchPob {
        generation: u64,
        virtual_raw: String,
        slot: String,
    },
}

fn spawn_craft_worker(
    engine: Arc<Mutex<PobEngine>>,
    price_svc: Arc<PriceService>,
    craft_svc: Arc<Mutex<crate::craft::CraftService>>,
    wallet: Arc<Mutex<DaemonWallet>>,
) -> mpsc::Sender<CraftJob> {
    let (tx, rx) = mpsc::channel::<CraftJob>();
    if let Err(e) = thread::Builder::new()
        .name("craft-worker".to_string())
        .spawn(move || {
            while let Ok(first_job) = rx.recv() {
                // Coalesce queued jobs per kind so a newer Report never drops a SolvePlan or
                // EvalBenchPob job (and vice versa).
                type PendingPlanJob = (
                    u64,
                    String,
                    String,
                    Vec<crate::craft::solver::CraftTargetSpec>,
                    crate::craft::solver::SolveMode,
                    Option<f64>,
                );
                let mut latest_report: Option<(u64, String, String)> = None;
                let mut latest_plan: Option<PendingPlanJob> = None;
                let mut latest_bench: Option<(u64, String, String)> = None;

                let mut push_job = |j: CraftJob| match j {
                    CraftJob::Report {
                        generation,
                        candidate_raw,
                        slot,
                    } => {
                        if latest_report.as_ref().is_none_or(|(g, _, _)| generation >= *g) {
                            latest_report = Some((generation, candidate_raw, slot));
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
                            latest_plan =
                                Some((generation, candidate_raw, slot, targets, mode, budget_ex));
                        }
                    }
                    CraftJob::EvalBenchPob {
                        generation,
                        virtual_raw,
                        slot,
                    } => {
                        if latest_bench.as_ref().is_none_or(|(g, _, _)| generation >= *g) {
                            latest_bench = Some((generation, virtual_raw, slot));
                        }
                    }
                };
                push_job(first_job);
                while let Ok(more) = rx.try_recv() {
                    push_job(more);
                }

                // ── 1. Deterministic + M2 Craft Report ──
                if let Some((job_gen, candidate_raw, slot)) = latest_report
                    && CRAFT_REQ_GEN.load(Ordering::Acquire) == job_gen
                {
                    let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        ensure_craft_pool_loaded(&engine, &craft_svc);
                        if CRAFT_REQ_GEN.load(Ordering::Acquire) != job_gen {
                            return;
                        }

                        let (league, build_path, sensitivities, guide_targets) = {
                            let mut eng = lock_engine(&engine);
                            let league = resolve_active_league(&mut eng, Some(price_svc.as_ref()));
                            let build_path = eng.active_build_path();
                            let sensitivities = eng
                                .current_archetype_report()
                                .map(|r| r.stat_sensitivities)
                                .unwrap_or_default();
                            let mut targets: Vec<String> = Vec::new();
                            if let Some(gp) = eng.current_guide_progress()
                                && !slot.is_empty()
                                && let Some(list) = gp.slot_target_affixes.get(&slot).or_else(|| {
                                    gp.slot_target_affixes
                                        .iter()
                                        .find(|(k, _)| k.eq_ignore_ascii_case(&slot))
                                        .map(|(_, v)| v)
                                })
                            {
                                targets.extend(list.iter().cloned());
                            }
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
                            dispatch_ui(UiEvent::WalletUpdated {
                                wallet: Box::new(wallet_snap.clone()),
                                refresh_craft: false,
                            });
                        }

                        if CRAFT_REQ_GEN.load(Ordering::Acquire) != job_gen {
                            return;
                        }

                        let (mut report, pool_arc, weights_arc) = {
                            let mut svc = craft_svc.lock().unwrap_or_else(|e| e.into_inner());
                            let wt = svc.ensure_weights_arc();
                            let rep = svc.analyze_item_with_context(
                                &candidate_raw,
                                Some(&wallet_snap),
                                economy_opt.as_deref(),
                                &sensitivities,
                                &guide_targets,
                            );
                            (rep, svc.pool_arc(), Some(wt))
                        };
                        if CRAFT_REQ_GEN.load(Ordering::Acquire) != job_gen {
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
                                        eprintln!("Warning: eval_item_mod_removals failed: {e}");
                                    }
                                }
                            }
                        }

                        if CRAFT_REQ_GEN.load(Ordering::Acquire) != job_gen {
                            return;
                        }

                        dispatch_ui(UiEvent::CraftReportReady {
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
                        eprintln!("Error: craft-worker panicked on report gen {job_gen}: {msg}");
                        dispatch_ui(UiEvent::CraftReportError {
                            generation: job_gen,
                            message: format!("Craft analysis failed: {msg}"),
                        });
                    }
                }

                // ── 2. Craft M3 Dual MDP Solver + 10k Concrete MC Verification ──
                if let Some((plan_gen, candidate_raw, _slot, targets, mode, budget_ex)) =
                    latest_plan
                    && CRAFT_PLAN_GEN.load(Ordering::Acquire) == plan_gen
                {
                    let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        ensure_craft_pool_loaded(&engine, &craft_svc);
                        if CRAFT_PLAN_GEN.load(Ordering::Acquire) != plan_gen {
                            return;
                        }

                        let (pool_opt, weights_arc, rules_config) = {
                            let mut svc = craft_svc.lock().unwrap_or_else(|e| e.into_inner());
                            let wt = svc.ensure_weights_arc();
                            (svc.pool_arc(), wt, svc.rules_config)
                        };
                        let Some(pool) = pool_opt else {
                            dispatch_ui(UiEvent::CraftPlanError {
                                generation: plan_gen,
                                message: "Craft modifier pool failed to load from PoB 2."
                                    .to_string(),
                            });
                            return;
                        };

                        let (league, build_path) = {
                            let mut eng = lock_engine(&engine);
                            (
                                resolve_active_league(&mut eng, Some(price_svc.as_ref())),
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
                        wallet_snap.budget_ex =
                            budget_ex.filter(|b| b.is_finite() && *b > 0.0);
                        if mode == crate::craft::SolveMode::SsfOwnedOnly {
                            wallet_snap.mode = crate::craft::BudgetMode::SsfOwnedOnly;
                        }

                        let item =
                            crate::craft::CraftItemState::parse(&candidate_raw, Some(&pool));
                        let cfg = crate::craft::CraftSolverConfig {
                            mode,
                            rules_config,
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

                        if CRAFT_PLAN_GEN.load(Ordering::Acquire) != plan_gen {
                            return;
                        }

                        dispatch_ui(UiEvent::CraftPlanReady {
                            candidate_raw,
                            generation: plan_gen,
                            plan: Box::new(plan_report),
                        });
                    }));
                    if let Err(payload) = run {
                        let msg = panic_payload_message(payload.as_ref());
                        eprintln!("Error: craft-worker panicked on plan gen {plan_gen}: {msg}");
                        dispatch_ui(UiEvent::CraftPlanError {
                            generation: plan_gen,
                            message: format!("Craft planner failed: {msg}"),
                        });
                    }
                }

                // ── 3. Virtual Bench Readonly PoB 2 Diff ──
                if let Some((bench_gen, virtual_raw, slot)) = latest_bench
                    && BENCH_POB_GEN.load(Ordering::Acquire) == bench_gen
                {
                    let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        let cmp = {
                            let mut eng = lock_engine(&engine);
                            eng.compare_item_readonly(&virtual_raw)
                        };
                        if BENCH_POB_GEN.load(Ordering::Acquire) != bench_gen {
                            return;
                        }
                        if let Some(ev) = cmp
                            .slots
                            .iter()
                            .find(|s| !slot.is_empty() && s.slot.eq_ignore_ascii_case(&slot))
                            .or_else(|| cmp.slots.first())
                        {
                            let d = &ev.deltas;
                            let dps_pct =
                                if ev.skills.len() > 1 && d.rotation_old_dps > 0.0 {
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
                            dispatch_ui(UiEvent::BenchPobDeltaReady {
                                generation: bench_gen,
                                dps_pct,
                                ehp_pct,
                                max_hit_delta,
                                summary,
                            });
                        } else {
                            dispatch_ui(UiEvent::BenchPobDeltaReady {
                                generation: bench_gen,
                                dps_pct: 0.0,
                                ehp_pct: 0.0,
                                max_hit_delta: 0.0,
                                summary: cmp
                                    .error
                                    .unwrap_or_else(|| "Could not compare virtual item in PoB 2.".to_string()),
                            });
                        }
                    }));
                    if let Err(payload) = run {
                        let msg = panic_payload_message(payload.as_ref());
                        eprintln!("Error: craft-worker panicked on bench PoB gen {bench_gen}: {msg}");
                        dispatch_ui(UiEvent::BenchPobDeltaReady {
                            generation: bench_gen,
                            dps_pct: 0.0,
                            ehp_pct: 0.0,
                            max_hit_delta: 0.0,
                            summary: format!("Virtual PoB eval failed: {msg}"),
                        });
                    }
                }
            }
        })
    {
        eprintln!("Warning: failed to spawn craft-worker thread: {e}");
    }
    tx
}

fn spawn_doctor_worker(
    engine: Arc<Mutex<PobEngine>>,
    price_svc: Arc<PriceService>,
    craft_svc: Arc<Mutex<crate::craft::CraftService>>,
) -> mpsc::Sender<u64> {
    let (tx, rx) = mpsc::channel::<u64>();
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
                if DOCTOR_REQ_GEN.load(Ordering::Acquire) != generation {
                    continue;
                }

                let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    // Lazily load CraftPool once so all 958 Liquid Emotion anoint recipes are available!
                    ensure_craft_pool_loaded(&engine, &craft_svc);
                    if DOCTOR_REQ_GEN.load(Ordering::Acquire) != generation {
                        return;
                    }

                    let league = {
                        let mut eng = lock_engine(&engine);
                        resolve_active_league(&mut eng, Some(price_svc.as_ref()))
                    };
                    let eff_league = price_svc.effective_league(&league);
                    let economy_opt = price_svc.cached_snapshot(&eff_league);

                    // Lock `craft_svc` briefly ONLY to clone `Option<Arc<CraftPool>>`, drop it,
                    // then lock `engine` — NEVER hold `engine` and `craft_svc` simultaneously!
                    let pool_opt: Option<Arc<crate::craft::CraftPool>> = {
                        let csvc = craft_svc.lock().unwrap_or_else(|e| e.into_inner());
                        csvc.pool_arc()
                    };
                    let report = {
                        let eng = lock_engine(&engine);
                        eng.build_doctor_report(
                            economy_opt.as_deref(),
                            pool_opt.as_deref(),
                            &eff_league,
                        )
                    };

                    if DOCTOR_REQ_GEN.load(Ordering::Acquire) != generation {
                        return;
                    }
                    dispatch_ui(UiEvent::BuildDoctorReady {
                        generation,
                        report: Box::new(report),
                    });
                }));
                if let Err(payload) = run {
                    let msg = panic_payload_message(payload.as_ref());
                    eprintln!("Error: doctor-worker panicked on generation {generation}: {msg}");
                    dispatch_ui(UiEvent::BuildDoctorError {
                        generation,
                        message: format!("Build Doctor failed: {msg}"),
                    });
                }
            }
        })
    {
        eprintln!("Warning: failed to spawn doctor-worker thread: {e}");
    }
    tx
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
fn spawn_clipboard_watcher(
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

#[allow(clippy::too_many_arguments)]
fn spawn_ui_action_worker(
    engine: Arc<Mutex<PobEngine>>,
    price_svc: Arc<PriceService>,
    craft_svc: Arc<Mutex<crate::craft::CraftService>>,
    wallet: Arc<Mutex<DaemonWallet>>,
    map_session: Arc<Mutex<DaemonMapSession>>,
    last_base_stats: Arc<Mutex<std::collections::HashMap<String, f64>>>,
    craft_tx: mpsc::Sender<CraftJob>,
    doctor_tx: mpsc::Sender<u64>,
    action_rx: mpsc::Receiver<UiAction>,
    price_dispatcher: PriceDispatcher,
) {
    let _ = thread::Builder::new()
        .name("ui-action".to_string())
        .stack_size(worker_stack_medium())
        .spawn(move || {
        while let Ok(act) = action_rx.recv() {
            match act {
                UiAction::Equip { item_text, slot } => {
                    let (ok, msg, arch_rep) = {
                        let mut eng = lock_engine(&engine);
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
                    dispatch_ui(UiEvent::EquipDone {
                        ok,
                        message: msg,
                        item_raw: item_text,
                        slot,
                        archetype_report: arch_rep.map(Box::new),
                    });
                }
                UiAction::SyncNow => {
                    if SYNC_NOW_IN_FLIGHT
                        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                        .is_err()
                    {
                        dispatch_ui(UiEvent::StatusToast {
                            message: "Sync already in progress…".to_string(),
                            is_err: false,
                        });
                    } else {
                        let eng_sync = engine.clone();
                        let psvc_sync = price_svc.clone();
                        let spawned = thread::Builder::new()
                            .name("sync-now".to_string())
                            .spawn(move || {
                                let _flag_guard = AtomicFlagGuard(&SYNC_NOW_IN_FLIGHT);
                                let (ok, msg, gp, arch_rep) = match run_sync_unlocked(
                                    &eng_sync,
                                    Some(psvc_sync.as_ref()),
                                    "manual",
                                ) {
                                    Ok(v) => {
                                        let ch =
                                            v.get("character").and_then(|x| x.as_str()).unwrap_or("");
                                        let lv =
                                            v.get("level").and_then(|x| x.as_i64()).unwrap_or(0);
                                        let eng_g = lock_engine(&eng_sync);
                                        let gp = eng_g.current_guide_progress();
                                        let ar = eng_g.current_archetype_report();
                                        (
                                            true,
                                            format!("✓ Synced {ch} (Lv {lv}) from PoE 2"),
                                            gp,
                                            ar,
                                        )
                                    }
                                    Err(e) => {
                                        let gp = lock_engine(&eng_sync).current_guide_progress();
                                        (false, format!("Sync error: {e}"), gp, None)
                                    }
                                };
                                dispatch_ui(UiEvent::SyncDone {
                                    ok,
                                    message: msg,
                                    guide_progress: gp,
                                    archetype_report: arch_rep.map(Box::new),
                                });
                            });
                        if let Err(e) = spawned {
                            SYNC_NOW_IN_FLIGHT.store(false, Ordering::Release);
                            let gp = lock_engine(&engine).current_guide_progress();
                            dispatch_ui(UiEvent::SyncDone {
                                ok: false,
                                message: format!("Sync error: failed to spawn sync thread: {e}"),
                                guide_progress: gp,
                                archetype_report: None,
                            });
                        }
                    }
                }
                UiAction::SetAnchor(new_anchor) => {
                    if is_valid_anchor(&new_anchor) {
                        let pending_guide = {
                            let mut eng = lock_engine(&engine);
                            match AppConfig::persist_ui_anchor(&new_anchor) {
                                Ok(true) => {
                                    sync_engine_after_ui_self_persist(
                                        &mut eng,
                                        Some(price_svc.as_ref()),
                                    );
                                }
                                Ok(false) => {}
                                Err(e) => {
                                    eprintln!("Warning: failed to persist ui.anchor: {e}");
                                }
                            }
                            eng.config.ui.anchor = new_anchor;
                            eng.config.ui.pos_x = None;
                            eng.config.ui.pos_y = None;
                            eng.pending_remote_guide_source()
                        };
                        if let Some(src) = pending_guide {
                            spawn_background_guide_fetch(engine.clone(), src, false);
                        }
                    }
                }
                UiAction::SetPosition { x, y } => {
                    let nx = x.max(0);
                    let ny = y.max(0);
                    let pending_guide = {
                        let mut eng = lock_engine(&engine);
                        match AppConfig::persist_ui_position(nx, ny) {
                            Ok(true) => {
                                sync_engine_after_ui_self_persist(
                                    &mut eng,
                                    Some(price_svc.as_ref()),
                                );
                            }
                            Ok(false) => {}
                            Err(e) => {
                                eprintln!("Warning: failed to persist ui.pos_x/pos_y: {e}");
                            }
                        }
                        eng.config.ui.pos_x = Some(nx);
                        eng.config.ui.pos_y = Some(ny);
                        eng.pending_remote_guide_source()
                    };
                    if let Some(src) = pending_guide {
                        spawn_background_guide_fetch(engine.clone(), src, false);
                    }
                }
                UiAction::SetScale(new_scale) => {
                    let clamped = crate::config::UiConfig::clamp_scale(new_scale);
                    let rounded = (clamped * 100.0).round() / 100.0;
                    let pending_guide = {
                        let mut eng = lock_engine(&engine);
                        match AppConfig::persist_ui_scale(rounded) {
                            Ok(true) => {
                                sync_engine_after_ui_self_persist(
                                    &mut eng,
                                    Some(price_svc.as_ref()),
                                );
                            }
                            Ok(false) => {}
                            Err(e) => {
                                eprintln!("Warning: failed to persist ui.scale: {e}");
                            }
                        }
                        eng.config.ui.scale = rounded;
                        eng.pending_remote_guide_source()
                    };
                    if let Some(src) = pending_guide {
                        spawn_background_guide_fetch(engine.clone(), src, false);
                    }
                }
                UiAction::SetGuideStage {
                    index,
                    slots,
                    candidate_raw,
                } => {
                    let (gp, slot_matches, refreshed) = {
                        let mut eng = lock_engine(&engine);
                        let build_name = eng.active_build_name();
                        let refreshed = eng.mutate_and_reevaluate_cached(&candidate_raw, |eng| {
                            if let Err(e) = AppConfig::persist_guide_stage(&build_name, index) {
                                eprintln!("Warning: failed to persist guide_stage: {e}");
                            } else {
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
                    dispatch_ui(UiEvent::GuideUpdate {
                        guide_progress: gp,
                        slot_matches,
                        candidate_raw,
                        stage_manual: Some(index.is_some()),
                        refreshed: refreshed.map(Box::new),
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
                        );
                    }
                    Err(err_msg) => {
                        dispatch_ui(UiEvent::GuideStatus {
                            loading: false,
                            source: None,
                            status: None,
                            error: Some(err_msg),
                            stage_manual: None,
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
                        );
                    } else {
                        dispatch_ui(UiEvent::GuideStatus {
                            loading: false,
                            source: None,
                            status: None,
                            error: Some("No build guide linked to refresh.".to_string()),
                            stage_manual: None,
                        });
                    }
                }
                UiAction::ClearGuide { candidate_raw } => {
                    let build_name = lock_engine(&engine).active_build_name();
                    if let Err(e) = AppConfig::persist_guide_source(None, None, Some(&build_name)) {
                        dispatch_ui(UiEvent::GuideStatus {
                            loading: false,
                            source: None,
                            status: None,
                            error: Some(format!("Failed to clear guide in config.toml: {e}")),
                            stage_manual: None,
                        });
                    } else {
                        GUIDE_FETCH_GEN.fetch_add(1, Ordering::AcqRel);
                        let refreshed = {
                            let mut eng = lock_engine(&engine);
                            eng.mutate_and_reevaluate_cached(&candidate_raw, |eng| {
                                let _ = eng.reload_config_if_changed();
                                eng.set_stage_override(None);
                                price_svc.update_config(&eng.config.price);
                            })
                        };
                        dispatch_ui(UiEvent::GuideUpdate {
                            guide_progress: None,
                            slot_matches: Vec::new(),
                            candidate_raw: String::new(),
                            stage_manual: Some(false),
                            refreshed: refreshed.map(Box::new),
                        });
                    }
                }
                UiAction::ToggleRotationSkill {
                    skill,
                    include,
                    candidate_raw,
                } => {
                    let refreshed = {
                        let mut eng = lock_engine(&engine);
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
                        dispatch_ui(UiEvent::ComparisonRefreshed {
                            result: Box::new(res),
                            status: Some(msg),
                        });
                    }
                }
                UiAction::CyclePreset { candidate_raw } => {
                    let (next_preset, refreshed) = {
                        let mut eng = lock_engine(&engine);
                        let _ = eng.reload_config_if_changed();
                        let build_name = eng.active_build_name();
                        let cur = eng.active_profile().preset;
                        let next = AppConfig::next_preset_name(&cur).to_string();
                        if let Err(e) = AppConfig::persist_preset(&build_name, &next) {
                            eprintln!("Warning: failed to persist scoring preset: {e}");
                        } else {
                            let _ = eng.reload_config_if_changed();
                            price_svc.update_config(&eng.config.price);
                        }
                        let refreshed = if !candidate_raw.is_empty() && is_poe_item(&candidate_raw) {
                            let mut res = eng.compare(&candidate_raw);
                            let price_cfg = eng.config.price.clone();
                            if price_cfg.enabled {
                                let league = if !res.character.last_league.trim().is_empty() {
                                    resolve_league_with_hint(&price_cfg, &res.character.last_league)
                                } else {
                                    resolve_active_league(&mut eng, Some(price_svc.as_ref()))
                                };
                                attach_sell_policy(&mut res, &price_svc, &price_cfg, &league);
                            }
                            attach_base_craft_hint(&mut res, &candidate_raw, &craft_svc);
                            Some(Box::new(res))
                        } else {
                            None
                        };
                        (next, refreshed)
                    };
                    dispatch_ui(UiEvent::PresetUpdate {
                        preset: next_preset,
                        refreshed,
                    });
                }
                UiAction::PriceItem {
                    candidate_raw,
                    options,
                    persist_prefs,
                    generation,
                } => {
                    let same_base = options.same_base;
                    let instant_only = options.instant_only;
                    let match_corrupted = options.match_corrupted;
                    let clamped_ratio = PriceConfig::clamp_min_roll_ratio(options.min_roll_ratio);
                    let mut opts = options;
                    opts.min_roll_ratio = clamped_ratio;
                    let (league, pending_guide) = {
                        let mut eng = lock_engine(&engine);
                        let league = resolve_active_league(&mut eng, Some(price_svc.as_ref()));
                        if persist_prefs {
                            eng.config.price.same_base_default = same_base;
                            eng.config.price.instant_only_default = instant_only;
                            eng.config.price.match_corrupted_default = match_corrupted;
                            eng.config.price.default_min_roll_ratio = clamped_ratio;
                            price_svc.update_config(&eng.config.price);
                        }
                        (league, eng.pending_remote_guide_source())
                    };
                    if let Some(src) = pending_guide {
                        spawn_background_guide_fetch(engine.clone(), src, false);
                    }
                    price_dispatcher.enqueue_with_generation(
                        generation,
                        candidate_raw,
                        league,
                        opts,
                        0,
                    );
                    if persist_prefs {
                        let persist_pending = {
                            let mut eng = lock_engine(&engine);
                            reload_config_and_notify_ui(&mut eng, Some(price_svc.as_ref()));
                            match AppConfig::persist_price_prefs(
                                same_base,
                                instant_only,
                                match_corrupted,
                                clamped_ratio,
                            ) {
                                Ok(true) => {
                                    reload_config_and_notify_ui(&mut eng, Some(price_svc.as_ref()));
                                }
                                Ok(false) => {}
                                Err(e) => {
                                    eprintln!("Warning: failed to persist price preferences: {e}");
                                }
                            }
                            eng.config.price.same_base_default = same_base;
                            eng.config.price.instant_only_default = instant_only;
                            eng.config.price.match_corrupted_default = match_corrupted;
                            eng.config.price.default_min_roll_ratio = clamped_ratio;
                            price_svc.update_config(&eng.config.price);
                            eng.pending_remote_guide_source()
                        };
                        if let Some(src) = persist_pending {
                            spawn_background_guide_fetch(engine.clone(), src, false);
                        }
                    }
                }
                UiAction::CycleSellStrictness => {
                    let (next_preset, price_cfg, league, build_file, pending_guide) = {
                        let mut eng = lock_engine(&engine);
                        // Reload any external config edits BEFORE reading/mutating price settings
                        let league = resolve_active_league(&mut eng, Some(price_svc.as_ref()));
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
                        if let Err(e) = eng.config.persist_sell_strictness(
                            &next_preset,
                            None,
                            min_ex,
                            max_ex,
                            None,
                        ) {
                            eprintln!("Warning: failed to persist sell strictness: {e}");
                        } else {
                            // Refresh eng.config_mtime & propagate any concurrent external edits
                            reload_config_and_notify_ui(&mut eng, Some(price_svc.as_ref()));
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
                        (
                            next_preset,
                            eng.config.price.clone(),
                            league,
                            build_file,
                            pending_guide,
                        )
                    };
                    if let Some(src) = pending_guide {
                        spawn_background_guide_fetch(engine.clone(), src, false);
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
                        Some("bad"),
                        &dummy_est,
                        wealth.as_ref(),
                        Some(&price_cfg),
                    );
                    let hint = crate::ui::format::format_sell_threshold_hint(&sd, div_rate);
                    dispatch_ui(UiEvent::SellPolicyUpdate {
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
                    if CRAFT_REQ_GEN.load(Ordering::Acquire) == generation
                        && let Err(e) = craft_tx.send(CraftJob::Report {
                            generation,
                            candidate_raw,
                            slot,
                        })
                    {
                        eprintln!("Error: craft-worker channel closed: {e}");
                        dispatch_ui(UiEvent::CraftReportError {
                            generation,
                            message: "Craft worker unavailable — please restart overlay"
                                .to_string(),
                        });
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
                    if CRAFT_PLAN_GEN.load(Ordering::Acquire) == generation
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
                        dispatch_ui(UiEvent::CraftPlanError {
                            generation,
                            message: "Craft planner unavailable — please restart overlay"
                                .to_string(),
                        });
                    }
                }
                UiAction::EvalVirtualBenchPob {
                    virtual_raw,
                    slot,
                    generation,
                } => {
                    if BENCH_POB_GEN.load(Ordering::Acquire) == generation
                        && let Err(e) = craft_tx.send(CraftJob::EvalBenchPob {
                            generation,
                            virtual_raw,
                            slot,
                        })
                    {
                        eprintln!("Error: craft-worker channel closed on EvalVirtualBenchPob: {e}");
                        dispatch_ui(UiEvent::BenchPobDeltaReady {
                            generation,
                            dps_pct: 0.0,
                            ehp_pct: 0.0,
                            max_hit_delta: 0.0,
                            summary: "Virtual PoB worker unavailable.".to_string(),
                        });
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
                        resolve_active_league(&mut eng, Some(price_svc.as_ref()))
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
                                open_safe_url_detached(&url);
                                dispatch_ui(UiEvent::StatusToast {
                                    message: "✓ Opened Trade2 Buy-Similar search".to_string(),
                                    is_err: false,
                                });
                            } else {
                                eprintln!("Refusing to open non-allowlisted craft buy URL: {url}");
                                dispatch_ui(UiEvent::StatusToast {
                                    message: "Blocked unsafe Trade2 URL.".to_string(),
                                    is_err: true,
                                });
                            }
                        }
                        Err(e) => {
                            dispatch_ui(UiEvent::StatusToast {
                                message: e,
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
                            resolve_active_league(&mut eng, Some(price_svc.as_ref())),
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
                    dispatch_ui(UiEvent::WalletUpdated {
                        wallet: Box::new(snap),
                        refresh_craft: true,
                    });
                }
                UiAction::AdjustWalletStack { name, delta } => {
                    let (league, build_path) = {
                        let mut eng = lock_engine(&engine);
                        (
                            resolve_active_league(&mut eng, Some(price_svc.as_ref())),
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
                    dispatch_ui(UiEvent::WalletUpdated {
                        wallet: Box::new(snap),
                        refresh_craft: true,
                    });
                }
                UiAction::RequestBuildDoctor { generation } => {
                    if DOCTOR_REQ_GEN.load(Ordering::Acquire) == generation
                        && let Err(e) = doctor_tx.send(generation)
                    {
                        eprintln!("Error: doctor-worker channel closed: {e}");
                        dispatch_ui(UiEvent::BuildDoctorError {
                            generation,
                            message: "Build Doctor worker unavailable — please restart overlay"
                                .to_string(),
                        });
                    }
                }
                UiAction::CopyPriceText(text) => {
                    if let Err(err) = copy_text_to_wayland_clipboard(&text) {
                        eprintln!("Warning: {err}");
                        dispatch_ui(UiEvent::StatusToast {
                            message: err,
                            is_err: true,
                        });
                    }
                }
                UiAction::CopyRegexText(text) => {
                    if let Err(err) = copy_text_to_wayland_clipboard(&text) {
                        eprintln!("Warning: {err}");
                        dispatch_ui(UiEvent::StatusToast {
                            message: err,
                            is_err: true,
                        });
                    }
                }
                UiAction::ResetMapSession => {
                    let (league, client_log) = {
                        let mut eng = lock_engine(&engine);
                        (
                            resolve_active_league(&mut eng, Some(price_svc.as_ref())),
                            eng.config.resolve_client_log(),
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
                        ms.log_configured = client_log.is_some();
                        ms.tracker.reset();
                        if let Err(e) = ms.tracker.save() {
                            eprintln!("Warning: failed saving reset map session: {e}");
                        }
                        (ms.tracker.snapshot(now), ms.log_configured)
                    };
                    dispatch_ui(UiEvent::MapSessionUpdate {
                        snapshot: Box::new(snap),
                        log_configured,
                    });
                    dispatch_ui(UiEvent::StatusToast {
                        message: "✓ Map session reset".to_string(),
                        is_err: false,
                    });
                }
                UiAction::RequestMapSession => {
                    let (league, client_log) = {
                        let mut eng = lock_engine(&engine);
                        (
                            resolve_active_league(&mut eng, Some(price_svc.as_ref())),
                            eng.config.resolve_client_log(),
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
                    let ctx = build_regex_context_for_engine(&engine, &last_base_stats);
                    dispatch_ui(UiEvent::BuildRegexContextReady(Box::new(ctx)));
                    dispatch_ui(UiEvent::MapSessionUpdate {
                        snapshot: Box::new(snap),
                        log_configured,
                    });
                }
                UiAction::OpenUrl(url) => {
                    if is_safe_open_url(&url) {
                        open_safe_url_detached(&url);
                    } else {
                        eprintln!("Refusing to open non-allowlisted URL: {url}");
                    }
                }
            }
        }
    });
}

fn open_safe_url_detached(url: &str) {
    match Command::new("xdg-open")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => {
            let child_slot = Arc::new(Mutex::new(Some(child)));
            let child_bg = Arc::clone(&child_slot);
            let spawned = thread::Builder::new()
                .name("xdg-open-reaper".to_string())
                .stack_size(worker_stack_small())
                .spawn(move || {
                    if let Some(mut c) = child_bg.lock().ok().and_then(|mut g| g.take()) {
                        let _ = c.wait();
                    }
                });
            if spawned.is_err()
                && let Some(mut c) = child_slot.lock().ok().and_then(|mut g| g.take())
            {
                let _ = c.wait();
            }
        }
        Err(e) => {
            eprintln!("Warning: failed to run xdg-open: {e}");
            dispatch_ui(UiEvent::StatusToast {
                message: format!("Failed to open browser: {e}"),
                is_err: true,
            });
        }
    }
}

fn handle_control_connection(
    mut stream: UnixStream,
    engine: Arc<Mutex<PobEngine>>,
    price_svc: Arc<PriceService>,
    craft_svc: Arc<Mutex<crate::craft::CraftService>>,
    last_base_stats: Arc<Mutex<std::collections::HashMap<String, f64>>>,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    let mut raw = String::new();
    if (&mut stream)
        .take(MAX_SOCKET_REQ_BYTES)
        .read_to_string(&mut raw)
        .is_err()
    {
        return;
    }
    let req: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
    let action = req
        .get("action")
        .and_then(|v| v.as_str())
        .unwrap_or("compare");

    let out_bytes: Vec<u8> = match action {
        "ping" => {
            let (v, pending_guide) = {
                let mut eng = lock_engine(&engine);
                reload_config_and_notify_ui(&mut eng, Some(price_svc.as_ref()));
                let v = eng.ping();
                let pending = eng.pending_remote_guide_source();
                (v, pending)
            };
            if let Some(src) = pending_guide {
                spawn_background_guide_fetch(engine.clone(), src, false);
            }
            serde_json::to_vec(&v).unwrap_or_default()
        }
        "hide" => {
            dispatch_ui(UiEvent::Hide);
            br#"{"ok":true}"#.to_vec()
        }
        "reload_ui" => {
            let (ui_cfg, reloaded, pending_guide) = {
                let mut eng = lock_engine(&engine);
                let reloaded = reload_config_and_notify_ui(&mut eng, Some(price_svc.as_ref()));
                price_svc.update_config(&eng.config.price);
                (
                    eng.config.ui.clone(),
                    reloaded,
                    eng.pending_remote_guide_source(),
                )
            };
            if !reloaded {
                dispatch_ui(UiEvent::ReloadUiConfig(ui_cfg));
            }
            if let Some(src) = pending_guide {
                spawn_background_guide_fetch(engine.clone(), src, false);
            }
            br#"{"ok":true}"#.to_vec()
        }
        "toggle_pin" => {
            dispatch_ui(UiEvent::TogglePin);
            br#"{"ok":true}"#.to_vec()
        }
        "toggle_compact" => {
            dispatch_ui(UiEvent::ToggleCompact);
            br#"{"ok":true}"#.to_vec()
        }
        "next_tab" => {
            dispatch_ui(UiEvent::NextTab);
            br#"{"ok":true}"#.to_vec()
        }
        "prev_tab" => {
            dispatch_ui(UiEvent::PrevTab);
            br#"{"ok":true}"#.to_vec()
        }
        "hist_prev" => {
            dispatch_ui(UiEvent::HistPrev);
            br#"{"ok":true}"#.to_vec()
        }
        "hist_next" => {
            dispatch_ui(UiEvent::HistNext);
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
                    "error": format!("Invalid drawer '{drawer}'; expected none|craft|doctor|queue|maps"),
                }))
                .unwrap_or_default()
            } else {
                dispatch_ui(UiEvent::SetDrawer {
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
            let v = match run_sync_unlocked(&engine, Some(price_svc.as_ref()), "rpc") {
                Ok(v) => {
                    let ch = v.get("character").and_then(|x| x.as_str()).unwrap_or("");
                    let lv = v.get("level").and_then(|x| x.as_i64()).unwrap_or(0);
                    let (gp, ar) = {
                        let eng_g = lock_engine(&engine);
                        (eng_g.current_guide_progress(), eng_g.current_archetype_report())
                    };
                    dispatch_ui(UiEvent::SyncDone {
                        ok: true,
                        message: format!("✓ Synced {ch} (Lv {lv}) from PoE 2"),
                        guide_progress: gp,
                        archetype_report: ar.map(Box::new),
                    });
                    v
                }
                Err(e) => {
                    let gp = lock_engine(&engine).current_guide_progress();
                    dispatch_ui(UiEvent::SyncDone {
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
            let item_text = req
                .get("item_text")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let slot = req.get("slot").and_then(|v| v.as_str()).unwrap_or("");
            let v = {
                let mut eng = lock_engine(&engine);
                match eng.equip_item(item_text, slot) {
                    Ok(v) => v,
                    Err(e) => json!({ "ok": false, "error": e.to_string() }),
                }
            };
            serde_json::to_vec(&v).unwrap_or_default()
        }
        "reload_guide" => {
            let force_param = req.get("force").and_then(|v| v.as_bool());

            enum ReloadPlan {
                AlreadyUpToDate(Box<Option<GuideProgress>>),
                Cleared,
                Fetch { desired: String, force: bool },
            }

            let plan = {
                let mut eng = lock_engine(&engine);
                let cfg_reloaded =
                    reload_config_and_notify_ui(&mut eng, Some(price_svc.as_ref()));
                let desired_src = eng
                    .active_profile()
                    .guide_source
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                let force_refresh = force_param.unwrap_or(!cfg_reloaded);

                match desired_src {
                    None => ReloadPlan::Cleared,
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

            let (v, updated_gp, should_dispatch_guide, stage_manual, err_status) = match plan {
                ReloadPlan::AlreadyUpToDate(gp) => {
                    let gp = *gp;
                    let dispatch = gp.is_some();
                    let sm = lock_engine(&engine).active_profile().guide_stage.is_some();
                    (json!({ "ok": true, "guide": gp }), gp, dispatch, Some(sm), None)
                }
                ReloadPlan::Cleared => (
                    json!({ "ok": true, "guide": Value::Null }),
                    None,
                    true,
                    Some(false),
                    None,
                ),
                ReloadPlan::Fetch { desired, force } => {
                    dispatch_ui(UiEvent::GuideStatus {
                        loading: true,
                        source: Some(desired.clone()),
                        status: Some("⏳ Loading guide…".to_string()),
                        error: None,
                        stage_manual: None,
                    });
                    // Perform ALL network HTTP and file I/O completely unlocked!
                    match crate::guide::fetch_guide_unlocked(&desired, force) {
                        Ok(fetched) => {
                            let mut eng = lock_engine(&engine);
                            let still_desired = eng
                                .active_profile()
                                .guide_source
                                .as_deref()
                                .map(str::trim)
                                == Some(desired.as_str());
                            if !still_desired {
                                let gp = eng.current_guide_progress();
                                (
                                    json!({
                                        "ok": false,
                                        "error": "Guide source changed during reload",
                                        "guide": gp,
                                    }),
                                    None,
                                    false,
                                    None,
                                    None,
                                )
                            } else {
                                match eng.apply_fetched_guide_opts(&desired, fetched, !force) {
                                    Ok(()) => {
                                        clear_guide_fetch_failure(&desired);
                                        let gp = eng.current_guide_progress();
                                        let sm = eng.active_profile().guide_stage.is_some();
                                        let dispatch = gp.is_some();
                                        (
                                            json!({ "ok": true, "guide": gp }),
                                            gp,
                                            dispatch,
                                            Some(sm),
                                            None,
                                        )
                                    }
                                    Err(e) => {
                                        let msg = e.to_string();
                                        (
                                            json!({ "ok": false, "error": msg }),
                                            None,
                                            false,
                                            None,
                                            Some((desired, msg)),
                                        )
                                    }
                                }
                            }
                        }
                        Err(e) => {
                            let msg = e.to_string();
                            (
                                json!({ "ok": false, "error": msg }),
                                None,
                                false,
                                None,
                                Some((desired, msg)),
                            )
                        }
                    }
                }
            };

            if should_dispatch_guide {
                dispatch_ui(UiEvent::GuideUpdate {
                    guide_progress: updated_gp,
                    slot_matches: Vec::new(),
                    candidate_raw: String::new(),
                    stage_manual,
                    refreshed: None,
                });
            } else if let Some((src, err_msg)) = err_status {
                dispatch_ui(UiEvent::GuideStatus {
                    loading: false,
                    source: Some(src),
                    status: None,
                    error: Some(err_msg),
                    stage_manual: None,
                });
            }
            serde_json::to_vec(&v).unwrap_or_default()
        }
        "guide" => {
            let (v, pending_guide) = {
                let mut eng = lock_engine(&engine);
                reload_config_and_notify_ui(&mut eng, Some(price_svc.as_ref()));
                let v = json!({ "ok": true, "guide": eng.current_guide_progress() });
                let pending = eng.pending_remote_guide_source();
                (v, pending)
            };
            if let Some(src) = pending_guide {
                spawn_background_guide_fetch(engine.clone(), src, false);
            }
            serde_json::to_vec(&v).unwrap_or_default()
        }
        "price" => {
            let item_text = req
                .get("item_text")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if item_text.trim().is_empty() {
                br#"{"ok":false,"error":"missing item_text"}"#.to_vec()
            } else {
                let (price_cfg, league, pending_guide) = {
                    let mut eng = lock_engine(&engine);
                    reload_config_and_notify_ui(&mut eng, Some(price_svc.as_ref()));
                    let cfg = eng.config.price.clone();
                    let league = req
                        .get("league")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| resolve_active_league(&mut eng, Some(price_svc.as_ref())));
                    let pending = eng.pending_remote_guide_source();
                    (cfg, league, pending)
                };
                if let Some(src) = pending_guide {
                    spawn_background_guide_fetch(engine.clone(), src, false);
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
        _ => {
            let item_text = req
                .get("item_text")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let show_ui = req
                .get("show_ui")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            if crate::maps::is_tablet_or_relic(item_text) {
                let (price_cfg, league, sync_info, build_name, archetype_report) = {
                    let mut eng = lock_engine(&engine);
                    reload_config_and_notify_ui(&mut eng, Some(price_svc.as_ref()));
                    let cfg = eng.config.price.clone();
                    let lg = resolve_active_league(&mut eng, Some(price_svc.as_ref()));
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
                        rarity: header.rarity.clone(),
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
                    let envelope = types::ComparisonEnvelope {
                        result: res.clone(),
                        tablet_relic: Some(tr_report.clone()),
                    };
                    let bytes = serde_json::to_vec(&envelope).unwrap_or_else(|e| {
                        serde_json::to_vec(&json!({ "ok": false, "error": e.to_string() }))
                            .unwrap_or_default()
                    });
                    if show_ui {
                        dispatch_ui(UiEvent::TabletRelicScanned {
                            raw_text: item_text.to_string(),
                            report: Box::new(tr_report),
                        });
                        dispatch_ui(UiEvent::Show {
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
                    let mut eng = lock_engine(&engine);
                    reload_config_and_notify_ui(&mut eng, Some(price_svc.as_ref()));
                    let res = eng.compare(item_text);
                    let price_cfg = eng.config.price.clone();
                    let league = if !res.character.last_league.trim().is_empty() {
                        resolve_league_with_hint(&price_cfg, &res.character.last_league)
                    } else {
                        resolve_active_league(&mut eng, Some(price_svc.as_ref()))
                    };
                    let pending = eng.pending_remote_guide_source();
                    (res, price_cfg, league, pending)
                };
                if !res.base_stats.is_empty() {
                    *last_base_stats.lock().unwrap_or_else(|e| e.into_inner()) =
                        res.base_stats.clone();
                }
                if let Some(src) = pending_guide {
                    spawn_background_guide_fetch(engine.clone(), src, false);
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
                    dispatch_ui(UiEvent::Show {
                        result: Box::new(res),
                        price_gen: None,
                    });
                }
                bytes
            }
        }
    };

    let _ = stream.write_all(&out_bytes);
}

fn spawn_control_socket(
    engine: Arc<Mutex<PobEngine>>,
    price_svc: Arc<PriceService>,
    craft_svc: Arc<Mutex<crate::craft::CraftService>>,
    last_base_stats: Arc<Mutex<std::collections::HashMap<String, f64>>>,
) {
    let sock_path = runtime_sock_path();
    let _ = thread::Builder::new()
        .name("control-socket".to_string())
        .stack_size(worker_stack_small())
        .spawn(move || {
        if SHUTDOWN_REQUESTED.load(Ordering::Acquire) {
            return;
        }
        if let Err(e) = prepare_sock_dir(&sock_path) {
            eprintln!("failed to prepare socket dir for {:?}: {e}", sock_path);
            return;
        }
        if SHUTDOWN_REQUESTED.load(Ordering::Acquire) {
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
        if let Ok(meta) = fs::metadata(&sock_path) {
            let slot = SOCKET_IDENTITY.get_or_init(|| Mutex::new(None));
            *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some((meta.dev(), meta.ino()));
        }
        if let Err(e) = fs::set_permissions(&sock_path, fs::Permissions::from_mode(0o600)) {
            eprintln!("warning: failed to chmod 0600 {:?}: {e}", sock_path);
        }
        println!("poe2-pob-overlay listening on {:?}", sock_path);

        for mut stream in listener.incoming().flatten() {
            if SHUTDOWN_REQUESTED.load(Ordering::Acquire) {
                break;
            }
            let prev = ACTIVE_SOCKET_CONNS.fetch_add(1, Ordering::AcqRel);
            if prev >= MAX_SOCKET_CONNS {
                ACTIVE_SOCKET_CONNS.fetch_sub(1, Ordering::AcqRel);
                let _ = stream.write_all(
                    br#"{"ok":false,"error":"too many concurrent socket requests"}"#,
                );
                continue;
            }
            let eng = engine.clone();
            let psvc = price_svc.clone();
            let csvc = craft_svc.clone();
            let lbs = last_base_stats.clone();
            let _ = thread::Builder::new()
                .name("socket-conn".to_string())
                .stack_size(worker_stack_medium())
                .spawn(move || {
                    let _guard = SocketConnGuard;
                    handle_control_connection(stream, eng, psvc, csvc, lbs);
                });
        }
    });
}

fn spawn_config_watcher(engine: Arc<Mutex<PobEngine>>, price_svc: Arc<PriceService>) {
    let _ = thread::Builder::new()
        .name("config-watcher".to_string())
        .stack_size(worker_stack_small())
        .spawn(move || {
            let path = config_path();
            let mut last_stamp = watch_file_stamp(&path);
            loop {
                thread::sleep(Duration::from_secs(2));
                let cur_stamp = watch_file_stamp(&path);
                if cur_stamp != last_stamp {
                    last_stamp = cur_stamp;
                    let pending_guide = {
                        let mut eng = lock_engine(&engine);
                        reload_config_and_notify_ui(&mut eng, Some(price_svc.as_ref()));
                        eng.pending_remote_guide_source()
                    };
                    if let Some(src) = pending_guide {
                        spawn_background_guide_fetch(engine.clone(), src, false);
                    }
                }
            }
        });
}

fn start_client_log_watcher(
    engine: Arc<Mutex<PobEngine>>,
    price_svc: Arc<PriceService>,
    log_path: PathBuf,
    cooldown_secs: u64,
    settle_ms: u64,
) {
    println!("Watching PoE 2 Client.txt at {:?}", log_path);
    sync::spawn_client_log_watcher(log_path, cooldown_secs, settle_ms, move |reason| {
        let (auto_sync_enabled, pending_guide) = {
            let mut eng = lock_engine(&engine);
            reload_config_and_notify_ui(&mut eng, Some(price_svc.as_ref()));
            (eng.config.sync.auto_sync, eng.pending_remote_guide_source())
        };
        if let Some(src) = pending_guide {
            spawn_background_guide_fetch(engine.clone(), src, false);
        }
        if !auto_sync_enabled {
            return;
        }
        match run_sync_unlocked(&engine, Some(price_svc.as_ref()), reason) {
            Ok(v) => {
                let ch = v.get("character").and_then(|x| x.as_str()).unwrap_or("");
                let lv = v.get("level").and_then(|x| x.as_i64()).unwrap_or(0);
                println!("Auto-sync ({reason}) ok: {ch} Lv {lv}");
                let (gp, ar) = {
                    let eng_g = lock_engine(&engine);
                    (eng_g.current_guide_progress(), eng_g.current_archetype_report())
                };
                dispatch_ui(UiEvent::SyncDone {
                    ok: true,
                    message: format!("✓ Auto-synced {ch} (Lv {lv}) ({reason})"),
                    guide_progress: gp,
                    archetype_report: ar.map(Box::new),
                });
            }
            Err(e) => {
                eprintln!("Auto-sync ({reason}) error: {e}");
                let gp = lock_engine(&engine).current_guide_progress();
                dispatch_ui(UiEvent::SyncDone {
                    ok: false,
                    message: format!("Auto-sync ({reason}) error: {e}"),
                    guide_progress: gp,
                    archetype_report: None,
                });
            }
        }
    });
}

fn cleanup_daemon_resources() {
    SHUTDOWN_REQUESTED.store(true, Ordering::Release);
    focus_watch::shutdown_focus_watcher();
    if let Some(slot) = CLIPBOARD_CHILD.get()
        && let Some(mut child) = slot.lock().unwrap_or_else(|e| e.into_inner()).take()
    {
        let _ = child.kill();
        let _ = child.wait();
    }
    if let Some(engine) = DAEMON_ENGINE.get() {
        let deadline = Instant::now() + Duration::from_millis(750);
        loop {
            match engine.try_lock() {
                Ok(mut eng) => {
                    eng.kill_bridge();
                    break;
                }
                Err(std::sync::TryLockError::Poisoned(e)) => {
                    e.into_inner().kill_bridge();
                    break;
                }
                Err(std::sync::TryLockError::WouldBlock) => {
                    if Instant::now() >= deadline {
                        break;
                    }
                    thread::sleep(Duration::from_millis(25));
                }
            }
        }
    }
    if let Some(slot) = SOCKET_IDENTITY.get()
        && let Some((dev, ino)) = slot.lock().unwrap_or_else(|e| e.into_inner()).take()
    {
        let sock_path = runtime_sock_path();
        if let Ok(meta) = fs::metadata(&sock_path)
            && meta.dev() == dev
            && meta.ino() == ino
        {
            let _ = fs::remove_file(&sock_path);
        }
    }
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if let Some(code) = handle_cli(&args) {
        std::process::exit(code);
    }
    let launch_opts = parse_daemon_args(&args)
        .ok()
        .flatten()
        .unwrap_or_default();

    // Configure glibc malloc arenas & default 2D GSK renderer BEFORE GTK4 initializes or any
    // threads spawn (strictly single-threaded here -> sound to call `mallopt` / `env::set_var`).
    glibc_mem::configure_arenas();
    let (boot_cfg, _) = AppConfig::load_or_create();
    let env_gsk = env::var("GSK_RENDERER").ok();
    if let Some(rend) = resolve_effective_gsk_renderer(env_gsk.as_deref(), &boot_cfg.ui) {
        // SAFETY: called strictly single-threaded at process startup before GTK init or thread spawns.
        unsafe {
            env::set_var("GSK_RENDERER", rend);
        }
    }
    let boot_cfg_slot = RefCell::new(Some(boot_cfg));

    let app = Application::builder()
        .application_id("dev.poe2.pob.overlay")
        .build();

    let started = Cell::new(false);
    app.connect_activate(move |app| {
        if started.replace(true) {
            return;
        }

        // Keep GTK application alive even if the compositor destroys/closes the overlay window.
        OVERLAY_APP.with(|cell| {
            *cell.borrow_mut() = Some(app.clone());
        });
        HOLD_GUARD.with(|cell| {
            *cell.borrow_mut() = Some(app.hold());
        });

        // Build UI immediately on the GTK main thread so Wayland stays responsive while
        // LuaJIT startup and any remote guide fetch run asynchronously on a worker thread.
        let boot_cfg = boot_cfg_slot
            .borrow_mut()
            .take()
            .unwrap_or_else(|| AppConfig::load_or_create().0);
        let (action_tx, action_rx) = mpsc::channel::<UiAction>();
        let ui = OverlayUi::build(app, &boot_cfg.ui, action_tx);
        OVERLAY_UI.with(|cell| {
            *cell.borrow_mut() = Some(ui);
        });

        focus_watch::start_focus_watcher(|snap| {
            dispatch_ui(UiEvent::FocusChanged(snap));
        });

        #[cfg(unix)]
        {
            unsafe extern "C" {
                fn g_unix_signal_add(
                    signum: std::ffi::c_int,
                    function: extern "C" fn(*mut std::ffi::c_void) -> std::ffi::c_int,
                    user_data: *mut std::ffi::c_void,
                ) -> u32;
            }
            extern "C" fn on_unix_sigint(_: *mut std::ffi::c_void) -> std::ffi::c_int {
                dispatch_ui(UiEvent::Shutdown("SIGINT".to_string()));
                0 // G_SOURCE_REMOVE
            }
            extern "C" fn on_unix_sigterm(_: *mut std::ffi::c_void) -> std::ffi::c_int {
                dispatch_ui(UiEvent::Shutdown("SIGTERM".to_string()));
                0 // G_SOURCE_REMOVE
            }
            // SAFETY: libglib-2.0 is linked by gtk4; `g_unix_signal_add` dispatches callbacks
            // on the GLib main loop thread (not in signal context) and returns G_SOURCE_REMOVE.
            unsafe {
                g_unix_signal_add(2, on_unix_sigint, std::ptr::null_mut());
                g_unix_signal_add(15, on_unix_sigterm, std::ptr::null_mut());
            }
        }

        let exit_when_game_closes = !launch_opts.always_on && boot_cfg.sync.exit_when_game_closes;
        let follow_game = !launch_opts.always_on && launch_opts.follow_game && exit_when_game_closes;
        game_watch::start_game_lifecycle_watcher(follow_game, exit_when_game_closes, |reason| {
            dispatch_ui(UiEvent::Shutdown(reason.to_string()));
        });

        thread::spawn(move || {
            let engine = match PobEngine::new() {
                Ok(e) => Arc::new(Mutex::new(e)),
                Err(err) => {
                    eprintln!("Fatal: failed to initialize PoB 2 engine: {err:#}");
                    std::process::exit(1);
                }
            };
            let _ = DAEMON_ENGINE.set(engine.clone());
            if SHUTDOWN_REQUESTED.load(Ordering::Acquire) {
                lock_engine(&engine).kill_bridge();
                return;
            }

            let (
                ui_cfg,
                sync_cfg,
                price_cfg,
                active_league,
                client_log,
                trade_port,
                pending_guide,
                init_guide_src,
                init_stage_manual,
            ) = {
                let mut eng = lock_engine(&engine);
                let league = resolve_active_league(&mut eng, None);
                let prof = eng.active_profile();
                (
                    eng.config.ui.clone(),
                    eng.config.sync.clone(),
                    eng.config.price.clone(),
                    league,
                    eng.config.resolve_client_log(),
                    trade_http::resolve_port(&eng.config),
                    eng.pending_remote_guide_source(),
                    prof.guide_source
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty()),
                    prof.guide_stage.is_some(),
                )
            };
            dispatch_ui(UiEvent::ReloadUiConfig(ui_cfg));
            if init_guide_src.is_some() || init_stage_manual {
                dispatch_ui(UiEvent::GuideStatus {
                    loading: false,
                    source: init_guide_src,
                    status: None,
                    error: None,
                    stage_manual: Some(init_stage_manual),
                });
            }
            if let Some(src) = pending_guide {
                spawn_background_guide_fetch(engine.clone(), src, false);
            }

            let price_svc = Arc::new(PriceService::new(&price_cfg));
            let map_session = Arc::new(Mutex::new(DaemonMapSession::default()));
            let last_base_stats =
                Arc::new(Mutex::new(std::collections::HashMap::<String, f64>::new()));
            if price_cfg.enabled {
                PriceService::warm_cache_async(price_svc.clone(), active_league.clone());
            }
            let price_dispatcher = spawn_price_worker(price_svc.clone(), map_session.clone());
            spawn_map_session_poller(
                engine.clone(),
                price_svc.clone(),
                map_session.clone(),
                active_league,
                client_log.clone(),
            );

            // Optional startup background sync so the character XML is immediately fresh
            if sync_cfg.auto_sync && sync_cfg.sync_on_startup {
                let eng_boot = engine.clone();
                let psvc_boot = price_svc.clone();
                let _ = thread::Builder::new()
                    .name("startup-sync".to_string())
                    .stack_size(worker_stack_medium())
                    .spawn(move || {
                        match run_sync_unlocked(&eng_boot, Some(psvc_boot.as_ref()), "startup") {
                            Ok(v) => {
                                let ch = v.get("character").and_then(|x| x.as_str()).unwrap_or("");
                                let lv = v.get("level").and_then(|x| x.as_i64()).unwrap_or(0);
                                println!("Startup sync ok: {ch} Lv {lv}");
                                let (gp, ar) = {
                                    let eng_g = lock_engine(&eng_boot);
                                    (eng_g.current_guide_progress(), eng_g.current_archetype_report())
                                };
                                dispatch_ui(UiEvent::SyncDone {
                                    ok: true,
                                    message: format!("✓ Synced {ch} (Lv {lv}) on startup"),
                                    guide_progress: gp,
                                    archetype_report: ar.map(Box::new),
                                });
                            }
                            Err(e) => eprintln!("Startup sync skipped: {e}"),
                        }
                        trim_process_heap();
                    });
            }

            // Client.txt watcher for automatic zone-change & level-up sync
            if sync_cfg.auto_sync {
                if let Some(log_path) = client_log {
                    start_client_log_watcher(
                        engine.clone(),
                        price_svc.clone(),
                        log_path,
                        sync_cfg.cooldown_secs,
                        sync_cfg.zone_settle_ms,
                    );
                } else {
                    println!(
                        "PoE 2 Client.txt not found yet; retrying every 30s (set [sync] client_log_path in config.toml if needed)"
                    );
                    let eng_retry = engine.clone();
                    let psvc_retry = price_svc.clone();
                    let _ = thread::Builder::new()
                        .name("client-log-retry".to_string())
                        .stack_size(worker_stack_small())
                        .spawn(move || loop {
                        thread::sleep(Duration::from_secs(30));
                        let (found, pending) = {
                            let mut eng = lock_engine(&eng_retry);
                            reload_config_and_notify_ui(&mut eng, Some(psvc_retry.as_ref()));
                            let pending = eng.pending_remote_guide_source();
                            let found = if !eng.config.sync.auto_sync {
                                None
                            } else {
                                eng.config.resolve_client_log().map(|p| {
                                    (
                                        p,
                                        eng.config.sync.cooldown_secs,
                                        eng.config.sync.zone_settle_ms,
                                    )
                                })
                            };
                            (found, pending)
                        };
                        if let Some(src) = pending {
                            spawn_background_guide_fetch(eng_retry.clone(), src, false);
                        }
                        if let Some((log_path, cooldown_secs, settle_ms)) = found {
                            start_client_log_watcher(
                                eng_retry,
                                psvc_retry,
                                log_path,
                                cooldown_secs,
                                settle_ms,
                            );
                            break;
                        }
                    });
                }
            }

            let craft_svc = Arc::new(Mutex::new(crate::craft::CraftService::new()));
            let wallet = Arc::new(Mutex::new(DaemonWallet::default()));
            let craft_tx = spawn_craft_worker(
                engine.clone(),
                price_svc.clone(),
                craft_svc.clone(),
                wallet.clone(),
            );
            let doctor_tx =
                spawn_doctor_worker(engine.clone(), price_svc.clone(), craft_svc.clone());

            spawn_config_watcher(engine.clone(), price_svc.clone());
            spawn_clipboard_watcher(
                engine.clone(),
                price_svc.clone(),
                craft_svc.clone(),
                wallet.clone(),
                map_session.clone(),
                last_base_stats.clone(),
                price_dispatcher.clone(),
            );
            spawn_ui_action_worker(
                engine.clone(),
                price_svc.clone(),
                craft_svc.clone(),
                wallet,
                map_session,
                last_base_stats.clone(),
                craft_tx,
                doctor_tx,
                action_rx,
                price_dispatcher.clone(),
            );
            trade_http::spawn_trade_http_server(
                engine.clone(),
                price_svc.clone(),
                price_dispatcher,
                trade_port,
            );
            spawn_control_socket(engine, price_svc, craft_svc, last_base_stats);
            // Reclaim transient cold-startup TOML/JSON/XML parse heap pages back to the OS.
            trim_process_heap();
        });
    });

    let prog = args.first().map(String::as_str).unwrap_or("poe2-pob-overlay");
    app.run_with_args(&[prog]);
    cleanup_daemon_resources();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_trade_url_rejects_traversal_queries_fragments_and_backslashes() {
        assert!(is_safe_trade_url(
            "https://www.pathofexile.com/trade2/search/poe2/Standard/abc123"
        ));
        assert!(!is_safe_trade_url(
            "https://www.pathofexile.com/trade2/search/poe2/../account"
        ));
        assert!(!is_safe_trade_url(
            "https://www.pathofexile.com/trade2/search/poe2/Standard?q=1"
        ));
        assert!(!is_safe_trade_url(
            "https://www.pathofexile.com/trade2/search/poe2/Standard#frag"
        ));
        assert!(!is_safe_trade_url(
            "https://www.pathofexile.com/trade2/search\\evil"
        ));
        assert!(!is_safe_trade_url(
            "https://www.pathofexile.com/trade2/search/poe2/Standard\n"
        ));
        assert!(!is_safe_trade_url("https://evil.example.com/trade2/search"));
        assert!(!is_safe_trade_url(
            "https://www.pathofexile.com/trade2/search@evil"
        ));
    }

    #[test]
    fn safe_wiki_and_open_url_allowlist_validates_strictly() {
        assert!(is_safe_wiki_url("https://www.poe2wiki.net/wiki/Armour"));
        assert!(is_safe_wiki_url(
            "https://www.poe2wiki.net/wiki/Energy_Shield"
        ));
        assert!(is_safe_open_url("https://www.poe2wiki.net/wiki/Armour"));
        assert!(is_safe_open_url(
            "https://www.pathofexile.com/trade2/search/poe2/Standard/abc123"
        ));
        assert!(is_safe_open_url(
            "https://www.pathofexile.com/trade2/search/poe2/Standard?q=%7B%22query%22%3A%7B%7D%7D"
        ));
        assert!(!is_safe_open_url(
            "https://www.pathofexile.com/trade2/search/poe2/Standard?q=1"
        ));
        assert!(!is_safe_open_url(
            "https://www.pathofexile.com/trade2/search/poe2/Standard?q=%7B%7D&evil=1"
        ));

        // Empty slug, non-HTTPS, userinfo/at-sign, traversal, spaces, other domains, control chars
        let bad = [
            "https://www.poe2wiki.net/wiki/",
            "http://www.poe2wiki.net/wiki/Armour",
            "http://www.pathofexile.com/trade2/search/poe2/Standard/abc",
            "https://www.poe2wiki.net@evil.com/wiki/Armour",
            "https://www.poe2wiki.net/wiki/Armour@evil",
            "https://www.poe2wiki.net/wiki/../api.php",
            "https://www.poe2wiki.net/wiki/Energy Shield",
            "https://www.poe2wiki.net/wiki/Armour?action=edit",
            "https://www.poe2wiki.net/wiki/Armour#top",
            "https://www.poe2wiki.net/wiki/Armour\\evil",
            "https://www.poe2wiki.net/wiki/Armour\n",
            "https://www.poe2wiki.net/wiki/Armour\x00",
            "https://www.poe2wiki.net/wiki/Armour\t",
            "https://evil.example.com/wiki/Armour",
            "file:///etc/passwd",
            "javascript:alert(1)",
        ];
        for url in bad {
            assert!(!is_safe_wiki_url(url), "wiki URL should be rejected: {url:?}");
            assert!(!is_safe_open_url(url), "open URL should be rejected: {url:?}");
        }
    }

    #[test]
    fn resolve_league_with_hint_leaves_empty_for_live_autodetection() {
        let mut cfg = PriceConfig {
            league: None,
            ..Default::default()
        };
        assert_eq!(resolve_league_with_hint(&cfg, ""), "");
        assert_eq!(resolve_league_with_hint(&cfg, "   "), "");
        assert_eq!(resolve_league_with_hint(&cfg, "  Dawn of the Hunt  "), "Dawn of the Hunt");

        cfg.league = Some("  Fate of the Vaal ".to_string());
        assert_eq!(
            resolve_league_with_hint(&cfg, "Dawn of the Hunt"),
            "Fate of the Vaal"
        );

        cfg.league = Some("   ".to_string());
        assert_eq!(resolve_league_with_hint(&cfg, ""), "");
    }

    #[test]
    fn check_price_superseded_distinguishes_new_item_vs_same_item_recheck() {
        let state = Mutex::new(ActivePriceState {
            generation: 1,
            active_raw: Some("item_a".to_string()),
        });
        // Active generation matches -> not superseded
        assert_eq!(check_price_superseded(&state, 1, "item_a"), None);

        // Newer job for the SAME item -> superseded, but must NOT cancel the active spinner
        {
            let mut st = state.lock().unwrap();
            st.generation = 2;
            st.active_raw = Some("item_a".to_string());
        }
        assert_eq!(check_price_superseded(&state, 1, "item_a"), Some(false));

        // Newer job for a DIFFERENT item -> superseded, MUST cancel item_a spinner
        {
            let mut st = state.lock().unwrap();
            st.generation = 3;
            st.active_raw = Some("item_b".to_string());
        }
        assert_eq!(check_price_superseded(&state, 2, "item_a"), Some(true));

        // Cancelled (active_raw = None) -> superseded, MUST cancel item_b spinner
        {
            let mut st = state.lock().unwrap();
            st.generation = 4;
            st.active_raw = None;
        }
        assert_eq!(check_price_superseded(&state, 3, "item_b"), Some(true));
    }

    #[test]
    fn attach_sell_policy_marks_manual_fixed_threshold_as_custom() {
        let cfg = PriceConfig {
            fixed_sell_threshold_ex: Some(75.0),
            ..Default::default()
        };
        let svc = PriceService::new(&cfg);
        let mut res = ComparisonResult::default();

        // Use an uncached league name so live_rates falls back deterministically to 100 Ex/Div.
        attach_sell_policy(&mut res, &svc, &cfg, "__test_uncached_sell_policy__");
        assert_eq!(res.sell_threshold_ex, Some(75.0));
        assert_eq!(res.sell_strictness.as_deref(), Some("custom"));
        assert!(res.sell_hint.as_deref().is_some_and(|h| h.contains("75 Ex")));
    }

    #[test]
    fn resolve_cli_price_league_uses_live_detection_when_config_unset() {
        let cfg_unset = PriceConfig {
            league: None,
            ..Default::default()
        };
        let mut called = false;
        let detected = resolve_cli_price_league(&cfg_unset, || {
            called = true;
            Ok("  Dawn of the Hunt ".to_string())
        });
        assert!(called, "CLI price must invoke live league detection when unset");
        assert_eq!(detected, "Dawn of the Hunt");

        // Explicit config league bypasses network detection cleanly.
        let cfg_pinned = PriceConfig {
            league: Some("Fate of the Vaal".to_string()),
            ..Default::default()
        };
        let pinned = resolve_cli_price_league(&cfg_pinned, || {
            panic!("configured league must not call live detection");
        });
        assert_eq!(pinned, "Fate of the Vaal");

        // Network detection failure falls back cleanly to empty string.
        let fallback =
            resolve_cli_price_league(&cfg_unset, || Err(anyhow::anyhow!("offline")));
        assert_eq!(fallback, "");
    }

    #[test]
    fn price_dispatcher_generation_reservation_and_stale_rejection() {
        let (tx, rx) = mpsc::channel::<PriceJob>();
        let disp = PriceDispatcher {
            tx,
            state: Arc::new(Mutex::new(ActivePriceState::default())),
        };

        // Reserve gen1 (before Show), cancel (e.g. /inspect), then attempt enqueue_reserved(gen1):
        // the superseded job must NOT enqueue AND must emit a PriceCancelled event for item_a!
        let g1 = disp.reserve_generation("item_a");
        disp.cancel_pending();
        let cancel = disp.enqueue_reserved_inner(
            g1,
            "item_a".to_string(),
            "Standard".to_string(),
            PriceQueryOptions::default(),
            0,
        );
        assert!(rx.try_recv().is_err(), "superseded reserved job must not enqueue");
        assert_eq!(
            cancel,
            Some(("item_a".to_string(), g1)),
            "superseded enqueue_reserved must emit PriceCancelled so item_a never sticks in Pricing..."
        );

        // Superseded by a newer generation for the SAME item must NOT cancel its active spinner.
        let g_same_1 = disp.reserve_generation("item_same");
        let g_same_2 = disp.reserve_generation("item_same");
        assert!(g_same_2 > g_same_1);
        assert_eq!(
            disp.enqueue_reserved_inner(
                g_same_1,
                "item_same".to_string(),
                "Standard".to_string(),
                PriceQueryOptions::default(),
                0,
            ),
            None
        );
        assert!(rx.try_recv().is_err());

        // Fresh gen2 enqueues cleanly with its exact reserved generation.
        let g2 = disp.reserve_generation("item_b");
        assert!(g2 > g_same_2);
        assert_eq!(
            disp.enqueue_reserved_inner(
                g2,
                "item_b".to_string(),
                "Standard".to_string(),
                PriceQueryOptions::default(),
                0,
            ),
            None
        );
        let job = rx.try_recv().expect("fresh reserved job should enqueue");
        assert_eq!(job.generation, g2);
        assert_eq!(job.candidate_raw, "item_b");

        // An older UI action generation (< g2) is rejected without overwriting active state,
        // and emits PriceCancelled when candidate_raw differs from active_raw.
        assert_eq!(
            disp.enqueue_with_generation_inner(
                g1,
                "item_b".to_string(),
                "Standard".to_string(),
                PriceQueryOptions::default(),
                0,
            ),
            None
        );
        assert_eq!(
            disp.enqueue_with_generation_inner(
                g1,
                "item_stale".to_string(),
                "Standard".to_string(),
                PriceQueryOptions::default(),
                0,
            ),
            Some(("item_stale".to_string(), g1))
        );
        assert!(rx.try_recv().is_err(), "stale UI generation must not enqueue");
    }

    #[test]
    fn drain_latest_price_job_preserves_highest_generation_against_out_of_order_stale_jobs() {
        let (tx, rx) = mpsc::channel::<PriceJob>();
        let mk = |raw: &str, gen_id: u64| PriceJob {
            candidate_raw: raw.to_string(),
            league: "Standard".to_string(),
            options: PriceQueryOptions::default(),
            debounce_ms: 0,
            generation: gen_id,
        };

        tx.send(mk("item_new", 10)).unwrap();
        tx.send(mk("item_stale_late", 5)).unwrap();
        tx.send(mk("item_mid", 8)).unwrap();

        let first = rx.recv().unwrap();
        let (winner, drained) = drain_latest_price_job(first, &rx);
        assert_eq!(winner.generation, 10);
        assert_eq!(winner.candidate_raw, "item_new");
        assert_eq!(
            drained,
            vec![
                ("item_stale_late".to_string(), 5),
                ("item_mid".to_string(), 8),
            ]
        );

        // Strictly newer queued job replaces older first job cleanly.
        tx.send(mk("item_old", 11)).unwrap();
        tx.send(mk("item_newest", 15)).unwrap();
        tx.send(mk("item_out_of_order", 12)).unwrap();
        let first2 = rx.recv().unwrap();
        let (winner2, drained2) = drain_latest_price_job(first2, &rx);
        assert_eq!(winner2.generation, 15);
        assert_eq!(winner2.candidate_raw, "item_newest");
        assert_eq!(
            drained2,
            vec![
                ("item_old".to_string(), 11),
                ("item_out_of_order".to_string(), 12),
            ]
        );
    }

    #[test]
    fn parse_daemon_args_handles_follow_game_always_on_and_subcommands() {
        let mk = |parts: &[&str]| parts.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();

        assert_eq!(
            parse_daemon_args(&mk(&["poe2-pob-overlay"])).unwrap(),
            Some(DaemonLaunchOpts {
                follow_game: false,
                always_on: false,
            })
        );
        assert_eq!(
            parse_daemon_args(&mk(&["poe2-pob-overlay", "daemon"])).unwrap(),
            Some(DaemonLaunchOpts {
                follow_game: false,
                always_on: false,
            })
        );
        assert_eq!(
            parse_daemon_args(&mk(&["poe2-pob-overlay", "--follow-game"])).unwrap(),
            Some(DaemonLaunchOpts {
                follow_game: true,
                always_on: false,
            })
        );
        assert_eq!(
            parse_daemon_args(&mk(&["poe2-pob-overlay", "daemon", "--follow-game"])).unwrap(),
            Some(DaemonLaunchOpts {
                follow_game: true,
                always_on: false,
            })
        );
        assert_eq!(
            parse_daemon_args(&mk(&["poe2-pob-overlay", "--always-on"])).unwrap(),
            Some(DaemonLaunchOpts {
                follow_game: false,
                always_on: true,
            })
        );
        // --always-on overrides --follow-game
        assert_eq!(
            parse_daemon_args(&mk(&["poe2-pob-overlay", "--follow-game", "--always-on"])).unwrap(),
            Some(DaemonLaunchOpts {
                follow_game: false,
                always_on: true,
            })
        );
        // Regular CLI subcommands return Ok(None)
        assert_eq!(
            parse_daemon_args(&mk(&["poe2-pob-overlay", "is-game-running"])).unwrap(),
            None
        );
        assert_eq!(
            parse_daemon_args(&mk(&["poe2-pob-overlay", "doctor"])).unwrap(),
            None
        );
        // Unknown daemon flag is rejected
        assert!(parse_daemon_args(&mk(&["poe2-pob-overlay", "daemon", "--bogus"])).is_err());
        assert!(parse_daemon_args(&mk(&["poe2-pob-overlay", "--follow-game", "--bogus"])).is_err());
    }

    #[test]
    fn resolve_effective_gsk_renderer_honors_env_override_and_config() {
        let def_ui = UiConfig::default();
        assert_eq!(resolve_effective_gsk_renderer(None, &def_ui), Some("cairo"));
        assert_eq!(
            resolve_effective_gsk_renderer(Some("   "), &def_ui),
            Some("cairo")
        );
        // Explicit user env override ALWAYS wins over config.toml
        assert_eq!(resolve_effective_gsk_renderer(Some("vulkan"), &def_ui), None);
        assert_eq!(resolve_effective_gsk_renderer(Some("ngl"), &def_ui), None);

        // Config "auto" defers to GTK4 auto-selection
        let auto_ui = UiConfig {
            renderer: "auto".to_string(),
            ..UiConfig::default()
        };
        assert_eq!(resolve_effective_gsk_renderer(None, &auto_ui), None);

        // Config explicit GPU renderer works when env unset
        let vk_ui = UiConfig {
            renderer: "vulkan".to_string(),
            ..UiConfig::default()
        };
        assert_eq!(resolve_effective_gsk_renderer(None, &vk_ui), Some("vulkan"));
        assert_eq!(resolve_effective_gsk_renderer(Some("cairo"), &vk_ui), None);
    }

    #[test]
    fn normalize_pasted_guide_source_strips_file_uri_quotes_and_newlines() {
        assert_eq!(
            normalize_pasted_guide_source("  \"https://pobb.in/abc123\"  \n"),
            "https://pobb.in/abc123"
        );
        assert_eq!(
            normalize_pasted_guide_source("file:///home/user/My%20Builds/Titan.xml\n"),
            "/home/user/My Builds/Titan.xml"
        );
        assert_eq!(
            normalize_pasted_guide_source("file://localhost/home/user/stages\nfile:///ignored"),
            "/home/user/stages"
        );
    }

    #[test]
    fn hardened_url_allowlists_enforce_rfc3986_percent_escapes_and_json_object_queries() {
        // Valid trade2, wiki, and weighted trade URLs (including lowercase %7b/%7d)
        assert!(is_safe_trade_url(
            "https://www.pathofexile.com/trade2/search/poe2/Conquerors%20of%20Wraeclast/abc123"
        ));
        assert!(is_safe_weighted_trade_url(
            "https://www.pathofexile.com/trade2/search/poe2/Conquerors%20of%20Wraeclast?q=%7b%22query%22%3a%7b%7d%7d"
        ));
        assert!(is_safe_weighted_trade_url(
            "https://www.pathofexile.com/trade2/search/poe2/Standard?q=%7B%22query%22%3A%7B%22status%22%3A%7B%22option%22%3A%22online%22%7D%7D%7D"
        ));

        // Encoded traversal / path escapes (%2e, %2f, %5c, %25), dot segments, control chars,
        // malformed %XX, shell metacharacters, and excessive lengths must be rejected across ALL allowlists.
        let bad_trade = [
            "https://www.pathofexile.com/trade2/",
            "https://www.pathofexile.com/trade2/search/poe2/.",
            "https://www.pathofexile.com/trade2/search/poe2/%2e%2e/account",
            "https://www.pathofexile.com/trade2/search/poe2/Standard%2f..",
            "https://www.pathofexile.com/trade2/search/poe2/Standard%5cevil",
            "https://www.pathofexile.com/trade2/search/poe2/Standard%252e",
            "https://www.pathofexile.com/trade2/search/poe2/Standard%00",
            "https://www.pathofexile.com/trade2/search/poe2/Standard%0a",
            "https://www.pathofexile.com/trade2/search/poe2/Standard%7f",
            "https://www.pathofexile.com/trade2/search/poe2/Standard%ZZ",
            "https://www.pathofexile.com/trade2/search/poe2/Standard%2",
            "https://www.pathofexile.com/trade2/search/poe2/Standard;id",
            "https://www.pathofexile.com/trade2/search/poe2/Standard$(whoami)",
            "https://www.pathofexile.com/trade2/search/poe2/Standard`id`",
        ];
        for u in bad_trade {
            assert!(!is_safe_trade_url(u), "trade URL must be rejected: {u:?}");
            assert!(!is_safe_open_url(u), "open URL must be rejected: {u:?}");
        }

        let bad_wiki = [
            "https://www.poe2wiki.net/wiki/.",
            "https://www.poe2wiki.net/wiki/%2e%2e/api.php",
            "https://www.poe2wiki.net/wiki/Armour%2f..",
            "https://www.poe2wiki.net/wiki/Armour%5cfoo",
            "https://www.poe2wiki.net/wiki/Armour%252e",
            "https://www.poe2wiki.net/wiki/Armour%0d%0a",
            "https://www.poe2wiki.net/wiki/Armour%1f",
            "https://www.poe2wiki.net/wiki/Armour%7f",
            "https://www.poe2wiki.net/wiki/Armour%G0",
            "https://www.poe2wiki.net/wiki/Armour;rm",
            "https://www.poe2wiki.net/wiki/Armour|cat",
        ];
        for u in bad_wiki {
            assert!(!is_safe_wiki_url(u), "wiki URL must be rejected: {u:?}");
            assert!(!is_safe_open_url(u), "open URL must be rejected: {u:?}");
        }

        let bad_weighted = [
            // league_seg == "." or path escapes
            "https://www.pathofexile.com/trade2/search/poe2/.?q=%7B%7D",
            "https://www.pathofexile.com/trade2/search/poe2/.. ?q=%7B%7D",
            "https://www.pathofexile.com/trade2/search/poe2/Std%252e?q=%7B%7D",
            "https://www.pathofexile.com/trade2/search/poe2/Std%2f?q=%7B%7D",
            "https://www.pathofexile.com/trade2/search/poe2/Std%5c?q=%7B%7D",
            "https://www.pathofexile.com/trade2/search/poe2/Std%2e?q=%7B%7D",
            // Invalid JSON object in query_val
            "https://www.pathofexile.com/trade2/search/poe2/Standard?q=%7Bnot-valid-json%7D",
            "https://www.pathofexile.com/trade2/search/poe2/Standard?q=%7B%7D%7B%7D",
            // Encoded control char inside JSON query_val
            "https://www.pathofexile.com/trade2/search/poe2/Standard?q=%7B%22a%22%3A%22%00%22%7D",
            "https://www.pathofexile.com/trade2/search/poe2/Standard?q=%7B%22a%22%3A%22%0A%22%7D",
            "https://www.pathofexile.com/trade2/search/poe2/Standard?q=%7B%22a%22%3A%22%7F%22%7D",
            // Malformed percent encoding, non-ASCII UTF-8 & shell metacharacters
            "https://www.pathofexile.com/trade2/search/poe2/Standard?q=%7B%ZZ%7D",
            "https://www.pathofexile.com/trade2/search/poe2/Standard?q=%7B%7D;id",
            "https://www.pathofexile.com/trade2/search/poe2/Standard?q=éééééé",
            "https://www.pathofexile.com/trade2/search/poe2/Élite?q=%7B%7D",
        ];
        for u in bad_weighted {
            assert!(
                !is_safe_weighted_trade_url(u),
                "weighted trade URL must be rejected: {u:?}"
            );
            assert!(!is_safe_open_url(u), "open URL must be rejected: {u:?}");
        }

        // Max length guards
        let huge_trade = format!(
            "https://www.pathofexile.com/trade2/search/poe2/{}",
            "a".repeat(MAX_TRADE_PATH_URL_LEN)
        );
        assert!(!is_safe_trade_url(&huge_trade));
        let huge_wiki = format!(
            "https://www.poe2wiki.net/wiki/{}",
            "a".repeat(MAX_WIKI_URL_LEN)
        );
        assert!(!is_safe_wiki_url(&huge_wiki));
    }

    #[test]
    fn clipboard_copy_rejects_oversized_payload_and_worker_helpers_handle_panics() {
        let oversized = "x".repeat(MAX_CLIPBOARD_COPY_BYTES + 1);
        let err = copy_text_to_wayland_clipboard(&oversized).unwrap_err();
        assert!(err.contains("too large"));

        assert_eq!(panic_payload_message(&"boom str"), "boom str");
        assert_eq!(panic_payload_message(&"boom owned".to_string()), "boom owned");
        assert_eq!(panic_payload_message(&42usize), "unexpected worker panic");

        // AtomicFlagGuard always clears flag even when unwinding from a panic
        static TEST_FLAG: AtomicBool = AtomicBool::new(false);
        TEST_FLAG.store(true, Ordering::Release);
        let caught = std::panic::catch_unwind(|| {
            let _g = AtomicFlagGuard(&TEST_FLAG);
            panic!("simulated sync failure");
        });
        assert!(caught.is_err());
        assert!(
            !TEST_FLAG.load(Ordering::Acquire),
            "AtomicFlagGuard must clear in-flight flag on unwind"
        );
    }

    #[test]
    fn drawer_name_validation_accepts_known_drawers_and_rejects_bogus() {
        for good in ["none", "craft", "doctor", "queue", "maps", "MAPS", " Craft "] {
            assert!(is_valid_drawer_name(good), "expected valid: {good}");
        }
        for bad in ["", "unknown", "../etc", "settings"] {
            assert!(!is_valid_drawer_name(bad), "expected invalid: {bad}");
        }
    }

    #[test]
    fn craft_target_trade_query_url_passes_is_safe_open_url() {
        let targets = vec![crate::craft::CraftTargetSpec {
            group: "IncreasedLife".into(),
            label: "Max Life".into(),
            affix_type: crate::craft::AffixSlot::Prefix,
            min_tier: 2,
            min_ilvl: 54,
            essence_mod_id: None,
            trade_hashes: vec!["3299347043".into()],
            min_roll_floor: Some(100.0),
        }];
        let (_, url) = crate::craft::build_craft_target_trade_query(
            "Ring",
            Some("Ruby Ring"),
            82,
            &targets,
            "Dawn of the Hunt",
        )
        .expect("craft buy query should build");
        assert!(
            is_safe_open_url(&url),
            "craft target trade2 URL must pass is_safe_open_url: {url}"
        );
    }

    #[test]
    fn ensure_map_session_loaded_saves_previous_league_and_preserves_client_log_tail() {
        use std::io::Write as _;

        let pid = std::process::id();
        let league_a = format!("TestWave3FixA_{pid}");
        let league_b = format!("TestWave3FixB_{pid}");
        let log_path = std::env::temp_dir().join(format!("poe2_overlay_h1_test_{pid}.txt"));
        let _ = std::fs::write(
            &log_path,
            "2026/01/01 10:00:00 1000 a [INFO Client 1] : You have entered Ancient History.\n",
        );

        let price_svc = PriceService::new(&config::PriceConfig::default());
        let mut ms = DaemonMapSession::default();

        // Initial load seeds at EOF (ignores historical line)
        ensure_map_session_loaded(&mut ms, &league_a, &price_svc, Some(&log_path));
        assert_eq!(ms.seeded_log_path.as_deref(), Some(log_path.as_path()));
        assert_eq!(ms.tracker.poll_client_log(&log_path), 0);

        // Append an event before switching leagues (not yet polled!)
        {
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .open(&log_path)
                .expect("open log");
            writeln!(
                f,
                "2026/01/01 10:05:00 1001 a [INFO Client 1] : You have entered Crimson Temple."
            )
            .expect("write log");
        }

        // Switch leagues via a non-poller call (`client_log = None`)
        ensure_map_session_loaded(&mut ms, &league_b, &price_svc, None);
        assert_eq!(ms.seeded_log_path.as_deref(), Some(log_path.as_path()));

        // Verify League A drained & saved the pending event before switching
        let saved_a = crate::maps::SessionTracker::load_from_path(
            &crate::maps::SessionTracker::path_for_league(&league_a),
        )
        .expect("outgoing league session must be saved before league switch");
        assert_eq!(saved_a.active_zone, "Crimson Temple");

        // Append a new event in League B BEFORE the next poller call arrives
        {
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .open(&log_path)
                .expect("open log");
            writeln!(
                f,
                "2026/01/01 10:06:00 1002 a [INFO Client 1] : You have entered Vaal Foundry."
            )
            .expect("write log");
        }

        // Poller runs with `Some(&log_path)` — must NOT re-seek to EOF and drop Vaal Foundry!
        ensure_map_session_loaded(&mut ms, &league_b, &price_svc, Some(&log_path));
        let events = ms.tracker.poll_client_log(&log_path);
        assert_eq!(events, 1, "event written right after league switch must not be dropped");
        assert_eq!(ms.tracker.active_zone, "Vaal Foundry");

        // Cleanup temporary files
        let _ = std::fs::remove_file(&log_path);
        let _ = std::fs::remove_file(crate::maps::SessionTracker::path_for_league(&league_a));
        let _ = std::fs::remove_file(crate::maps::SessionTracker::path_for_league(&league_b));
    }
}
