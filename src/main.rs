mod affix;
mod cli;
mod clipboard;
mod config;
mod craft;
mod daemon;
mod focus_watch;
mod game_watch;
mod guide;
mod item_text;
pub mod maps;
mod pob;
mod price;
mod sync;
mod trade_http;
mod types;
mod ui;
mod workers;

#[cfg(test)]
#[path = "main_tests.rs"]
mod tests;

#[cfg(test)]
mod golden_tests;

#[cfg(test)]
mod characterization_tests;

pub(crate) use daemon::{
    attach_sell_policy, default_price_options, reload_config_and_notify_ui,
    resolve_active_league, resolve_league_with_hint, spawn_background_guide_fetch,
};
pub(crate) use workers::PriceDispatcher;

use crate::cli::{handle_cli, parse_daemon_args, run_sync_unlocked};
use crate::clipboard::spawn_clipboard_watcher;
use crate::config::{AppConfig, UiConfig};
use crate::daemon::{
    cleanup_daemon_resources, spawn_config_watcher, spawn_control_socket, start_client_log_watcher,
};
use crate::pob::PobEngine;
use crate::price::PriceService;
use crate::types::{ComparisonResult, GuideItemMatch, GuideProgress, PriceEstimate};
use crate::ui::{OverlayUi, UiAction};
use crate::workers::{
    DaemonMapSession, DaemonWallet, spawn_craft_worker, spawn_doctor_worker,
    spawn_profit_verify_worker,
    spawn_map_session_poller, spawn_price_worker, spawn_ui_action_worker,
};
use gtk4::Application;
use gtk4::glib;
use gtk4::prelude::*;
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::env;
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, mpsc};
use std::thread;
use std::time::SystemTime;

pub(crate) const VERSION: &str = env!("CARGO_PKG_VERSION");
pub(crate) const MAX_CLIPBOARD_BYTES: usize = 128 * 1024;
pub(crate) const MAX_SOCKET_REQ_BYTES: u64 = 256 * 1024;
pub(crate) const MAX_SOCKET_CONNS: usize = 16;

pub(crate) static ACTIVE_SOCKET_CONNS: AtomicUsize = AtomicUsize::new(0);
static NEXT_PRICE_GEN: AtomicU64 = AtomicU64::new(1);
pub(crate) static CRAFT_REQ_GEN: AtomicU64 = AtomicU64::new(0);
pub(crate) static PROFIT_VERIFY_GEN: AtomicU64 = AtomicU64::new(0);
pub(crate) static SUMMARY_PROFIT_GEN: AtomicU64 = AtomicU64::new(0);
pub(crate) static CRAFT_PLAN_GEN: AtomicU64 = AtomicU64::new(0);
pub(crate) static BENCH_POB_GEN: AtomicU64 = AtomicU64::new(0);
pub(crate) static DOCTOR_REQ_GEN: AtomicU64 = AtomicU64::new(0);
pub(crate) static SHUTDOWN_REQUESTED: AtomicBool = AtomicBool::new(false);
pub(crate) static SOCKET_IDENTITY: OnceLock<Mutex<Option<(u64, u64)>>> = OnceLock::new();
pub(crate) static DAEMON_ENGINE: OnceLock<Arc<Mutex<PobEngine>>> = OnceLock::new();
pub(crate) static CLIPBOARD_CHILD: OnceLock<Mutex<Option<std::process::Child>>> = OnceLock::new();

#[cfg(all(target_os = "linux", target_env = "gnu"))]
mod glibc_mem {
    use std::ffi::c_int;

    // glibc `<malloc.h>` tuning constants:
    // - `M_TRIM_THRESHOLD = -1`: return freed top-of-heap pages aggressively above 128 KiB.
    // - `M_MMAP_THRESHOLD = -3`: serve >= 128 KiB transient JSON/XML/HTML buffers via direct
    //   `mmap`/`munmap` so they immediately return to the OS instead of fragmenting arenas.
    // - `M_ARENA_MAX = -8`: cap per-thread malloc arenas to 2.
    const M_TRIM_THRESHOLD: c_int = -1;
    const M_MMAP_THRESHOLD: c_int = -3;
    const M_ARENA_MAX: c_int = -8;

