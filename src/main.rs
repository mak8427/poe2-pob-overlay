mod affix;
mod config;
mod guide;
mod pob;
mod sync;
mod trade_http;
mod types;
mod ui;

use crate::config::{AppConfig, BuildProfile, UiConfig, config_path};
use crate::pob::{PobEngine, is_poe_item};
use crate::types::{ComparisonResult, GuideItemMatch, GuideProgress};
use crate::ui::{OverlayUi, UiAction};
use gtk4::glib;
use gtk4::prelude::*;
use gtk4::Application;
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::env;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::thread;
use std::time::{Duration, Instant};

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

fn prepare_sock_dir(sock_path: &Path) -> std::io::Result<()> {
    let Some(parent) = sock_path.parent() else {
        return Ok(());
    };
    let using_tmp_fallback = env::var_os("XDG_RUNTIME_DIR").is_none_or(|v| v.is_empty());
    if using_tmp_fallback {
        if let Ok(meta) = fs::symlink_metadata(parent) {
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
        } else {
            fs::create_dir_all(parent)?;
        }
        fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;
    } else if !parent.exists() {
        fs::create_dir_all(parent)?;
        let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

fn send_daemon_rpc(payload: Value) -> Result<Value, String> {
    let mut stream = UnixStream::connect(runtime_sock_path())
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
                "poe2-pob-overlay v{VERSION} — Fullscreen PoE 2 PoB HUD with live sync & guides\n\n\
Usage:\n  \
  poe2-pob-overlay                          Start background daemon + Wayland overlay\n  \
  poe2-pob-overlay status                   Show active build, profile, guide & sync status\n  \
  poe2-pob-overlay sync                     Sync live character from GGG API right now\n  \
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
                Some(0)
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
                cfg.profiles.push(BuildProfile {
                    build_match: target.to_string(),
                    guide_source: Some(url.clone()),
                    ..BuildProfile::default()
                });
            }
            if let Err(e) = cfg.save() {
                eprintln!("Failed to save config: {e}");
                return Some(1);
            }
            println!("Saved guide for profile '{target}': {url}");
            if let Ok(v) = send_daemon_rpc(json!({ "action": "reload_guide" })) {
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
            let target = args.get(3).map(String::as_str).unwrap_or("*");
            let mut cfg = match load_config_for_cli_mutation() {
                Ok(c) => c,
                Err(e) => {
                    eprintln!("{e}");
                    return Some(1);
                }
            };
            if target == "*" {
                cfg.default_profile.preset = preset.clone();
                cfg.default_profile.weights = None;
                for p in &mut cfg.profiles {
                    if p.build_match == "*" {
                        p.preset = preset.clone();
                        p.weights = None;
                    }
                }
            } else if let Some(p) = cfg
                .profiles
                .iter_mut()
                .find(|p| p.build_match.eq_ignore_ascii_case(target))
            {
                p.preset = preset.clone();
                p.weights = None;
            } else {
                cfg.profiles.push(BuildProfile {
                    build_match: target.to_string(),
                    preset: preset.clone(),
                    ..BuildProfile::default()
                });
            }
            if let Err(e) = cfg.save() {
                eprintln!("Failed to save config: {e}");
                return Some(1);
            }
            println!("Updated preset for '{target}' -> {preset}");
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
            let mut cfg = match load_config_for_cli_mutation() {
                Ok(c) => c,
                Err(e) => {
                    eprintln!("{e}");
                    return Some(1);
                }
            };
            cfg.ui.theme = theme.clone();
            if let Err(e) = cfg.save() {
                eprintln!("Failed to save config: {e}");
                return Some(1);
            }
            if send_daemon_rpc(json!({ "action": "reload_ui" })).is_ok() {
                println!("Updated theme -> {theme} (applied live)");
            } else {
                println!("Updated theme -> {theme} (will apply when daemon starts)");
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
        other => {
            eprintln!("Unknown command '{other}'. Run `poe2-pob-overlay --help`.");
            Some(2)
        }
    }
}

fn spawn_clipboard_watcher(engine: Arc<Mutex<PobEngine>>) {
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
                                        if is_poe_item(&raw) {
                                            let now = Instant::now();
                                            let is_dup = raw == last_text
                                                && last_time.is_some_and(|t| {
                                                    now.duration_since(t)
                                                        < Duration::from_millis(500)
                                                });
                                            if !is_dup {
                                                last_text = raw.clone();
                                                last_time = Some(now);
                                                let res = {
                                                    let mut eng = lock_engine(&engine);
                                                    reload_config_and_notify_ui(&mut eng);
                                                    eng.compare(&raw)
                                                };
                                                dispatch_ui(UiEvent::Show(Box::new(res)));
                                            }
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

fn spawn_ui_action_worker(engine: Arc<Mutex<PobEngine>>, action_rx: mpsc::Receiver<UiAction>) {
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
            }
        }
    });
}

fn handle_control_connection(mut stream: UnixStream, engine: Arc<Mutex<PobEngine>>) {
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
            let v = {
                let mut eng = lock_engine(&engine);
                reload_config_and_notify_ui(&mut eng);
                match eng.ensure_guide_loaded(true) {
                    Ok(()) => json!({ "ok": true, "guide": eng.current_guide_progress() }),
                    Err(e) => json!({ "ok": false, "error": e.to_string() }),
                }
            };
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
                let res = {
                    let mut eng = lock_engine(&engine);
                    reload_config_and_notify_ui(&mut eng);
                    eng.compare(item_text)
                };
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

fn spawn_control_socket(engine: Arc<Mutex<PobEngine>>) {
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
            thread::spawn(move || {
                let _guard = SocketConnGuard;
                handle_control_connection(stream, eng);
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
                let mut eng = lock_engine(&engine);
                reload_config_and_notify_ui(&mut eng);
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
    app.connect_activate(move |app| {
        if started.replace(true) {
            return;
        }

        let engine = match PobEngine::new() {
            Ok(e) => Arc::new(Mutex::new(e)),
            Err(err) => {
                eprintln!("Fatal: failed to initialize PoB 2 engine: {err:#}");
                std::process::exit(1);
            }
        };

        let (ui_cfg, sync_cfg, client_log, trade_port) = {
            let eng = lock_engine(&engine);
            (
                eng.config.ui.clone(),
                eng.config.sync.clone(),
                eng.config.resolve_client_log(),
                trade_http::resolve_port(&eng.config),
            )
        };

        let (action_tx, action_rx) = mpsc::channel::<UiAction>();
        let ui = OverlayUi::build(app, &ui_cfg, action_tx);
        OVERLAY_UI.with(|cell| {
            *cell.borrow_mut() = Some(ui);
        });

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
                        start_client_log_watcher(eng_retry, log_path, cooldown_secs, settle_ms);
                        break;
                    }
                });
            }
        }

        spawn_config_watcher(engine.clone());
        spawn_clipboard_watcher(engine.clone());
        spawn_ui_action_worker(engine.clone(), action_rx);
        trade_http::spawn_trade_http_server(engine.clone(), trade_port);
        spawn_control_socket(engine);
    });

    let prog = args.first().map(String::as_str).unwrap_or("poe2-pob-overlay");
    app.run_with_args(&[prog]);
}
