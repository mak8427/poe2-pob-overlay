mod cli;
mod clipboard;
mod daemon;
mod focus_watch;
mod game_watch;
pub(crate) mod runtime;
mod trade_http;
mod ui;
mod workers;

#[cfg(test)]
use poe2_core::affix;
use poe2_core::{config, platform, types};
use poe2_craft as craft;
use poe2_maps as maps;
use poe2_pob as pob;
use poe2_pob::{guide, sync};
use poe2_price as price;

#[cfg(test)]
static ROOT_TEST_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
pub(crate) fn test_env_lock() -> std::sync::MutexGuard<'static, ()> {
    ROOT_TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
#[path = "main_tests.rs"]
mod tests;

#[cfg(test)]
mod golden_tests;

#[cfg(test)]
mod characterization_tests;

pub(crate) use daemon::{
    attach_sell_policy, default_price_options, reload_config_and_notify_ui, resolve_active_league,
    resolve_active_league_no_reload, resolve_league_with_hint, spawn_background_guide_fetch,
};
pub(crate) use workers::PriceDispatcher;

use crate::cli::{handle_cli, parse_daemon_args, run_sync_unlocked};
use crate::clipboard::spawn_clipboard_watcher;
use crate::config::{AppConfig, UiConfig};
use crate::daemon::{spawn_config_watcher, spawn_control_socket, start_client_log_watcher};
use crate::pob::PobEngine;
use crate::price::PriceService;
use crate::runtime::{
    BenchPobTag, CraftPlanTag, CraftTag, DaemonGenerations, DaemonRuntime, DoctorTag, Generation,
    GuideFetchTag, PriceTag, ProfitVerifyTag, ShutdownSignal, SummaryProfitTag, UiDispatcher,
};
use crate::types::{ComparisonResult, GuideItemMatch, GuideProgress, PriceEstimate};
use crate::ui::{OverlayUi, UiAction};
use crate::workers::{
    DaemonCraftState, DaemonMapSession, DaemonWallet, spawn_craft_worker, spawn_doctor_worker,
    spawn_map_session_poller, spawn_price_worker, spawn_profit_verify_worker,
    spawn_ui_action_worker,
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
use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::thread;
use std::time::SystemTime;

pub(crate) const VERSION: &str = env!("CARGO_PKG_VERSION");
pub(crate) const MAX_CLIPBOARD_BYTES: usize = 128 * 1024;
pub(crate) const MAX_SOCKET_REQ_BYTES: u64 = 256 * 1024;
pub(crate) const MAX_SOCKET_CONNS: usize = 16;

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

pub(crate) enum UiEvent {
    Show {
        result: Box<ComparisonResult>,
        price_gen: Option<Generation<PriceTag>>,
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
        generation: Option<Generation<GuideFetchTag>>,
    },
    GuideStatus {
        loading: bool,
        source: Option<String>,
        status: Option<String>,
        error: Option<String>,
        stage_manual: Option<bool>,
        generation: Option<Generation<GuideFetchTag>>,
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
        generation: Generation<PriceTag>,
    },
    PriceCancelled {
        candidate_raw: String,
        generation: Generation<PriceTag>,
    },
    SellPolicyUpdate {
        threshold_ex: f64,
        hint: String,
        strictness: String,
    },
    CraftReportReady {
        candidate_raw: String,
        slot: String,
        generation: Generation<CraftTag>,
        report: Box<crate::craft::DeterministicCraftReport>,
        pool: Option<Arc<crate::craft::CraftPool>>,
        weights: Option<Arc<crate::craft::WeightTable>>,
        economy: Option<Arc<crate::price::economy::EconomySnapshot>>,
    },
    CraftReportError {
        generation: Generation<CraftTag>,
        message: String,
    },
    ProfitVerificationUpdate {
        candidate_raw: String,
        slot: String,
        generation: Generation<ProfitVerifyTag>,
        profit_report: Box<crate::craft::ProfitCraftReport>,
    },
    SummaryProfitScreened {
        candidate_raw: String,
        generation: Generation<SummaryProfitTag>,
        signal: Option<crate::types::SummaryProfitSignal>,
    },
    CraftPlanReady {
        candidate_raw: String,
        generation: Generation<CraftPlanTag>,
        plan: Box<crate::craft::CraftPlanReport>,
    },
    CraftPlanError {
        generation: Generation<CraftPlanTag>,
        message: String,
    },
    BenchPobDeltaReady {
        generation: Generation<BenchPobTag>,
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
        generation: Generation<DoctorTag>,
        report: Box<crate::types::BuildDoctorReport>,
    },
    BuildDoctorError {
        generation: Generation<DoctorTag>,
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

struct UiShell {
    ui: OverlayUi,
    app: Application,
    hold_guard: Option<gtk4::gio::ApplicationHoldGuard>,
}

thread_local! {
    static UI_SHELL: RefCell<Option<UiShell>> = const { RefCell::new(None) };
    static UI_RUNTIME: RefCell<Option<(ShutdownSignal, DaemonGenerations)>> = const { RefCell::new(None) };
}

fn handle_ui_shutdown(reason: String, shutdown: &ShutdownSignal) {
    eprintln!("Shutting down cleanly: {reason}");
    shutdown.request();
    let shell = UI_SHELL.with(|cell| cell.borrow_mut().take());
    if let Some(mut shell) = shell {
        shell.ui.hide();
        drop(shell.hold_guard.take());
        shell.app.quit();
    }
}

fn try_dispatch_craft_and_doctor_ui_event(
    ui: &OverlayUi,
    gens: &DaemonGenerations,
    ev: UiEvent,
) -> Option<UiEvent> {
    match ev {
        UiEvent::CraftReportReady {
            candidate_raw,
            slot,
            generation,
            report,
            pool,
            weights,
            economy,
        } => {
            ui.show_craft_report(
                candidate_raw,
                slot,
                generation,
                *report,
                pool,
                weights,
                economy,
            );
            None
        }
        UiEvent::CraftReportError {
            generation,
            message,
        } => {
            ui.clear_craft_loading(generation);
            if gens.craft.is_current(generation) {
                ui.show_status_toast(&message, true);
            }
            None
        }
        UiEvent::ProfitVerificationUpdate {
            candidate_raw,
            slot,
            generation,
            profit_report,
        } => {
            ui.show_profit_verification_update(candidate_raw, slot, generation, *profit_report);
            None
        }
        UiEvent::SummaryProfitScreened {
            candidate_raw,
            generation,
            signal,
        } => {
            ui.show_summary_profit_screened(candidate_raw, generation, signal);
            None
        }
        UiEvent::CraftPlanReady {
            candidate_raw,
            generation,
            plan,
        } => {
            ui.show_craft_plan_ready(candidate_raw, generation, *plan);
            None
        }
        UiEvent::CraftPlanError {
            generation,
            message,
        } => {
            ui.show_craft_plan_error(generation, message.clone());
            if gens.craft_plan.is_current(generation) {
                ui.show_status_toast(&message, true);
            }
            None
        }
        UiEvent::BenchPobDeltaReady {
            generation,
            dps_pct,
            ehp_pct,
            max_hit_delta,
            summary,
        } => {
            ui.show_bench_pob_delta(generation, dps_pct, ehp_pct, max_hit_delta, summary);
            None
        }
        UiEvent::WalletUpdated {
            wallet,
            refresh_craft,
        } => {
            ui.update_wallet(*wallet, refresh_craft);
            None
        }
        UiEvent::BuildDoctorReady { generation, report } => {
            ui.show_build_doctor_report(generation, *report);
            None
        }
        UiEvent::BuildDoctorError {
            generation,
            message,
        } => {
            ui.clear_doctor_loading(generation);
            if gens.doctor.is_current(generation) {
                ui.show_status_toast(&message, true);
            }
            None
        }
        other => Some(other),
    }
}

fn try_dispatch_guide_and_price_ui_event(
    ui: &OverlayUi,
    gens: &DaemonGenerations,
    ev: UiEvent,
) -> Option<UiEvent> {
    match ev {
        UiEvent::GuideUpdate {
            guide_progress,
            slot_matches,
            candidate_raw,
            stage_manual,
            refreshed,
            generation,
        } => {
            if let Some(g) = generation
                && !gens.guide_fetch.is_current(g)
            {
                return None;
            }
            ui.show_guide_update(
                guide_progress,
                slot_matches,
                &candidate_raw,
                stage_manual,
                refreshed.map(|b| *b),
            );
            None
        }
        UiEvent::GuideStatus {
            loading,
            source,
            status,
            error,
            stage_manual,
            generation,
        } => {
            if let Some(g) = generation
                && !gens.guide_fetch.is_current(g)
            {
                return None;
            }
            ui.show_guide_status(loading, source, status, error, stage_manual);
            None
        }
        UiEvent::PresetUpdate { preset, refreshed } => {
            ui.apply_preset_update(preset, refreshed.map(|b| *b));
            None
        }
        UiEvent::ComparisonRefreshed { result, status } => {
            ui.apply_comparison_refresh(*result, status);
            None
        }
        UiEvent::PriceUpdate {
            candidate_raw,
            estimate,
            generation,
        } => {
            ui.show_price_update(&candidate_raw, *estimate, generation);
            None
        }
        UiEvent::PriceCancelled {
            candidate_raw,
            generation,
        } => {
            ui.cancel_price_loading(&candidate_raw, generation);
            None
        }
        UiEvent::SellPolicyUpdate {
            threshold_ex,
            hint,
            strictness,
        } => {
            ui.update_sell_policy(threshold_ex, hint, strictness);
            None
        }
        other => Some(other),
    }
}

fn handle_ui_event_on_gtk_thread(ev: UiEvent, shutdown: &ShutdownSignal, gens: &DaemonGenerations) {
    if let UiEvent::Shutdown(reason) = ev {
        handle_ui_shutdown(reason, shutdown);
        return;
    }
    if shutdown.is_requested() {
        return;
    }
    let ui = UI_SHELL.with(|cell| cell.borrow().as_ref().map(|s| s.ui.clone()));
    let Some(ui) = ui else {
        return;
    };
    let Some(ev) = try_dispatch_craft_and_doctor_ui_event(&ui, gens, ev) else {
        return;
    };
    let Some(ev) = try_dispatch_guide_and_price_ui_event(&ui, gens, ev) else {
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
        } => ui.notify_sync_done(ok, &message, guide_progress, archetype_report.map(|b| *b)),
        UiEvent::EquipDone {
            ok,
            message,
            item_raw,
            slot,
            archetype_report,
        } => ui.notify_equip_done(ok, &message, &item_raw, &slot, archetype_report.map(|b| *b)),
        UiEvent::MapSessionUpdate {
            snapshot,
            log_configured,
        } => ui.update_map_session(*snapshot, log_configured),
        UiEvent::BuildRegexContextReady(ctx) => ui.update_build_regex_context(*ctx),
        UiEvent::TabletRelicScanned { raw_text, report } => {
            ui.show_tablet_relic_scanned(raw_text, *report)
        }
        UiEvent::SetDrawer { drawer, sub_tab } => ui.apply_set_drawer(&drawer, sub_tab.as_deref()),
        UiEvent::StatusToast { message, is_err } => ui.show_status_toast(&message, is_err),
        UiEvent::ReloadUiConfig(cfg) => ui.reload_ui_config(&cfg),
        UiEvent::FocusChanged(snap) => ui.handle_focus_change(snap),
        UiEvent::TogglePin => ui.toggle_pin(),
        UiEvent::ToggleCompact => ui.toggle_compact(),
        UiEvent::NextTab => ui.step_tab(1),
        UiEvent::PrevTab => ui.step_tab(-1),
        UiEvent::HistPrev => ui.step_history(-1),
        UiEvent::HistNext => ui.step_history(1),
        UiEvent::GuideUpdate { .. }
        | UiEvent::GuideStatus { .. }
        | UiEvent::PresetUpdate { .. }
        | UiEvent::ComparisonRefreshed { .. }
        | UiEvent::PriceUpdate { .. }
        | UiEvent::PriceCancelled { .. }
        | UiEvent::SellPolicyUpdate { .. }
        | UiEvent::CraftReportReady { .. }
        | UiEvent::CraftReportError { .. }
        | UiEvent::ProfitVerificationUpdate { .. }
        | UiEvent::SummaryProfitScreened { .. }
        | UiEvent::CraftPlanReady { .. }
        | UiEvent::CraftPlanError { .. }
        | UiEvent::BenchPobDeltaReady { .. }
        | UiEvent::WalletUpdated { .. }
        | UiEvent::BuildDoctorReady { .. }
        | UiEvent::BuildDoctorError { .. }
        | UiEvent::Shutdown(_) => unreachable!(),
    }
}

fn make_gtk_ui_dispatcher() -> UiDispatcher {
    UiDispatcher::new(move |ev| {
        glib::MainContext::default().invoke(move || {
            UI_RUNTIME.with(|cell| {
                if let Some((shutdown, gens)) = cell.borrow().as_ref() {
                    handle_ui_event_on_gtk_thread(ev, shutdown, gens);
                }
            });
        });
    })
}

#[cfg(unix)]
fn install_unix_signal_shutdown(
    signum: std::ffi::c_int,
    reason: &'static str,
    shutdown: ShutdownSignal,
    ui: UiDispatcher,
) {
    type SignalPayload = (ShutdownSignal, UiDispatcher, &'static str);

    unsafe extern "C" {
        fn g_unix_signal_add_full(
            priority: std::ffi::c_int,
            signum: std::ffi::c_int,
            handler: extern "C" fn(*mut std::ffi::c_void) -> std::ffi::c_int,
            user_data: *mut std::ffi::c_void,
            notify: extern "C" fn(*mut std::ffi::c_void),
        ) -> u32;
    }

    extern "C" fn on_unix_signal(user_data: *mut std::ffi::c_void) -> std::ffi::c_int {
        if !user_data.is_null() {
            // SAFETY: `user_data` was created by `Box::into_raw(Box::new(...))` below and stays
            // live until GLib invokes `destroy_signal_payload` after this callback returns `0`
            // (`G_SOURCE_REMOVE`). GLib dispatches `g_unix_signal_add_full` on the main loop
            // thread (never inside async signal context).
            let payload = unsafe { &*(user_data as *const SignalPayload) };
            payload.0.request();
            payload.1.send(UiEvent::Shutdown(payload.2.to_string()));
        }
        0 // G_SOURCE_REMOVE
    }

    extern "C" fn destroy_signal_payload(user_data: *mut std::ffi::c_void) {
        if !user_data.is_null() {
            // SAFETY: `user_data` was heap-allocated via `Box::into_raw` below and GLib calls
            // this `GDestroyNotify` callback at most once when the signal source is finalized.
            unsafe {
                drop(Box::from_raw(user_data as *mut SignalPayload));
            }
        }
    }

    const G_PRIORITY_DEFAULT: std::ffi::c_int = 0;
    let raw = Box::into_raw(Box::new((shutdown, ui, reason))) as *mut std::ffi::c_void;
    // SAFETY: libglib-2.0 is linked by gtk4; ownership of `raw` transfers to GLib, which frees it
    // exactly once via `destroy_signal_payload` when the signal source is removed/destroyed.
    let source_id = unsafe {
        g_unix_signal_add_full(
            G_PRIORITY_DEFAULT,
            signum,
            on_unix_signal,
            raw,
            destroy_signal_payload,
        )
    };
    if source_id == 0 {
        destroy_signal_payload(raw);
    }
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

fn configure_process_before_gtk() -> AppConfig {
    // Configure glibc malloc arenas & GSK renderer BEFORE GTK4 initializes or any
    // threads spawn (strictly single-threaded here -> sound to call `mallopt` / `env::set_var`).
    // SAFETY: called strictly single-threaded at process startup before GTK init or thread spawns.
    unsafe {
        platform::configure_glibc_allocator();
    }
    let (boot_cfg, _) = AppConfig::load_or_create();
    let env_overlay_gsk = env::var("POE2_OVERLAY_GSK_RENDERER").ok();
    if let Some(rend) = resolve_effective_gsk_renderer(env_overlay_gsk.as_deref(), &boot_cfg.ui) {
        // SAFETY: called strictly single-threaded at process startup before GTK init or thread spawns.
        unsafe {
            env::set_var("GSK_RENDERER", rend.as_ref());
        }
    }
    boot_cfg
}

fn init_pob_engine_or_exit(rt_init: &DaemonRuntime) -> Option<Arc<Mutex<PobEngine>>> {
    let pre_killer = crate::pob::BridgeKiller::new();
    rt_init.register_bridge_killer(pre_killer.clone());
    if rt_init.shutdown.is_requested() {
        pre_killer.shutdown_and_kill();
        return None;
    }
    let (engine, bridge_killer) = match PobEngine::new_with_killer(pre_killer) {
        Ok(e) => {
            let killer = e.bridge_killer();
            (Arc::new(Mutex::new(e)), killer)
        }
        Err(err) => {
            if rt_init.shutdown.is_requested() {
                return None;
            }
            eprintln!("Fatal: failed to initialize PoB 2 engine: {err:#}");
            rt_init.cleanup();
            std::process::exit(1);
        }
    };
    rt_init.register_engine(engine.clone(), bridge_killer);
    if rt_init.shutdown.is_requested() {
        lock_engine(&engine).kill_bridge();
        return None;
    }
    Some(engine)
}

fn spawn_startup_sync_thread(
    engine: Arc<Mutex<PobEngine>>,
    price_svc: Arc<PriceService>,
    rt: DaemonRuntime,
) {
    let _ = thread::Builder::new()
        .name("startup-sync".to_string())
        .stack_size(worker_stack_medium())
        .spawn(move || {
            match run_sync_unlocked(&engine, Some(price_svc.as_ref()), "startup", &rt) {
                Ok(v) => {
                    let ch = v.get("character").and_then(|x| x.as_str()).unwrap_or("");
                    let lv = v.get("level").and_then(|x| x.as_i64()).unwrap_or(0);
                    println!("Startup sync ok: {ch} Lv {lv}");
                    let (gp, ar) = {
                        let eng_g = lock_engine(&engine);
                        (
                            eng_g.current_guide_progress(),
                            eng_g.current_archetype_report(),
                        )
                    };
                    rt.ui.send(UiEvent::SyncDone {
                        ok: true,
                        message: format!("✓ Synced {ch} (Lv {lv}) on startup"),
                        guide_progress: gp,
                        archetype_report: ar.map(Box::new),
                    });
                }
                Err(e) => eprintln!("Startup sync skipped: {e}"),
            }
            platform::trim_process_heap();
        });
}

#[allow(clippy::too_many_arguments)]
fn spawn_daemon_subsystems(
    engine: Arc<Mutex<PobEngine>>,
    price_svc: Arc<PriceService>,
    sync_cfg: config::SyncConfig,
    active_league: String,
    client_log: Option<std::path::PathBuf>,
    trade_port: u16,
    action_rx: mpsc::Receiver<UiAction>,
    rt_init: DaemonRuntime,
) {
    let map_session = Arc::new(Mutex::new(DaemonMapSession::default()));
    let last_base_stats = Arc::new(Mutex::new(std::collections::HashMap::<String, f64>::new()));
    let price_dispatcher =
        spawn_price_worker(price_svc.clone(), map_session.clone(), rt_init.clone());
    spawn_map_session_poller(
        engine.clone(),
        price_svc.clone(),
        map_session.clone(),
        active_league,
        client_log.clone(),
        rt_init.clone(),
    );

    // Optional startup background sync so the character XML is immediately fresh
    if sync_cfg.auto_sync && sync_cfg.sync_on_startup {
        spawn_startup_sync_thread(engine.clone(), price_svc.clone(), rt_init.clone());
    }

    // Dynamic Client.txt watcher supporting live hot-reload of [sync] settings
    start_client_log_watcher(
        engine.clone(),
        price_svc.clone(),
        sync_cfg,
        client_log,
        rt_init.clone(),
    );

    let craft_svc = Arc::new(Mutex::new(DaemonCraftState::new()));
    let wallet = Arc::new(Mutex::new(DaemonWallet::default()));
    let profit_verify_tx =
        spawn_profit_verify_worker(engine.clone(), price_svc.clone(), rt_init.clone());
    let craft_tx = spawn_craft_worker(
        engine.clone(),
        price_svc.clone(),
        craft_svc.clone(),
        wallet.clone(),
        profit_verify_tx.clone(),
        rt_init.clone(),
    );
    let doctor_tx = spawn_doctor_worker(
        engine.clone(),
        price_svc.clone(),
        craft_svc.clone(),
        rt_init.clone(),
    );

    spawn_config_watcher(engine.clone(), price_svc.clone(), rt_init.clone());
    spawn_clipboard_watcher(
        engine.clone(),
        price_svc.clone(),
        craft_svc.clone(),
        wallet.clone(),
        map_session.clone(),
        last_base_stats.clone(),
        price_dispatcher.clone(),
        rt_init.clone(),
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
        rt_init.clone(),
    );
    trade_http::spawn_trade_http_server(
        engine.clone(),
        price_svc.clone(),
        price_dispatcher.clone(),
        rt_init.clone(),
        trade_port,
    );
    spawn_control_socket(
        engine,
        price_svc,
        craft_svc,
        last_base_stats,
        price_dispatcher,
        rt_init,
    );
    // Reclaim transient cold-startup TOML/JSON/XML parse heap pages back to the OS.
    platform::trim_process_heap();
}

fn run_daemon_init(
    boot_ui_cfg: UiConfig,
    boot_price_cfg: config::PriceConfig,
    action_rx: mpsc::Receiver<UiAction>,
    rt_init: DaemonRuntime,
) {
    // Construct PriceService and kick off economy/Trade2 cache warmup immediately in
    // parallel with cold LuaJIT / PoB 2 startup!
    let price_svc = Arc::new(PriceService::new(&boot_price_cfg));
    let boot_league = resolve_league_with_hint(&boot_price_cfg, "");
    if boot_price_cfg.enabled {
        PriceService::warm_cache_async(price_svc.clone(), boot_league.clone());
    }

    let Some(engine) = init_pob_engine_or_exit(&rt_init) else {
        return;
    };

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
        let league = resolve_active_league(&mut eng, Some(price_svc.as_ref()), &rt_init);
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
        rt_init.ui.send(UiEvent::ReloadUiConfig(ui_cfg));
    }
    if init_guide_src.is_some() || init_stage_manual {
        rt_init.ui.send(UiEvent::GuideStatus {
            loading: false,
            source: init_guide_src,
            status: None,
            error: None,
            stage_manual: Some(init_stage_manual),
            generation: None,
        });
    }
    if let Some(src) = pending_guide {
        spawn_background_guide_fetch(engine.clone(), src, false, rt_init.clone());
    }
    if price_cfg.enabled
        && (!boot_price_cfg.enabled
            || (!active_league.is_empty() && !active_league.eq_ignore_ascii_case(&boot_league)))
    {
        PriceService::warm_cache_async(price_svc.clone(), active_league.clone());
    }

    spawn_daemon_subsystems(
        engine,
        price_svc,
        sync_cfg,
        active_league,
        client_log,
        trade_port,
        action_rx,
        rt_init,
    );
}

fn activate_overlay_ui(
    app: &Application,
    boot_cfg: AppConfig,
    launch_opts: cli::DaemonLaunchOpts,
    rt_activate: &DaemonRuntime,
) {
    // Build UI immediately on the GTK main thread so Wayland stays responsive while
    // LuaJIT startup and any remote guide fetch run asynchronously on a worker thread.
    let (action_tx, action_rx) = mpsc::channel::<UiAction>();
    let ui = OverlayUi::build(
        app,
        &boot_cfg.ui,
        action_tx,
        rt_activate.gens.clone(),
        rt_activate.focus.clone(),
        rt_activate.cdn_warm.clone(),
    );
    // Keep GTK application alive even if the compositor destroys/closes the overlay window.
    let hold_guard = Some(app.hold());
    UI_SHELL.with(|cell| {
        *cell.borrow_mut() = Some(UiShell {
            ui,
            app: app.clone(),
            hold_guard,
        });
    });

    {
        let focus_ui = rt_activate.ui.clone();
        focus_watch::spawn_focus_watcher(
            rt_activate.shutdown.clone(),
            rt_activate.sway_child.clone(),
            rt_activate.focus.clone(),
            move |snap| {
                focus_ui.send(UiEvent::FocusChanged(snap));
            },
        );
    }

    #[cfg(unix)]
    {
        install_unix_signal_shutdown(
            2,
            "SIGINT",
            rt_activate.shutdown.clone(),
            rt_activate.ui.clone(),
        );
        install_unix_signal_shutdown(
            15,
            "SIGTERM",
            rt_activate.shutdown.clone(),
            rt_activate.ui.clone(),
        );
    }

    let exit_when_game_closes = !launch_opts.always_on && boot_cfg.sync.exit_when_game_closes;
    let follow_game = !launch_opts.always_on && launch_opts.follow_game && exit_when_game_closes;
    {
        let game_ui = rt_activate.ui.clone();
        game_watch::spawn_game_watcher(
            follow_game,
            exit_when_game_closes,
            rt_activate.shutdown.clone(),
            move |reason| {
                game_ui.send(UiEvent::Shutdown(reason.to_string()));
            },
        );
    }

    let boot_ui_cfg = boot_cfg.ui.clone();
    let boot_price_cfg = boot_cfg.price.clone();
    let rt_init = rt_activate.clone();
    if let Err(err) = thread::Builder::new()
        .name("daemon-init".to_string())
        .stack_size(worker_stack_medium())
        .spawn(move || run_daemon_init(boot_ui_cfg, boot_price_cfg, action_rx, rt_init))
    {
        eprintln!("Fatal: failed to spawn daemon-init thread: {err}");
        UI_SHELL.with(|cell| {
            *cell.borrow_mut() = None;
        });
        UI_RUNTIME.with(|cell| {
            *cell.borrow_mut() = None;
        });
        rt_activate.cleanup();
        std::process::exit(1);
    }
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if let Some(code) = handle_cli(&args) {
        std::process::exit(code);
    }
    let launch_opts = parse_daemon_args(&args).ok().flatten().unwrap_or_default();
    let boot_cfg_slot = RefCell::new(Some(configure_process_before_gtk()));

    let shutdown = ShutdownSignal::new();
    let gens = DaemonGenerations::default();
    UI_RUNTIME.with(|cell| {
        *cell.borrow_mut() = Some((shutdown.clone(), gens.clone()));
    });
    let ui_dispatcher = make_gtk_ui_dispatcher();
    let runtime = DaemonRuntime::new(shutdown, gens, ui_dispatcher);

    let app = Application::builder()
        .application_id("dev.poe2.pob.overlay")
        .build();

    let started = Cell::new(false);
    let rt_activate = runtime.clone();
    app.connect_activate(move |app| {
        if started.replace(true) {
            return;
        }
        let boot_cfg = boot_cfg_slot
            .borrow_mut()
            .take()
            .unwrap_or_else(|| AppConfig::load_or_create().0);
        activate_overlay_ui(app, boot_cfg, launch_opts, &rt_activate);
    });

    let prog = args
        .first()
        .map(String::as_str)
        .unwrap_or("poe2-pob-overlay");
    app.run_with_args(&[prog]);
    UI_SHELL.with(|cell| {
        *cell.borrow_mut() = None;
    });
    UI_RUNTIME.with(|cell| {
        *cell.borrow_mut() = None;
    });
    runtime.cleanup();
}