    unsafe extern "C" {
        fn mallopt(param: c_int, value: c_int) -> c_int;
        fn malloc_trim(pad: usize) -> c_int;
    }

    /// Cap glibc per-thread malloc arenas and tighten mmap/trim thresholds before worker threads
    /// spawn so transient JSON/XML/HTTP buffers do not hoard multi-megabyte per-arena heaps.
    pub(crate) fn configure_arenas() {
        // SAFETY: invoked once on the main thread before spawning threads or initializing GTK.
        unsafe {
            let _ = mallopt(M_ARENA_MAX, 2);
            let _ = mallopt(M_MMAP_THRESHOLD, 128 * 1024);
            let _ = mallopt(M_TRIM_THRESHOLD, 128 * 1024);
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
/// Precedence:
/// 1. Explicit non-empty `POE2_OVERLAY_GSK_RENDERER` (`"auto"` defers to ambient `GSK_RENDERER` / GTK4).
/// 2. Explicit `[ui] renderer` (`"vulkan"`, `"gl"`, `"ngl"`, `"cairo"` — anything other than `"auto"`),
///    overriding any ambient session-wide `GSK_RENDERER`.
/// 3. Default `[ui] renderer == "auto"` returns `None` to use hardware GPU rendering via ambient
///    `GSK_RENDERER` or GTK4's own Vulkan/GL auto-selection.
fn resolve_effective_gsk_renderer(
    env_overlay_gsk_renderer: Option<&str>,
    ui_cfg: &UiConfig,
) -> Option<Cow<'static, str>> {
    if let Some(raw) = env_overlay_gsk_renderer
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if raw.eq_ignore_ascii_case("auto") {
            return None;
        }
        return Some(Cow::Owned(raw.to_ascii_lowercase()));
    }
    if let Some(cfg_rend) = ui_cfg.gsk_renderer_override() {
        return Some(Cow::Borrowed(cfg_rend));
    }
    None
}

pub(crate) fn next_price_generation() -> u64 {
    NEXT_PRICE_GEN.fetch_add(1, Ordering::AcqRel).max(1)
}

pub(crate) fn next_craft_generation() -> u64 {
    CRAFT_REQ_GEN.fetch_add(1, Ordering::AcqRel) + 1
}

pub(crate) fn next_profit_verify_generation() -> u64 {
    PROFIT_VERIFY_GEN.fetch_add(1, Ordering::AcqRel) + 1
}

pub(crate) fn next_summary_profit_generation() -> u64 {
    SUMMARY_PROFIT_GEN.fetch_add(1, Ordering::AcqRel) + 1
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
    ProfitVerificationUpdate {
        candidate_raw: String,
        slot: String,
        generation: u64,
        profit_report: Box<crate::craft::ProfitCraftReport>,
    },
    SummaryProfitScreened {
        candidate_raw: String,
        generation: u64,
        signal: Option<crate::types::SummaryProfitSignal>,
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
                if CRAFT_REQ_GEN.load(Ordering::Acquire) == generation {
                    ui.show_status_toast(&message, true);
                }
            }
            UiEvent::ProfitVerificationUpdate {
                candidate_raw,
                slot,
                generation,
                profit_report,
            } => ui.show_profit_verification_update(candidate_raw, slot, generation, *profit_report),
            UiEvent::SummaryProfitScreened {
                candidate_raw,
                generation,
                signal,
            } => ui.show_summary_profit_screened(candidate_raw, generation, signal),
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
                if CRAFT_PLAN_GEN.load(Ordering::Acquire) == generation {
                    ui.show_status_toast(&message, true);
                }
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
                if DOCTOR_REQ_GEN.load(Ordering::Acquire) == generation {
                    ui.show_status_toast(&message, true);
                }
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

#[inline]
pub(crate) fn worker_stack_small() -> usize {
    if cfg!(debug_assertions) {
        512 * 1024
    } else {
        256 * 1024
    }
}

#[inline]
pub(crate) fn worker_stack_medium() -> usize {
    if cfg!(debug_assertions) {
        1024 * 1024
    } else {
        512 * 1024
    }
}

#[cfg(unix)]
pub(crate) type WatchFileStamp = (Option<SystemTime>, u64, u64, u64);
#[cfg(not(unix))]
pub(crate) type WatchFileStamp = (Option<SystemTime>, u64);

pub(crate) fn watch_file_stamp(path: &Path) -> Option<WatchFileStamp> {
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

fn main() {
    let args: Vec<String> = env::args().collect();
    if let Some(code) = handle_cli(&args) {
        std::process::exit(code);
    }
    let launch_opts = parse_daemon_args(&args)
        .ok()
        .flatten()
        .unwrap_or_default();

    // Configure glibc malloc arenas & GSK renderer BEFORE GTK4 initializes or any
    // threads spawn (strictly single-threaded here -> sound to call `mallopt` / `env::set_var`).
    glibc_mem::configure_arenas();
    let (boot_cfg, _) = AppConfig::load_or_create();
    let env_overlay_gsk = env::var("POE2_OVERLAY_GSK_RENDERER").ok();
    if let Some(rend) =
        resolve_effective_gsk_renderer(env_overlay_gsk.as_deref(), &boot_cfg.ui)
    {
        // SAFETY: called strictly single-threaded at process startup before GTK init or thread spawns.
        unsafe {
            env::set_var("GSK_RENDERER", rend.as_ref());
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

        let boot_ui_cfg = boot_cfg.ui.clone();
        let boot_price_cfg = boot_cfg.price.clone();
        if let Err(err) = thread::Builder::new()
            .name("daemon-init".to_string())
            .stack_size(worker_stack_medium())
            .spawn(move || {
            // Construct PriceService and kick off economy/Trade2 cache warmup immediately in
            // parallel with cold LuaJIT / PoB 2 startup!
            let price_svc = Arc::new(PriceService::new(&boot_price_cfg));
            let boot_league = resolve_league_with_hint(&boot_price_cfg, "");
            if boot_price_cfg.enabled {
                PriceService::warm_cache_async(price_svc.clone(), boot_league.clone());
            }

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
                price_svc.update_config(&eng.config.price);
                let league = resolve_active_league(&mut eng, Some(price_svc.as_ref()));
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
            if ui_cfg != boot_ui_cfg {
                dispatch_ui(UiEvent::ReloadUiConfig(ui_cfg));
            }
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

            let map_session = Arc::new(Mutex::new(DaemonMapSession::default()));
            let last_base_stats =
                Arc::new(Mutex::new(std::collections::HashMap::<String, f64>::new()));
            if price_cfg.enabled
                && (!boot_price_cfg.enabled
                    || (!active_league.is_empty()
                        && !active_league.eq_ignore_ascii_case(&boot_league)))
            {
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

            // Dynamic Client.txt watcher supporting live hot-reload of [sync] settings
            start_client_log_watcher(
                engine.clone(),
                price_svc.clone(),
                sync_cfg,
                client_log,
            );

            let craft_svc = Arc::new(Mutex::new(crate::craft::CraftService::new()));
            let wallet = Arc::new(Mutex::new(DaemonWallet::default()));
            let profit_verify_tx =
                spawn_profit_verify_worker(engine.clone(), price_svc.clone());
            let craft_tx = spawn_craft_worker(
                engine.clone(),
                price_svc.clone(),
                craft_svc.clone(),
                wallet.clone(),
                profit_verify_tx.clone(),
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
                profit_verify_tx,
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
        }) {
            eprintln!("Fatal: failed to spawn daemon-init thread: {err}");
            std::process::exit(1);
        }
    });

    let prog = args.first().map(String::as_str).unwrap_or("poe2-pob-overlay");
    app.run_with_args(&[prog]);
    cleanup_daemon_resources();
}
