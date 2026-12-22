mod affix;
mod config;
mod guide;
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
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const DEFAULT_POE2_LEAGUE: &str = "Conquerors of Wraeclast";

const VERSION: &str = env!("CARGO_PKG_VERSION");
const MAX_CLIPBOARD_BYTES: usize = 128 * 1024;
const MAX_SOCKET_REQ_BYTES: u64 = 256 * 1024;
const MAX_SOCKET_CONNS: usize = 16;

static ACTIVE_SOCKET_CONNS: AtomicUsize = AtomicUsize::new(0);

struct SocketConnGuard;
impl Drop for SocketConnGuard {
    fn drop(&mut self) {
        ACTIVE_SOCKET_CONNS.fetch_sub(1, Ordering::AcqRel);
    }
}

pub(crate) enum UiEvent {
    Show(Box<ComparisonResult>),
    Hide,
    SyncDone {
        ok: bool,
        message: String,
        guide_progress: Option<GuideProgress>,
    },
    EquipDone {
        ok: bool,
        message: String,
        item_raw: String,
        slot: String,
    },
    GuideUpdate {
        guide_progress: GuideProgress,
        slot_matches: Vec<(String, Option<GuideItemMatch>)>,
        candidate_raw: String,
    },
    PriceUpdate {
        candidate_raw: String,
        estimate: Box<PriceEstimate>,
    },
    SellPolicyUpdate {
        threshold_ex: f64,
        hint: String,
        strictness: String,
    },
    ReloadUiConfig(UiConfig),
    TogglePin,
    ToggleCompact,
    NextTab,
    PrevTab,
    HistPrev,
    HistNext,
}

thread_local! {
    static OVERLAY_UI: RefCell<Option<OverlayUi>> = const { RefCell::new(None) };
}

pub(crate) fn dispatch_ui(ev: UiEvent) {
    glib::MainContext::default().invoke(move || {
        let ui = OVERLAY_UI.with(|cell| cell.borrow().clone());
        let Some(ui) = ui else {
            return;
        };
        match ev {
            UiEvent::Show(res) => ui.show_result(*res),
            UiEvent::Hide => ui.hide(),
            UiEvent::SyncDone {
                ok,
                message,
                guide_progress,
            } => ui.notify_sync_done(ok, &message, guide_progress),
            UiEvent::EquipDone {
                ok,
                message,
                item_raw,
                slot,
            } => ui.notify_equip_done(ok, &message, &item_raw, &slot),
            UiEvent::GuideUpdate {
                guide_progress,
                slot_matches,
                candidate_raw,
            } => ui.show_guide_update(guide_progress, slot_matches, &candidate_raw),
            UiEvent::PriceUpdate {
                candidate_raw,
                estimate,
            } => ui.show_price_update(&candidate_raw, *estimate),
            UiEvent::SellPolicyUpdate {
                threshold_ex,
                hint,
                strictness,
            } => ui.update_sell_policy(threshold_ex, hint, strictness),
            UiEvent::ReloadUiConfig(cfg) => ui.reload_ui_config(&cfg),
            UiEvent::TogglePin => ui.toggle_pin(),
            UiEvent::ToggleCompact => ui.toggle_compact(),
            UiEvent::NextTab => ui.step_tab(1),
            UiEvent::PrevTab => ui.step_tab(-1),
            UiEvent::HistPrev => ui.step_history(-1),
            UiEvent::HistNext => ui.step_history(1),
        }
    });
}

pub(crate) fn lock_engine(engine: &Arc<Mutex<PobEngine>>) -> MutexGuard<'_, PobEngine> {
    engine.lock().unwrap_or_else(|e| e.into_inner())
}

