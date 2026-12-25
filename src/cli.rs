use crate::config::{AppConfig, PriceConfig, config_path};
use crate::daemon::{
    GUIDE_FETCH_GEN, clear_guide_fetch_failure, default_price_options,
    reload_config_and_notify_ui, resolve_league_with_hint, spawn_background_guide_fetch,
    spawn_background_guide_fetch_with_item,
};
use crate::pob::PobEngine;
use crate::price::PriceService;
use crate::{
    UiEvent, VERSION, dispatch_ui, game_watch, lock_engine, trade_http, worker_stack_small,
};
use serde_json::{Value, json};
use std::env;
use std::fs;
use std::io::{IsTerminal, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub(crate) fn resolve_cli_price_league(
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

pub(crate) const MAX_TRADE_PATH_URL_LEN: usize = 2048;
pub(crate) const MAX_WIKI_URL_LEN: usize = 1024;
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

pub(crate) fn is_safe_trade_url(url: &str) -> bool {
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
pub(crate) fn is_safe_weighted_trade_url(url: &str) -> bool {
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

pub(crate) fn is_safe_wiki_url(url: &str) -> bool {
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

pub(crate) fn is_safe_open_url(url: &str) -> bool {
    is_safe_trade_url(url) || is_safe_weighted_trade_url(url) || is_safe_wiki_url(url)
}

pub(crate) fn run_sync_unlocked(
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

pub(crate) fn runtime_sock_path() -> PathBuf {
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

pub(crate) fn prepare_sock_dir(sock_path: &Path) -> std::io::Result<()> {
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

pub(crate) fn is_valid_anchor(s: &str) -> bool {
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
pub(crate) fn normalize_pasted_guide_source(raw: &str) -> String {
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

pub(crate) fn read_clipboard_guide_source() -> Result<String, String> {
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

pub(crate) fn handle_ui_set_guide_source(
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
pub(crate) struct DaemonLaunchOpts {
    pub(crate) follow_game: bool,
    pub(crate) always_on: bool,
}

pub(crate) fn parse_daemon_args(args: &[String]) -> Result<Option<DaemonLaunchOpts>, String> {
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

pub(crate) fn handle_cli(args: &[String]) -> Option<i32> {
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

pub(crate) fn open_safe_url_detached(url: &str) {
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