fn reload_config_and_notify_ui(eng: &mut PobEngine) -> bool {
    if eng.reload_config_if_changed() {
        dispatch_ui(UiEvent::ReloadUiConfig(eng.config.ui.clone()));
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
    DEFAULT_POE2_LEAGUE.to_string()
}

pub(crate) fn resolve_active_league(eng: &mut PobEngine) -> String {
    reload_config_and_notify_ui(eng);
    if let Some(ref l) = eng.config.price.league {
        let trimmed = l.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    let ping = eng.ping();
    let char_league = ping
        .get("character")
        .and_then(|c| c.get("lastLeague"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    resolve_league_with_hint(&eng.config.price, char_league)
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

fn is_safe_trade_url(url: &str) -> bool {
    url.starts_with("https://www.pathofexile.com/trade2/")
        && !url.contains("..")
        && !url
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || matches!(c, '?' | '#' | '\\'))
}

fn run_sync_unlocked(engine: &Arc<Mutex<PobEngine>>, reason: &str) -> Result<Value, String> {
    let req = {
        let mut eng = lock_engine(engine);
        reload_config_and_notify_ui(&mut eng);
        match eng.prepare_sync_request() {
            Ok(req) => req,
            Err(e) => {
                let msg = e.to_string();
                eng.record_sync_error(&msg);
                return Err(msg);
            }
        }
    };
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

fn handle_cli(args: &[String]) -> Option<i32> {
    if args.len() <= 1 || args[1] == "daemon" {
        return None;
    }
    match args[1].as_str() {
        "help" | "-h" | "--help" => {
            println!(
                "poe2-pob-overlay v{VERSION} — Fullscreen PoE 2 PoB HUD with live sync, market pricing & guides\n\n\
Usage:\n  \
  poe2-pob-overlay                          Start background daemon + Wayland overlay\n  \
  poe2-pob-overlay status                   Show active build, profile, guide & sync status\n  \
  poe2-pob-overlay sync                     Sync live character from GGG API right now\n  \
  poe2-pob-overlay price [item|file|-]      Price check clipboard item (or arg/file/stdin) as JSON\n  \
  poe2-pob-overlay validate-pricing <json>  Run offline Rust pricing estimator on a JSON snapshot\n  \
  poe2-pob-overlay set-guide <url|path> [build_match]  Attach Maxroll / pobb.in / poe.ninja / .build / .xml guide\n  \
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
            let daemon_ok = send_daemon_rpc(json!({ "action": "ping" })).is_ok();
            chk(
                daemon_ok,
                "Daemon socket",
                format!(
                    "{} (trade HTTP: http://127.0.0.1:{}/)",
                    runtime_sock_path().display(),
                    trade_http::resolve_port(&cfg)
                ),
            );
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
        "set-guide" => {
            let Some(url) = args.get(2) else {
                eprintln!("Usage: poe2-pob-overlay set-guide <url|path> [build_match]");
                return Some(2);
            };
            let target = args.get(3).map(String::as_str).unwrap_or("*");
            let mut cfg = match load_config_for_cli_mutation() {
                Ok(c) => c,
                Err(e) => {
                    eprintln!("{e}");
                    return Some(1);
                }
            };
            if target == "*" {
                cfg.default_profile.guide_source = Some(url.clone());
                for p in &mut cfg.profiles {
                    if p.build_match == "*" {
                        p.guide_source = Some(url.clone());
                    }
                }
            } else if let Some(p) = cfg
                .profiles
                .iter_mut()
                .find(|p| p.build_match.eq_ignore_ascii_case(target))
            {
                p.guide_source = Some(url.clone());
            } else {
                let mut new_prof = cfg.default_profile.clone();
                new_prof.build_match = target.to_string();
                new_prof.guide_source = Some(url.clone());
                cfg.profiles.push(new_prof);
            }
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
            let norm_preset = preset.to_lowercase();
            let target = args.get(3).map(String::as_str).unwrap_or("*");
            let mut cfg = match load_config_for_cli_mutation() {
                Ok(c) => c,
                Err(e) => {
                    eprintln!("{e}");
                    return Some(1);
                }
            };
            if target == "*" {
                cfg.default_profile.preset = norm_preset.clone();
                cfg.default_profile.weights = None;
                for p in &mut cfg.profiles {
                    if p.build_match == "*" {
                        p.preset = norm_preset.clone();
                        p.weights = None;
                    }
                }
            } else if let Some(p) = cfg
                .profiles
                .iter_mut()
                .find(|p| p.build_match.eq_ignore_ascii_case(target))
            {
                p.preset = norm_preset.clone();
                p.weights = None;
            } else {
                let mut new_prof = cfg.default_profile.clone();
                new_prof.build_match = target.to_string();
                new_prof.preset = norm_preset.clone();
                new_prof.weights = None;
                cfg.profiles.push(new_prof);
            }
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
                    let league = resolve_league_with_hint(&cfg.price, "");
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

#[derive(Clone)]
struct PriceDispatcher {
    tx: mpsc::Sender<PriceJob>,
    generation: Arc<AtomicU64>,
}

impl PriceDispatcher {
    fn enqueue(
        &self,
        candidate_raw: String,
        league: String,
        options: PriceQueryOptions,
        debounce_ms: u64,
    ) {
        let generation = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
        let _ = self.tx.send(PriceJob {
            candidate_raw,
            league,
            options,
            debounce_ms,
            generation,
        });
    }

    fn cancel_pending(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
    }
}

fn spawn_price_worker(price_svc: Arc<PriceService>) -> PriceDispatcher {
    let (tx, rx) = mpsc::channel::<PriceJob>();
    let gen_counter = Arc::new(AtomicU64::new(0));
    let worker_gen = gen_counter.clone();

    thread::spawn(move || {
        while let Ok(mut job) = rx.recv() {
            while let Ok(newer) = rx.try_recv() {
                job = newer;
            }
            if worker_gen.load(Ordering::Acquire) != job.generation {
                continue;
            }
            if job.debounce_ms > 0 {
                let deadline = Instant::now() + Duration::from_millis(job.debounce_ms);
                let mut superseded = false;
                while Instant::now() < deadline {
                    if worker_gen.load(Ordering::Acquire) != job.generation {
                        superseded = true;
                        break;
                    }
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    thread::sleep(remaining.min(Duration::from_millis(50)));
                }
                if superseded || worker_gen.load(Ordering::Acquire) != job.generation {
                    continue;
                }
            }
            let est = price_svc.price_item_live(&job.candidate_raw, &job.league, job.options);
            if worker_gen.load(Ordering::Acquire) != job.generation {
                continue;
            }
            dispatch_ui(UiEvent::PriceUpdate {
                candidate_raw: job.candidate_raw,
                estimate: Box::new(est),
            });
        }
    });

    PriceDispatcher {
        tx,
        generation: gen_counter,
    }
}

fn process_clipboard_text(
    raw: &str,
    last_text: &mut String,
    last_time: &mut Option<Instant>,
    engine: &Arc<Mutex<PobEngine>>,
    price_svc: &Arc<PriceService>,
    price_dispatcher: &PriceDispatcher,
) {
    let is_gear = is_poe_item(raw);
    if !is_gear && !PriceService::is_priceable_clipboard(raw) {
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
        let (mut res, price_cfg, league) = {
            let mut eng = lock_engine(engine);
            reload_config_and_notify_ui(&mut eng);
            let res = eng.compare(raw);
            let price_cfg = eng.config.price.clone();
            let league = if !res.character.last_league.trim().is_empty() {
                resolve_league_with_hint(&price_cfg, &res.character.last_league)
            } else {
                resolve_active_league(&mut eng)
            };
            (res, price_cfg, league)
        };

        if price_cfg.enabled {
            let wealth = if !res.build_file.is_empty() {
                Some(price_svc.estimate_build_wealth(Path::new(&res.build_file), &league))
            } else {
                None
            };
            let dummy_est = PriceEstimate {
                ok: true,
                divine_ex_rate: wealth
                    .as_ref()
                    .map(|w| w.divine_ex_rate)
                    .unwrap_or_else(|| price_svc.live_rates(&league).0),
                ..Default::default()
            };
            let sd = price_svc.evaluate_sell(false, Some("bad"), &dummy_est, wealth.as_ref(), Some(&price_cfg));
            res.sell_threshold_ex = Some(sd.threshold_ex);
            res.sell_hint = Some(crate::ui::format::format_sell_threshold_hint(
                &sd,
                dummy_est.divine_ex_rate,
            ));
            res.sell_strictness = Some(if sd.is_manual {
                "custom".to_string()
            } else {
                SellStrictness::from_config(&price_cfg.sell_strictness, price_cfg.sell_strictness_mult)
                    .preset_key()
                    .to_string()
            });

            if let Some(est) = price_svc.try_instant_economy_price(raw, &league) {
                price_dispatcher.cancel_pending();
                res.price = Some(est);
            } else if res.waystone.is_none() {
                let default_opts = default_price_options(&price_cfg);
                let mut placeholder =
                    price_svc.build_loading_placeholder(raw, &league, &default_opts);
                let is_unidentified = raw.lines().any(|l| l.trim() == "Unidentified");
                if price_cfg.auto_price_rares && !is_unidentified {
                    res.price = Some(placeholder);
                    price_dispatcher.enqueue(
                        raw.to_string(),
                        league,
                        default_opts,
                        price_cfg.rare_debounce_ms,
                    );
                } else {
                    price_dispatcher.cancel_pending();
                    placeholder.loading = false;
                    placeholder.ok = false;
                    res.price = Some(placeholder);
                }
            } else {
                price_dispatcher.cancel_pending();
            }
        }

        dispatch_ui(UiEvent::Show(Box::new(res)));
    } else {
        let t0 = Instant::now();
        let (price_cfg, league, sync_info, build_name) = {
            let mut eng = lock_engine(engine);
            reload_config_and_notify_ui(&mut eng);
            let price_cfg = eng.config.price.clone();
            let league = resolve_active_league(&mut eng);
            let sync_info = eng.sync_info();
            let build_name = eng.active_build_name();
            (price_cfg, league, sync_info, build_name)
        };
        if price_cfg.enabled
            && let Some(est) = price_svc.try_instant_economy_price(raw, &league)
        {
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
                price: Some(est),
                price_only: true,
                ..Default::default()
            };
            dispatch_ui(UiEvent::Show(Box::new(res)));
        }
    }
}

fn spawn_clipboard_watcher(
    engine: Arc<Mutex<PobEngine>>,
    price_svc: Arc<PriceService>,
    price_dispatcher: PriceDispatcher,
) {
    thread::spawn(move || {
        let mut last_text = String::new();
        let mut last_time: Option<Instant> = None;
        let mut warned_spawn = false;

        loop {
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

            if let Some(mut stdout) = proc.stdout.take() {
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
            let _ = proc.kill();
            let _ = proc.wait();
            thread::sleep(Duration::from_secs(1));
        }
    });
}

fn spawn_ui_action_worker(
    engine: Arc<Mutex<PobEngine>>,
    price_svc: Arc<PriceService>,
    action_rx: mpsc::Receiver<UiAction>,
    price_dispatcher: PriceDispatcher,
) {
    thread::spawn(move || {
        while let Ok(act) = action_rx.recv() {
            match act {
                UiAction::Equip { item_text, slot } => {
                    let (ok, msg) = {
                        let mut eng = lock_engine(&engine);
                        match eng.equip_item(&item_text, &slot) {
                            Ok(v) => (
                                true,
                                format!(
                                    "✓ Equipped {} in {} & saved PoB XML",
                                    v.get("itemName").and_then(|x| x.as_str()).unwrap_or("item"),
                                    slot
                                ),
                            ),
                            Err(e) => (false, format!("Equip failed: {e}")),
                        }
                    };
                    dispatch_ui(UiEvent::EquipDone {
                        ok,
                        message: msg,
                        item_raw: item_text,
                        slot,
                    });
                }
                UiAction::SyncNow => {
                    let (ok, msg, gp) = match run_sync_unlocked(&engine, "manual") {
                        Ok(v) => {
                            let ch = v.get("character").and_then(|x| x.as_str()).unwrap_or("");
                            let lv = v.get("level").and_then(|x| x.as_i64()).unwrap_or(0);
                            let gp = lock_engine(&engine).current_guide_progress();
                            (true, format!("✓ Synced {ch} (Lv {lv}) from PoE 2"), gp)
                        }
                        Err(e) => {
                            let gp = lock_engine(&engine).current_guide_progress();
                            (false, format!("Sync error: {e}"), gp)
                        }
                    };
                    dispatch_ui(UiEvent::SyncDone {
                        ok,
                        message: msg,
                        guide_progress: gp,
                    });
                }
                UiAction::SetGuideStage {
                    index,
                    slots,
                    candidate_raw,
                } => {
                    let (gp, slot_matches) = {
                        let mut eng = lock_engine(&engine);
                        eng.set_stage_override(Some(index));
                        let gp = eng.current_guide_progress();
                        let matches = slots
                            .iter()
                            .map(|s| (s.clone(), eng.evaluate_slot_guide_match(s, &candidate_raw)))
                            .collect();
                        (gp, matches)
                    };
                    if let Some(gp) = gp {
                        dispatch_ui(UiEvent::GuideUpdate {
                            guide_progress: gp,
                            slot_matches,
                            candidate_raw,
                        });
                    }
                }
                UiAction::PriceItem {
                    candidate_raw,
                    options,
                    persist_prefs,
                } => {
                    let same_base = options.same_base;
                    let instant_only = options.instant_only;
                    let match_corrupted = options.match_corrupted;
                    let clamped_ratio = PriceConfig::clamp_min_roll_ratio(options.min_roll_ratio);
                    let mut opts = options;
                    opts.min_roll_ratio = clamped_ratio;
                    let league = {
                        let mut eng = lock_engine(&engine);
                        let league = resolve_active_league(&mut eng);
                        if persist_prefs {
                            eng.config.price.same_base_default = same_base;
                            eng.config.price.instant_only_default = instant_only;
                            eng.config.price.match_corrupted_default = match_corrupted;
                            eng.config.price.default_min_roll_ratio = clamped_ratio;
                        }
                        league
                    };
                    price_dispatcher.enqueue(candidate_raw, league, opts, 0);
                    if persist_prefs {
                        match AppConfig::persist_price_prefs(
                            same_base,
                            instant_only,
                            match_corrupted,
                            clamped_ratio,
                        ) {
                            Ok(true) => {
                                let mut eng = lock_engine(&engine);
                                eng.reload_config_if_changed();
                                eng.config.price.same_base_default = same_base;
                                eng.config.price.instant_only_default = instant_only;
                                eng.config.price.match_corrupted_default = match_corrupted;
                                eng.config.price.default_min_roll_ratio = clamped_ratio;
                            }
                            Ok(false) => {}
                            Err(e) => {
                                eprintln!("Warning: failed to persist price preferences: {e}");
                            }
                        }
                    }
                }
                UiAction::CycleSellStrictness => {
                    let (next_preset, price_cfg, league, build_file) = {
                        let mut eng = lock_engine(&engine);
                        // Reload any external config edits BEFORE reading/mutating price settings
                        let league = resolve_active_league(&mut eng);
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
                            // Refresh eng.config_mtime so our own write stays in sync with disk
                            eng.reload_config_if_changed();
                        }
                        eng.config.price.sell_strictness = next_preset.clone();
                        eng.config.price.sell_strictness_mult = None;
                        eng.config.price.fixed_sell_threshold_ex = None;
                        let build_file = eng
                            .active_build_path()
                            .map(|p| p.to_string_lossy().to_string())
                            .unwrap_or_default();
                        (next_preset, eng.config.price.clone(), league, build_file)
                    };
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
                UiAction::OpenUrl(url) => {
                    if is_safe_trade_url(&url) {
                        if let Ok(mut child) = Command::new("xdg-open")
                            .arg(&url)
                            .stdin(Stdio::null())
                            .stdout(Stdio::null())
                            .stderr(Stdio::null())
                            .spawn()
                        {
                            thread::spawn(move || {
                                let _ = child.wait();
                            });
                        }
                    } else {
                        eprintln!("Refusing to open non-trade URL: {url}");
                    }
                }
            }
        }
    });
}

fn handle_control_connection(
    mut stream: UnixStream,
    engine: Arc<Mutex<PobEngine>>,
    price_svc: Arc<PriceService>,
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
            let v = {
                let mut eng = lock_engine(&engine);
                reload_config_and_notify_ui(&mut eng);
                eng.ping()
            };
            serde_json::to_vec(&v).unwrap_or_default()
        }
        "hide" => {
            dispatch_ui(UiEvent::Hide);
            br#"{"ok":true}"#.to_vec()
        }
        "reload_ui" => {
            let ui_cfg = {
                let mut eng = lock_engine(&engine);
                eng.reload_config_if_changed();
                eng.config.ui.clone()
            };
            dispatch_ui(UiEvent::ReloadUiConfig(ui_cfg));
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
        "sync" => {
            let v = match run_sync_unlocked(&engine, "rpc") {
                Ok(v) => {
                    let ch = v.get("character").and_then(|x| x.as_str()).unwrap_or("");
                    let lv = v.get("level").and_then(|x| x.as_i64()).unwrap_or(0);
                    let gp = lock_engine(&engine).current_guide_progress();
                    dispatch_ui(UiEvent::SyncDone {
                        ok: true,
                        message: format!("✓ Synced {ch} (Lv {lv}) from PoE 2"),
                        guide_progress: gp,
                    });
                    v
                }
                Err(e) => {
                    let gp = lock_engine(&engine).current_guide_progress();
                    dispatch_ui(UiEvent::SyncDone {
                        ok: false,
                        message: format!("Sync error: {e}"),
                        guide_progress: gp,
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
            // When switching to a new remote guide that does not need LuaJIT decoding
            // (Maxroll/Mobalytics), pre-warm the disk cache OUTSIDE the PobEngine mutex so
            // clipboard compares and Trade Ranker stay responsive during the network fetch.
            if force_param == Some(false) {
                let (build_name, cur_source) = {
                    let eng = lock_engine(&engine);
                    (
                        eng.active_build_name(),
                        eng.current_guide_progress().map(|gp| gp.source_url),
                    )
                };
                if let Ok((disk_cfg, _)) = AppConfig::try_load()
                    && let Some(src) = disk_cfg
                        .profile_for_build(&build_name)
                        .guide_source
                        .filter(|s| {
                            cur_source.as_deref() != Some(s.trim())
                                && crate::guide::can_prefetch_without_pob(s)
                        })
                {
                    let _ = crate::guide::load_guide(&src, false, |_| {
                        Err(anyhow::anyhow!("requires pob decoder"))
                    });
                }
            }

            let (v, updated_gp) = {
                let mut eng = lock_engine(&engine);
                let cfg_reloaded = reload_config_and_notify_ui(&mut eng);
                let desired_src = eng
                    .active_profile()
                    .guide_source
                    .filter(|s| !s.trim().is_empty());
                let force_refresh = force_param.unwrap_or(!cfg_reloaded);
                let already_loaded = !force_refresh
                    && match (&desired_src, eng.current_guide_progress()) {
                        (None, None) => true,
                        (Some(src), Some(gp)) => {
                            gp.source_url == src.trim() || gp.source_url == "pob-code"
                        }
                        _ => false,
                    };
                if already_loaded {
                    let gp = eng.current_guide_progress();
                    (json!({ "ok": true, "guide": gp }), gp)
                } else {
                    match eng.ensure_guide_loaded(true) {
                        Ok(()) => {
                            let gp = eng.current_guide_progress();
                            (json!({ "ok": true, "guide": gp }), gp)
                        }
                        Err(e) => (json!({ "ok": false, "error": e.to_string() }), None),
                    }
                }
            };
            if let Some(gp) = updated_gp {
                dispatch_ui(UiEvent::GuideUpdate {
                    guide_progress: gp,
                    slot_matches: Vec::new(),
                    candidate_raw: String::new(),
                });
            }
            serde_json::to_vec(&v).unwrap_or_default()
        }
        "guide" => {
            let v = {
                let mut eng = lock_engine(&engine);
                reload_config_and_notify_ui(&mut eng);
                json!({ "ok": true, "guide": eng.current_guide_progress() })
            };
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
                let (price_cfg, league) = {
                    let mut eng = lock_engine(&engine);
                    reload_config_and_notify_ui(&mut eng);
                    let cfg = eng.config.price.clone();
                    let league = req
                        .get("league")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| resolve_active_league(&mut eng));
                    (cfg, league)
                };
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
            if !is_poe_item(item_text) {
                br#"{"ok":false,"ignored":true}"#.to_vec()
            } else {
                let (mut res, price_cfg, league) = {
                    let mut eng = lock_engine(&engine);
                    reload_config_and_notify_ui(&mut eng);
                    let res = eng.compare(item_text);
                    let price_cfg = eng.config.price.clone();
                    let league = if !res.character.last_league.trim().is_empty() {
                        resolve_league_with_hint(&price_cfg, &res.character.last_league)
                    } else {
                        resolve_active_league(&mut eng)
                    };
                    (res, price_cfg, league)
                };
                if price_cfg.enabled {
                    let wealth = if !res.build_file.is_empty() {
                        Some(price_svc.estimate_build_wealth(Path::new(&res.build_file), &league))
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
                    res.sell_threshold_ex = Some(sd.threshold_ex);
                    res.sell_hint = Some(crate::ui::format::format_sell_threshold_hint(&sd, div_rate));
                    res.sell_strictness = Some(if sd.is_manual {
                        "custom".to_string()
                    } else {
                        SellStrictness::from_config(
                            &price_cfg.sell_strictness,
                            price_cfg.sell_strictness_mult,
                        )
                        .preset_key()
                        .to_string()
                    });
                    if let Some(est) = price_svc.try_instant_economy_price(item_text, &league) {
                        res.price = Some(est);
                    } else if res.waystone.is_none() {
                        let opts = default_price_options(&price_cfg);
                        let mut placeholder =
                            price_svc.build_loading_placeholder(item_text, &league, &opts);
                        placeholder.loading = false;
                        placeholder.ok = false;
                        res.price = Some(placeholder);
                    }
                }
                let bytes = serde_json::to_vec(&res).unwrap_or_else(|e| {
                    serde_json::to_vec(&json!({ "ok": false, "error": e.to_string() }))
                        .unwrap_or_default()
                });
                if show_ui {
                    dispatch_ui(UiEvent::Show(Box::new(res)));
                }
                bytes
            }
        }
    };

    let _ = stream.write_all(&out_bytes);
}

fn spawn_control_socket(engine: Arc<Mutex<PobEngine>>, price_svc: Arc<PriceService>) {
    let sock_path = runtime_sock_path();
    thread::spawn(move || {
        if let Err(e) = prepare_sock_dir(&sock_path) {
            eprintln!("failed to prepare socket dir for {:?}: {e}", sock_path);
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
        if let Err(e) = fs::set_permissions(&sock_path, fs::Permissions::from_mode(0o600)) {
            eprintln!("warning: failed to chmod 0600 {:?}: {e}", sock_path);
        }
        println!("poe2-pob-overlay listening on {:?}", sock_path);

        for mut stream in listener.incoming().flatten() {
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
            thread::spawn(move || {
                let _guard = SocketConnGuard;
                handle_control_connection(stream, eng, psvc);
            });
        }
    });
}

fn spawn_config_watcher(engine: Arc<Mutex<PobEngine>>) {
    thread::spawn(move || {
        let path = config_path();
        let mut last_mtime = fs::metadata(&path).and_then(|m| m.modified()).ok();
        loop {
            thread::sleep(Duration::from_secs(2));
            let cur_mtime = fs::metadata(&path).and_then(|m| m.modified()).ok();
            if cur_mtime != last_mtime {
                last_mtime = cur_mtime;
                let ui_cfg = {
                    let mut eng = lock_engine(&engine);
                    eng.reload_config_if_changed();
                    eng.config.ui.clone()
                };
                dispatch_ui(UiEvent::ReloadUiConfig(ui_cfg));
            }
        }
    });
}

fn start_client_log_watcher(
    engine: Arc<Mutex<PobEngine>>,
    log_path: PathBuf,
    cooldown_secs: u64,
    settle_ms: u64,
) {
    println!("Watching PoE 2 Client.txt at {:?}", log_path);
    sync::spawn_client_log_watcher(log_path, cooldown_secs, settle_ms, move |reason| {
        let auto_sync_enabled = {
            let mut eng = lock_engine(&engine);
            reload_config_and_notify_ui(&mut eng);
            eng.config.sync.auto_sync
        };
        if !auto_sync_enabled {
            return;
        }
        match run_sync_unlocked(&engine, reason) {
            Ok(v) => {
                let ch = v.get("character").and_then(|x| x.as_str()).unwrap_or("");
                let lv = v.get("level").and_then(|x| x.as_i64()).unwrap_or(0);
                println!("Auto-sync ({reason}) ok: {ch} Lv {lv}");
                let gp = lock_engine(&engine).current_guide_progress();
                dispatch_ui(UiEvent::SyncDone {
                    ok: true,
                    message: format!("✓ Auto-synced {ch} (Lv {lv}) ({reason})"),
                    guide_progress: gp,
                });
            }
            Err(e) => {
                eprintln!("Auto-sync ({reason}) error: {e}");
                let gp = lock_engine(&engine).current_guide_progress();
                dispatch_ui(UiEvent::SyncDone {
                    ok: false,
                    message: format!("Auto-sync ({reason}) error: {e}"),
                    guide_progress: gp,
                });
            }
        }
    });
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if let Some(code) = handle_cli(&args) {
        std::process::exit(code);
    }

    let app = Application::builder()
        .application_id("dev.poe2.pob.overlay")
        .build();

    let started = Cell::new(false);
    let hold_guard = RefCell::new(None);
    app.connect_activate(move |app| {
        if started.replace(true) {
            return;
        }

        // Keep GTK application alive even if the compositor destroys/closes the overlay window.
        *hold_guard.borrow_mut() = Some(app.hold());

        // Build UI immediately on the GTK main thread so Wayland stays responsive while
        // LuaJIT startup and any remote guide fetch run asynchronously on a worker thread.
        let (boot_cfg, _) = AppConfig::load_or_create();
        let (action_tx, action_rx) = mpsc::channel::<UiAction>();
        let ui = OverlayUi::build(app, &boot_cfg.ui, action_tx);
        OVERLAY_UI.with(|cell| {
            *cell.borrow_mut() = Some(ui);
        });

        thread::spawn(move || {
            let engine = match PobEngine::new() {
                Ok(e) => Arc::new(Mutex::new(e)),
                Err(err) => {
                    eprintln!("Fatal: failed to initialize PoB 2 engine: {err:#}");
                    std::process::exit(1);
                }
            };

            let (ui_cfg, sync_cfg, price_cfg, active_league, client_log, trade_port) = {
                let mut eng = lock_engine(&engine);
                let league = resolve_active_league(&mut eng);
                (
                    eng.config.ui.clone(),
                    eng.config.sync.clone(),
                    eng.config.price.clone(),
                    league,
                    eng.config.resolve_client_log(),
                    trade_http::resolve_port(&eng.config),
                )
            };
            dispatch_ui(UiEvent::ReloadUiConfig(ui_cfg));

            let price_svc = Arc::new(PriceService::new(&price_cfg));
            if price_cfg.enabled {
                PriceService::warm_cache_async(price_svc.clone(), active_league);
            }
            let price_dispatcher = spawn_price_worker(price_svc.clone());

            // Optional startup background sync so the character XML is immediately fresh
            if sync_cfg.auto_sync && sync_cfg.sync_on_startup {
                let eng_boot = engine.clone();
                thread::spawn(move || match run_sync_unlocked(&eng_boot, "startup") {
                    Ok(v) => {
                        let ch = v.get("character").and_then(|x| x.as_str()).unwrap_or("");
                        let lv = v.get("level").and_then(|x| x.as_i64()).unwrap_or(0);
                        println!("Startup sync ok: {ch} Lv {lv}");
                        let gp = lock_engine(&eng_boot).current_guide_progress();
                        dispatch_ui(UiEvent::SyncDone {
                            ok: true,
                            message: format!("✓ Synced {ch} (Lv {lv}) on startup"),
                            guide_progress: gp,
                        });
                    }
                    Err(e) => eprintln!("Startup sync skipped: {e}"),
                });
            }

            // Client.txt watcher for automatic zone-change & level-up sync
            if sync_cfg.auto_sync {
                if let Some(log_path) = client_log {
                    start_client_log_watcher(
                        engine.clone(),
                        log_path,
                        sync_cfg.cooldown_secs,
                        sync_cfg.zone_settle_ms,
                    );
                } else {
                    println!(
                        "PoE 2 Client.txt not found yet; retrying every 30s (set [sync] client_log_path in config.toml if needed)"
                    );
                    let eng_retry = engine.clone();
                    thread::spawn(move || loop {
                        thread::sleep(Duration::from_secs(30));
                        let found = {
                            let mut eng = lock_engine(&eng_retry);
                            reload_config_and_notify_ui(&mut eng);
                            if !eng.config.sync.auto_sync {
                                None
                            } else {
                                eng.config.resolve_client_log().map(|p| {
                                    (
                                        p,
                                        eng.config.sync.cooldown_secs,
                                        eng.config.sync.zone_settle_ms,
                                    )
                                })
                            }
                        };
                        if let Some((log_path, cooldown_secs, settle_ms)) = found {
                            start_client_log_watcher(
                                eng_retry,
                                log_path,
                                cooldown_secs,
                                settle_ms,
                            );
                            break;
                        }
                    });
                }
            }

            spawn_config_watcher(engine.clone());
            spawn_clipboard_watcher(
                engine.clone(),
                price_svc.clone(),
                price_dispatcher.clone(),
            );
            spawn_ui_action_worker(
                engine.clone(),
                price_svc.clone(),
                action_rx,
                price_dispatcher,
            );
            trade_http::spawn_trade_http_server(engine.clone(), price_svc.clone(), trade_port);
            spawn_control_socket(engine, price_svc);
        });
    });

    let prog = args.first().map(String::as_str).unwrap_or("poe2-pob-overlay");
    app.run_with_args(&[prog]);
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
    }
}
