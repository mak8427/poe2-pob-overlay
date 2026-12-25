//! Event-driven compositor focus & virtual-desktop watcher.
//!
//! Wayland `Layer::Overlay` surfaces float above every application and every workspace by default.
//! This module listens directly to the active desktop compositor's native IPC event stream
//! (**Niri** `$NIRI_SOCKET`, **Hyprland** `.socket2.sock`, **Sway** `$SWAYSOCK`, or X11 fallback)
//! with zero polling CPU on Wayland, notifying the HUD immediately whenever the user switches to
//! another app or virtual desktop so the overlay disappears cleanly.

use serde_json::Value;
use std::collections::HashMap;
use std::env;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, SystemTime};

static FOCUS_WATCH_SHUTDOWN: AtomicBool = AtomicBool::new(false);
static SWAY_CHILD: OnceLock<Mutex<Option<Child>>> = OnceLock::new();

fn sway_child_slot() -> &'static Mutex<Option<Child>> {
    SWAY_CHILD.get_or_init(|| Mutex::new(None))
}

/// Kills and reaps any active `swaymsg -t subscribe` child process spawned by the focus watcher
/// and signals background watcher loops to stop.
#[allow(dead_code)]
pub fn shutdown_focus_watcher() {
    FOCUS_WATCH_SHUTDOWN.store(true, Ordering::Release);
    kill_tracked_sway_child();
}

fn kill_tracked_sway_child() {
    if let Some(slot) = SWAY_CHILD.get()
        && let Some(mut child) = slot.lock().unwrap_or_else(|e| e.into_inner()).take()
    {
        let _ = child.kill();
        let _ = child.wait();
    }
}

struct SwayChildGuard;

impl Drop for SwayChildGuard {
    fn drop(&mut self) {
        kill_tracked_sway_child();
    }
}

#[inline]
fn contains_ascii_ci(haystack: &str, needle: &str) -> bool {
    let hb = haystack.as_bytes();
    let nb = needle.as_bytes();
    if nb.is_empty() {
        return true;
    }
    if hb.len() < nb.len() {
        return false;
    }
    let first_lo = nb[0].to_ascii_lowercase();
    let first_hi = nb[0].to_ascii_uppercase();
    let limit = hb.len() - nb.len();
    let mut i = 0;
    while i <= limit {
        let b = hb[i];
        if (b == first_lo || b == first_hi) && hb[i..i + nb.len()].eq_ignore_ascii_case(nb) {
            return true;
        }
        i += 1;
    }
    false
}

#[inline]
fn eq_u64_decimal(s: &str, val: u64) -> bool {
    s.parse::<u64>().ok() == Some(val)
}

/// Identity of the currently focused application window + virtual desktop / workspace.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FocusContext {
    /// Compositor-assigned unique window handle (Niri numeric ID, Hyprland hex address, Sway/X11 ID).
    pub window_id: String,
    /// Application ID / WM_CLASS (e.g. `"steam_app_2694490"`, `"firefox"`, `"com.t3tools.T3Code"`).
    pub app_id: String,
    /// Window title (e.g. `"Path of Exile 2"`).
    pub title: String,
    /// Active workspace / virtual desktop ID.
    pub workspace_id: String,
}

/// Atomic snapshot of the focused application window AND active workspace / virtual desktop.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FocusSnapshot {
    pub window: Option<FocusContext>,
    pub active_workspace_id: String,
}

impl FocusSnapshot {
    pub fn is_same_workspace_as(&self, owner: &FocusContext) -> bool {
        !owner.workspace_id.is_empty()
            && !self.active_workspace_id.is_empty()
            && owner.workspace_id == self.active_workspace_id
    }
}

impl FocusContext {
    /// Returns true if this context represents our own overlay process (which must never trigger
    /// a self-hide when gaining on-demand keyboard focus on a filter `Entry`).
    pub fn is_self_overlay(&self) -> bool {
        let app = self.app_id.trim();
        let title = self.title.trim();
        contains_ascii_ci(app, "poe2-pob-overlay")
            || app.eq_ignore_ascii_case("dev.poe2.pob.overlay")
            || contains_ascii_ci(app, "pob-compare-overlay")
            || contains_ascii_ci(title, "poe2-pob-overlay")
    }

    /// Returns true if `current` is still on the same application window AND virtual desktop
    /// that originally summoned the overlay (`owner`).
    pub fn matches_owner(owner: &FocusContext, current: Option<&FocusContext>) -> bool {
        let Some(cur) = current else {
            // Switched to an empty workspace / desktop with no focused window -> hide!
            return false;
        };
        if cur.is_self_overlay() {
            return true;
        }
        if !owner.workspace_id.is_empty()
            && !cur.workspace_id.is_empty()
            && owner.workspace_id != cur.workspace_id
        {
            return false;
        }
        if !owner.window_id.is_empty() && !cur.window_id.is_empty() {
            return owner.window_id == cur.window_id;
        }
        if !owner.app_id.is_empty() && !cur.app_id.is_empty() {
            return owner.app_id.eq_ignore_ascii_case(&cur.app_id);
        }
        owner.title == cur.title
    }
}

static CURRENT_FOCUS: OnceLock<Arc<Mutex<FocusSnapshot>>> = OnceLock::new();

fn focus_store() -> &'static Arc<Mutex<FocusSnapshot>> {
    CURRENT_FOCUS.get_or_init(|| Arc::new(Mutex::new(FocusSnapshot::default())))
}

/// Returns the latest known focused window + active workspace snapshot (instant lock, zero IPC).
pub fn current_focus_snapshot() -> FocusSnapshot {
    focus_store()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// Returns the latest known focused window snapshot (instant lock, zero IPC).
pub fn current_focus() -> Option<FocusContext> {
    current_focus_snapshot().window
}

fn update_focus_and_notify<F>(next: FocusSnapshot, on_change: &F)
where
    F: Fn(FocusSnapshot),
{
    let changed = {
        let mut guard = focus_store().lock().unwrap_or_else(|e| e.into_inner());
        if *guard == next {
            false
        } else {
            *guard = next.clone();
            true
        }
    };
    if changed {
        on_change(next);
    }
}

/// Spawns a single lightweight background thread watching compositor focus & workspace changes.
/// Calls `on_change(FocusSnapshot)` immediately whenever focus moves to another window,
/// another virtual desktop, or an empty workspace.
pub fn start_focus_watcher<F>(on_change: F)
where
    F: Fn(FocusSnapshot) + Send + Sync + 'static,
{
    FOCUS_WATCH_SHUTDOWN.store(false, Ordering::Release);
    let _ = thread::Builder::new()
        .name("focus-watch".into())
        .stack_size(if cfg!(debug_assertions) {
            512 * 1024
        } else {
            256 * 1024
        })
        .spawn(move || {
            // 1. Env-first compositor detection: active compositor env vars win over scanning
            //    `$XDG_RUNTIME_DIR` (preventing stale Niri sockets from hijacking Hyprland/Sway).
            if let Some(sock) = discover_niri_socket_from_env() {
                run_niri_loop(sock, &on_change);
                return;
            }
            if let Some(sock) = discover_hyprland_socket2() {
                run_hyprland_loop(sock, &on_change);
                return;
            }
            if discover_sway_socket().is_some() {
                run_sway_loop(&on_change);
                return;
            }
            // 2. Fallback: scan `$XDG_RUNTIME_DIR` for live `niri.*.sock` (e.g. systemd user
            //    service launched before `$NIRI_SOCKET` was imported into the environment).
            if let Some(sock) = discover_niri_socket_from_runtime_dir() {
                run_niri_loop(sock, &on_change);
                return;
            }
            // 3. X11 fallback when no Wayland compositor socket matched.
            if env::var("DISPLAY")
                .ok()
                .is_some_and(|s| !s.trim().is_empty())
                && env::var("WAYLAND_DISPLAY")
                    .ok()
                    .is_none_or(|s| s.trim().is_empty())
            {
                run_x11_poll_loop(&on_change);
            }
        });
}

// ── Niri native Unix socket EventStream ──────────────────────────────────────

fn discover_niri_socket_from_env() -> Option<PathBuf> {
    let raw = env::var("NIRI_SOCKET").ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let p = PathBuf::from(trimmed);
    UnixStream::connect(&p).is_ok().then_some(p)
}

fn sort_niri_socket_candidates(
    candidates: &mut [(PathBuf, Option<SystemTime>)],
    wayland_display: Option<&str>,
) {
    let display_prefix = wayland_display
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|d| format!("niri.{d}."));
    candidates.sort_by(|(pa, ma), (pb, mb)| {
        let a_matches = display_prefix.as_deref().is_some_and(|pref| {
            pa.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|name| name.starts_with(pref))
        });
        let b_matches = display_prefix.as_deref().is_some_and(|pref| {
            pb.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|name| name.starts_with(pref))
        });
        b_matches
            .cmp(&a_matches)
            .then_with(|| mb.cmp(ma))
            .then_with(|| pa.cmp(pb))
    });
}

fn discover_niri_socket_from_runtime_dir() -> Option<PathBuf> {
    let xdg = env::var("XDG_RUNTIME_DIR").ok()?;
    let xdg = xdg.trim();
    if xdg.is_empty() {
        return None;
    }
    let entries = std::fs::read_dir(xdg).ok()?;
    let mut candidates: Vec<(PathBuf, Option<SystemTime>)> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let s = name.to_string_lossy();
        if s.starts_with("niri.") && s.ends_with(".sock") {
            let path = entry.path();
            let mtime = entry.metadata().and_then(|m| m.modified()).ok();
            candidates.push((path, mtime));
        }
    }
    if candidates.is_empty() {
        return None;
    }
    let wayland_display = env::var("WAYLAND_DISPLAY").ok();
    sort_niri_socket_candidates(&mut candidates, wayland_display.as_deref());
    candidates
        .into_iter()
        .map(|(path, _)| path)
        .find(|path| UnixStream::connect(path).is_ok())
}

fn discover_niri_socket() -> Option<PathBuf> {
    discover_niri_socket_from_env().or_else(discover_niri_socket_from_runtime_dir)
}

#[derive(Default)]
struct NiriState {
    windows: HashMap<u64, FocusContext>,
    focused_window_id: Option<u64>,
    active_workspace_id: Option<u64>,
    has_windows_snapshot: bool,
}

/// Fast top-level JSON key filter for Niri `EventStream` lines.
///
/// Niri emits high-frequency events like `WindowLayoutsChanged` (60–144 Hz during scrolling/resize),
/// `KeyboardLayoutsChanged`, and `OverviewOpenedOrClosed` that `NiriState` ignores. Checking the
/// first JSON object key before `serde_json::from_str` skips 100% of irrelevant traffic with
/// zero JSON parsing and zero heap allocations.
fn niri_line_is_relevant(trimmed: &str) -> bool {
    let bytes = trimmed.as_bytes();
    let mut i = 0;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if i >= bytes.len() || bytes[i] != b'{' {
        return false;
    }
    i += 1;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if i >= bytes.len() || bytes[i] != b'"' {
        return false;
    }
    let key_start = i + 1;
    let Some(rel_end) = bytes[key_start..].iter().position(|&b| b == b'"') else {
        return false;
    };
    let key = &trimmed[key_start..key_start + rel_end];
    matches!(
        key,
        "WindowsChanged"
            | "WorkspacesChanged"
            | "WorkspaceActivated"
            | "WindowFocusChanged"
            | "WindowOpenedOrChanged"
            | "WindowClosed"
    )
}

impl NiriState {
    fn apply_line(&mut self, line: &str) -> bool {
        let trimmed = line.trim();
        if !niri_line_is_relevant(trimmed) {
            return false;
        }
        serde_json::from_str::<Value>(trimmed).is_ok_and(|val| self.apply_event(&val))
    }

    fn parse_window(v: &Value) -> Option<(u64, FocusContext, bool)> {
        let id = v.get("id")?.as_u64()?;
        let app_id = v
            .get("app_id")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();
        let title = v
            .get("title")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();
        let ws_id = v
            .get("workspace_id")
            .and_then(|x| x.as_u64())
            .map(|w| w.to_string())
            .unwrap_or_default();
        let is_focused = v
            .get("is_focused")
            .and_then(|x| x.as_bool())
            .unwrap_or(false);
        Some((
            id,
            FocusContext {
                window_id: id.to_string(),
                app_id,
                title,
                workspace_id: ws_id,
            },
            is_focused,
        ))
    }

    fn apply_event(&mut self, ev: &Value) -> bool {
        let Some(obj) = ev.as_object() else {
            return false;
        };
        if let Some(wc) = obj.get("WindowsChanged")
            && let Some(arr) = wc.get("windows").and_then(|w| w.as_array())
        {
            self.windows.clear();
            self.focused_window_id = None;
            self.has_windows_snapshot = true;
            for item in arr {
                if let Some((id, ctx, focused)) = Self::parse_window(item) {
                    if focused {
                        self.focused_window_id = Some(id);
                        if let Ok(ws) = ctx.workspace_id.parse::<u64>() {
                            self.active_workspace_id = Some(ws);
                        }
                    }
                    self.windows.insert(id, ctx);
                }
            }
            return true;
        }
        if let Some(wsc) = obj.get("WorkspacesChanged")
            && let Some(arr) = wsc.get("workspaces").and_then(|w| w.as_array())
        {
            for ws in arr {
                if ws.get("is_focused").and_then(|x| x.as_bool()).unwrap_or(false)
                    && let Some(id) = ws.get("id").and_then(|x| x.as_u64())
                {
                    self.active_workspace_id = Some(id);
                    if let Some(fid) = self.focused_window_id
                        && let Some(w) = self.windows.get(&fid)
                        && !w.workspace_id.is_empty()
                        && !eq_u64_decimal(&w.workspace_id, id)
                    {
                        self.focused_window_id = None;
                    }
                }
            }
            // Wait until the initial `WindowsChanged` snapshot arrives on a fresh connection
            // so reconnects never emit a transient `window: None` that hides a visible HUD.
            return self.has_windows_snapshot;
        }
        if let Some(wa) = obj.get("WorkspaceActivated") {
            let focused = wa.get("focused").and_then(|x| x.as_bool()).unwrap_or(false);
            if focused && let Some(id) = wa.get("id").and_then(|x| x.as_u64()) {
                self.active_workspace_id = Some(id);
                // If the previously focused window belongs to a different workspace, clear focus
                // immediately so switching to an empty workspace hides the overlay at once.
                if let Some(fid) = self.focused_window_id
                    && let Some(w) = self.windows.get(&fid)
                    && !w.workspace_id.is_empty()
                    && !eq_u64_decimal(&w.workspace_id, id)
                {
                    self.focused_window_id = None;
                }
                return self.has_windows_snapshot;
            }
            return false;
        }
        if let Some(wfc) = obj.get("WindowFocusChanged") {
            self.focused_window_id = wfc.get("id").and_then(|x| x.as_u64());
            if let Some(fid) = self.focused_window_id
                && let Some(w) = self.windows.get(&fid)
                && let Ok(ws) = w.workspace_id.parse::<u64>()
            {
                self.active_workspace_id = Some(ws);
            }
            return self.has_windows_snapshot;
        }
        if let Some(woc) = obj.get("WindowOpenedOrChanged")
            && let Some(win) = woc.get("window")
            && let Some((id, ctx, focused)) = Self::parse_window(win)
        {
            if focused {
                self.focused_window_id = Some(id);
                if let Ok(ws) = ctx.workspace_id.parse::<u64>() {
                    self.active_workspace_id = Some(ws);
                }
            }
            self.windows.insert(id, ctx);
            return self.has_windows_snapshot;
        }
        if let Some(wc) = obj.get("WindowClosed")
            && let Some(id) = wc.get("id").and_then(|x| x.as_u64())
        {
            self.windows.remove(&id);
            if self.focused_window_id == Some(id) {
                self.focused_window_id = None;
            }
            return self.has_windows_snapshot;
        }
        false
    }

    fn snapshot(&self) -> FocusSnapshot {
        let window = self.focused_window_id.and_then(|fid| {
            let mut ctx = self.windows.get(&fid)?.clone();
            if ctx.workspace_id.is_empty()
                && let Some(ws) = self.active_workspace_id
            {
                ctx.workspace_id = ws.to_string();
            }
            Some(ctx)
        });
        let active_workspace_id = window
            .as_ref()
            .map(|w| w.workspace_id.clone())
            .filter(|s| !s.is_empty())
            .or_else(|| self.active_workspace_id.map(|ws| ws.to_string()))
            .unwrap_or_default();
        FocusSnapshot {
            window,
            active_workspace_id,
        }
    }
}

fn run_niri_loop<F>(initial_sock: PathBuf, on_change: &F)
where
    F: Fn(FocusSnapshot),
{
    let mut sock_path = initial_sock;
    loop {
        if let Ok(mut stream) = UnixStream::connect(&sock_path)
            && stream.write_all(b"\"EventStream\"\n").is_ok()
        {
            let mut reader = BufReader::new(stream);
            let mut state = NiriState::default();
            let mut line = String::with_capacity(512);
            while let Ok(n) = reader.read_line(&mut line) {
                if n == 0 {
                    break;
                }
                if state.apply_line(&line) {
                    update_focus_and_notify(state.snapshot(), on_change);
                }
                line.clear();
                if line.capacity() > 16_384 {
                    line.shrink_to(1024);
                }
            }
        }
        thread::sleep(Duration::from_secs(2));
        if let Some(fresh) = discover_niri_socket() {
            sock_path = fresh;
        }
    }
}

// ── Hyprland native Unix socket2 ─────────────────────────────────────────────

fn discover_hyprland_socket2() -> Option<PathBuf> {
    let sig = env::var("HYPRLAND_INSTANCE_SIGNATURE").ok()?;
    let sig = sig.trim();
    if sig.is_empty() {
        return None;
    }
    if let Ok(xdg) = env::var("XDG_RUNTIME_DIR") {
        let xdg = xdg.trim();
        if !xdg.is_empty() {
            let p = PathBuf::from(xdg)
                .join("hypr")
                .join(sig)
                .join(".socket2.sock");
            if p.exists() && UnixStream::connect(&p).is_ok() {
                return Some(p);
            }
        }
    }
    let tmp = PathBuf::from("/tmp/hypr").join(sig).join(".socket2.sock");
    (tmp.exists() && UnixStream::connect(&tmp).is_ok()).then_some(tmp)
}

fn normalize_hypr_address_into(raw: &str, dst: &mut String) {
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    dst.clear();
    if !stripped.is_empty() && !stripped.bytes().all(|b| b == b'0') {
        dst.push_str(stripped);
    }
}

#[derive(Default)]
struct HyprState {
    window_id: String,
    app_id: String,
    title: String,
    workspace_id: String,
}

impl HyprState {
    fn apply_line(&mut self, line: &str) -> bool {
        let Some((ev, payload)) = line.trim().split_once(">>") else {
            return false;
        };
        match ev {
            "activewindow" => {
                let (class, title) = payload.split_once(',').unwrap_or((payload, ""));
                let class = class.trim();
                let title = title.trim();
                self.app_id.clear();
                self.app_id.push_str(class);
                self.title.clear();
                self.title.push_str(title);
                if self.app_id.is_empty() && self.title.is_empty() {
                    self.window_id.clear();
                }
                true
            }
            "activewindowv2" => {
                normalize_hypr_address_into(payload, &mut self.window_id);
                if self.window_id.is_empty() {
                    self.app_id.clear();
                    self.title.clear();
                }
                true
            }
            "workspacev2" => {
                // Payload format: `WORKSPACEID,WORKSPACENAME` -> use numeric ID matching
                // `hyprctl activeworkspace -j` (ignore legacy `workspace` which sends NAME).
                let ws_id = payload.split(',').next().unwrap_or("").trim();
                if !ws_id.is_empty() && ws_id.parse::<i64>().is_ok() {
                    self.workspace_id.clear();
                    self.workspace_id.push_str(ws_id);
                    return true;
                }
                false
            }
            "focusedmonv2" => {
                // Payload format: `MONNAME,WORKSPACEID`
                if let Some((_, ws_raw)) = payload.rsplit_once(',') {
                    let ws_id = ws_raw.trim();
                    if !ws_id.is_empty() && ws_id.parse::<i64>().is_ok() {
                        self.workspace_id.clear();
                        self.workspace_id.push_str(ws_id);
                        return true;
                    }
                }
                false
            }
            _ => false,
        }
    }

    fn matches_snapshot(&self, snap: &FocusSnapshot) -> bool {
        if snap.active_workspace_id != self.workspace_id {
            return false;
        }
        let has_win =
            !self.window_id.is_empty() || !self.app_id.is_empty() || !self.title.is_empty();
        match (&snap.window, has_win) {
            (None, false) => true,
            (Some(w), true) => {
                w.window_id == self.window_id
                    && w.app_id == self.app_id
                    && w.title == self.title
                    && w.workspace_id == self.workspace_id
            }
            _ => false,
        }
    }

    fn snapshot(&self) -> FocusSnapshot {
        let window =
            if self.window_id.is_empty() && self.app_id.is_empty() && self.title.is_empty() {
                None
            } else {
                Some(FocusContext {
                    window_id: self.window_id.clone(),
                    app_id: self.app_id.clone(),
                    title: self.title.clone(),
                    workspace_id: self.workspace_id.clone(),
                })
            };
        FocusSnapshot {
            window,
            active_workspace_id: self.workspace_id.clone(),
        }
    }
}

/// Sends a single Hyprland JSON IPC command (e.g. `b"j/activewindow"`) over `.socket.sock`
/// without spawning a `hyprctl` subprocess.
fn query_hyprland_ipc_json(sock1: &Path, cmd: &[u8]) -> Option<Value> {
    let mut stream = UnixStream::connect(sock1).ok()?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
    stream.write_all(cmd).ok()?;
    let mut buf = Vec::with_capacity(512);
    stream.read_to_end(&mut buf).ok()?;
    serde_json::from_slice(&buf).ok()
}

fn query_hyprctl_json(subcmd: &str) -> Option<Value> {
    let out = Command::new("hyprctl")
        .args([subcmd, "-j"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    serde_json::from_slice(&out.stdout).ok()
}

fn seed_hyprland_state(state: &mut HyprState, sock2: &Path) {
    let sock1 = sock2.with_file_name(".socket.sock");
    let active_win = query_hyprland_ipc_json(&sock1, b"j/activewindow")
        .or_else(|| query_hyprctl_json("activewindow"));
    if let Some(v) = active_win {
        if let Some(addr) = v.get("address").and_then(|x| x.as_str()) {
            normalize_hypr_address_into(addr, &mut state.window_id);
        }
        if !state.window_id.is_empty() {
            if let Some(c) = v.get("class").and_then(|x| x.as_str()) {
                state.app_id.clear();
                state.app_id.push_str(c);
            }
            if let Some(t) = v.get("title").and_then(|x| x.as_str()) {
                state.title.clear();
                state.title.push_str(t);
            }
        }
        if let Some(ws) = v
            .get("workspace")
            .and_then(|w| w.get("id"))
            .and_then(|x| x.as_i64())
        {
            state.workspace_id = ws.to_string();
        }
    }
    if state.workspace_id.is_empty()
        && let Some(v) = query_hyprland_ipc_json(&sock1, b"j/activeworkspace")
            .or_else(|| query_hyprctl_json("activeworkspace"))
        && let Some(ws) = v.get("id").and_then(|x| x.as_i64())
    {
        state.workspace_id = ws.to_string();
    }
}

fn update_focus_from_hypr<F>(state: &HyprState, on_change: &F)
where
    F: Fn(FocusSnapshot),
{
    let next_to_emit = {
        let mut guard = focus_store().lock().unwrap_or_else(|e| e.into_inner());
        if state.matches_snapshot(&guard) {
            None
        } else {
            let snap = state.snapshot();
            *guard = snap.clone();
            Some(snap)
        }
    };
    if let Some(snap) = next_to_emit {
        on_change(snap);
    }
}

fn read_hyprland_stream<R, F>(mut reader: R, state: &mut HyprState, on_change: &F)
where
    R: BufRead,
    F: Fn(FocusSnapshot),
{
    let mut raw_buf = Vec::with_capacity(256);
    while !FOCUS_WATCH_SHUTDOWN.load(Ordering::Acquire) {
        raw_buf.clear();
        match reader.read_until(b'\n', &mut raw_buf) {
            Ok(0) => break,
            Ok(_) => {
                let line = String::from_utf8_lossy(&raw_buf);
                if state.apply_line(&line) {
                    update_focus_from_hypr(state, on_change);
                }
                if raw_buf.capacity() > 8192 {
                    raw_buf.shrink_to(512);
                }
            }
            Err(_) => break,
        }
    }
}

fn run_hyprland_loop<F>(sock: PathBuf, on_change: &F)
where
    F: Fn(FocusSnapshot),
{
    while !FOCUS_WATCH_SHUTDOWN.load(Ordering::Acquire) {
        let mut state = HyprState::default();
        seed_hyprland_state(&mut state, &sock);
        update_focus_from_hypr(&state, on_change);

        if let Ok(stream) = UnixStream::connect(&sock) {
            let reader = BufReader::new(stream);
            read_hyprland_stream(reader, &mut state, on_change);
        }
        if FOCUS_WATCH_SHUTDOWN.load(Ordering::Acquire) {
            break;
        }
        thread::sleep(Duration::from_secs(2));
    }
}

// ── Sway subscribe loop ──────────────────────────────────────────────────────

fn discover_sway_socket() -> Option<PathBuf> {
    let raw = env::var("SWAYSOCK").ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let p = PathBuf::from(trimmed);
    (p.exists() && UnixStream::connect(&p).is_ok()).then_some(p)
}

fn query_sway_snapshot() -> Option<FocusSnapshot> {
    let out = Command::new("swaymsg")
        .args(["-t", "get_tree"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let root: Value = serde_json::from_slice(&out.stdout).ok()?;
    Some(extract_sway_snapshot(&root))
}

fn extract_sway_snapshot(root: &Value) -> FocusSnapshot {
    let window = find_sway_focused(root, "");
    let active_workspace_id = window
        .as_ref()
        .map(|w| w.workspace_id.clone())
        .filter(|s| !s.is_empty())
        .or_else(|| find_sway_focused_workspace(root))
        .unwrap_or_default();
    FocusSnapshot {
        window,
        active_workspace_id,
    }
}

fn find_sway_focused_workspace(node: &Value) -> Option<String> {
    if node.get("type").and_then(|t| t.as_str()) == Some("workspace")
        && node.get("focused").and_then(|f| f.as_bool()).unwrap_or(false)
        && let Some(name) = node.get("name").and_then(|n| n.as_str())
        && !name.is_empty()
    {
        return Some(name.to_string());
    }
    for key in ["nodes", "floating_nodes"] {
        if let Some(arr) = node.get(key).and_then(|a| a.as_array()) {
            for child in arr {
                if let Some(found) = find_sway_focused_workspace(child) {
                    return Some(found);
                }
            }
        }
    }
    if node.get("type").and_then(|t| t.as_str()) == Some("output")
        && node.get("focused").and_then(|f| f.as_bool()).unwrap_or(false)
        && let Some(cur) = node.get("current_workspace").and_then(|n| n.as_str())
        && !cur.is_empty()
    {
        return Some(cur.to_string());
    }
    None
}

fn find_sway_focused(node: &Value, current_ws: &str) -> Option<FocusContext> {
    let ws = if node.get("type").and_then(|t| t.as_str()) == Some("workspace") {
        node.get("name")
            .and_then(|n| n.as_str())
            .unwrap_or(current_ws)
    } else {
        current_ws
    };
    if node.get("focused").and_then(|f| f.as_bool()).unwrap_or(false)
        && matches!(
            node.get("type").and_then(|t| t.as_str()),
            Some("con" | "floating_con")
        )
    {
        let id = node
            .get("id")
            .and_then(|i| i.as_i64())
            .map(|i| i.to_string())
            .unwrap_or_default();
        let app_id = node
            .get("app_id")
            .and_then(|s| s.as_str())
            .or_else(|| {
                node.get("window_properties")
                    .and_then(|wp| wp.get("class"))
                    .and_then(|c| c.as_str())
            })
            .unwrap_or("")
            .to_string();
        let title = node
            .get("name")
            .and_then(|s| s.as_str())
            .unwrap_or("")
            .to_string();
        return Some(FocusContext {
            window_id: id,
            app_id,
            title,
            workspace_id: ws.to_string(),
        });
    }
    for key in ["nodes", "floating_nodes"] {
        if let Some(arr) = node.get(key).and_then(|a| a.as_array()) {
            for child in arr {
                if let Some(found) = find_sway_focused(child, ws) {
                    return Some(found);
                }
            }
        }
    }
    None
}

fn run_sway_loop<F>(on_change: &F)
where
    F: Fn(FocusSnapshot),
{
    while !FOCUS_WATCH_SHUTDOWN.load(Ordering::Acquire) {
        if let Some(snap) = query_sway_snapshot() {
            update_focus_and_notify(snap, on_change);
        }
        let child = Command::new("swaymsg")
            .args(["-t", "subscribe", "-m", r#"["window","workspace"]"#])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        if let Ok(mut proc) = child {
            let stdout = proc.stdout.take();
            // Track child before blocking on stdout so `shutdown_focus_watcher()` or drop
            // immediately kills & reaps `swaymsg`.
            kill_tracked_sway_child();
            {
                let mut slot = sway_child_slot().lock().unwrap_or_else(|e| e.into_inner());
                *slot = Some(proc);
            }
            let _guard = SwayChildGuard;
            if let Some(stdout) = stdout {
                let mut reader = BufReader::new(stdout);
                let mut raw_buf = Vec::with_capacity(256);
                while !FOCUS_WATCH_SHUTDOWN.load(Ordering::Acquire) {
                    raw_buf.clear();
                    match reader.read_until(b'\n', &mut raw_buf) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {
                            if let Some(snap) = query_sway_snapshot() {
                                update_focus_and_notify(snap, on_change);
                            }
                            if raw_buf.capacity() > 8192 {
                                raw_buf.shrink_to(512);
                            }
                        }
                    }
                }
            }
        }
        if FOCUS_WATCH_SHUTDOWN.load(Ordering::Acquire) {
            break;
        }
        thread::sleep(Duration::from_secs(2));
    }
}

// ── X11 fallback poll loop ───────────────────────────────────────────────────

fn query_x11_window_app_id(wid: &str, own_pid: u32) -> String {
    let pid_matches_self = Command::new("xdotool")
        .args(["getwindowpid", wid])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse::<u32>().ok())
        .is_some_and(|pid| pid == own_pid);
    if pid_matches_self {
        return "poe2-pob-overlay".to_string();
    }
    Command::new("xdotool")
        .args(["getwindowclassname", wid])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

fn run_x11_poll_loop<F>(on_change: &F)
where
    F: Fn(FocusSnapshot),
{
    let own_pid = std::process::id();
    let mut cached_wid = String::new();
    let mut cached_app_id = String::new();
    loop {
        let ws = Command::new("xdotool")
            .args(["get_desktop"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_default();

        let window = Command::new("xdotool")
            .args(["getactivewindow"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|id| !id.is_empty())
            .map(|id| {
                // Avoid re-spawning getwindowpid + getwindowclassname every 350 ms when focus
                // remains on the same X11 window ID.
                let app_id = if id == cached_wid {
                    cached_app_id.clone()
                } else {
                    let fresh = query_x11_window_app_id(&id, own_pid);
                    cached_wid.clear();
                    cached_wid.push_str(&id);
                    cached_app_id.clear();
                    cached_app_id.push_str(&fresh);
                    fresh
                };
                FocusContext {
                    window_id: id,
                    app_id,
                    title: String::new(),
                    workspace_id: ws.clone(),
                }
            });
        if window.is_none() {
            cached_wid.clear();
            cached_app_id.clear();
        }

        update_focus_and_notify(
            FocusSnapshot {
                window,
                active_workspace_id: ws,
            },
            on_change,
        );
        thread::sleep(Duration::from_millis(350));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::UNIX_EPOCH;

    #[test]
    fn niri_event_stream_tracks_app_and_workspace_switches() {
        let mut st = NiriState::default();
        assert!(st.apply_event(&json!({
            "WindowsChanged": {
                "windows": [
                    {"id": 8, "title": "Path of Exile 2", "app_id": "steam_app_2694490", "workspace_id": 2, "is_focused": true},
                    {"id": 7, "title": "Firefox", "app_id": "firefox", "workspace_id": 2, "is_focused": false}
                ]
            }
        })));
        let snap = st.snapshot();
        let poe = snap.window.clone().expect("poe focused");
        assert_eq!(poe.window_id, "8");
        assert_eq!(poe.app_id, "steam_app_2694490");
        assert_eq!(poe.workspace_id, "2");
        assert_eq!(snap.active_workspace_id, "2");

        // Switching to Firefox on the same workspace does NOT match owner PoE 2!
        assert!(st.apply_event(&json!({"WindowFocusChanged": {"id": 7}})));
        let ff = st.snapshot().window.expect("firefox focused");
        assert!(!FocusContext::matches_owner(&poe, Some(&ff)));

        // Switching back to PoE 2 matches owner again!
        assert!(st.apply_event(&json!({"WindowFocusChanged": {"id": 8}})));
        assert!(FocusContext::matches_owner(&poe, st.snapshot().window.as_ref()));

        // Switching to an empty virtual desktop clears focused window & changes active workspace!
        assert!(st.apply_event(&json!({"WorkspaceActivated": {"id": 4, "focused": true}})));
        let empty_ws = st.snapshot();
        assert!(empty_ws.window.is_none());
        assert_eq!(empty_ws.active_workspace_id, "4");
        assert!(!empty_ws.is_same_workspace_as(&poe));
        assert!(!FocusContext::matches_owner(&poe, empty_ws.window.as_ref()));
    }

    #[test]
    fn niri_reconnect_waits_for_windows_snapshot_and_preserves_workspace_on_overlay_focus() {
        let mut st = NiriState::default();

        // WorkspacesChanged before initial WindowsChanged must NOT emit a transient None!
        assert!(!st.apply_event(&json!({
            "WorkspacesChanged": {
                "workspaces": [
                    {"id": 1, "is_focused": false},
                    {"id": 2, "is_focused": true}
                ]
            }
        })));

        // Initial WindowsChanged completes snapshot and emits focused window + workspace.
        assert!(st.apply_event(&json!({
            "WindowsChanged": {
                "windows": [
                    {"id": 42, "title": "Path of Exile 2", "app_id": "steam_app_2694490", "workspace_id": 2, "is_focused": true}
                ]
            }
        })));
        let initial = st.snapshot();
        let poe = initial.window.clone().expect("poe window");
        assert_eq!(initial.active_workspace_id, "2");
        assert!(initial.is_same_workspace_as(&poe));

        // On Niri, giving KeyboardMode::OnDemand focus to our Layer::Overlay HUD emits
        // WindowFocusChanged { id: null } on the SAME workspace -> preserves active_workspace_id!
        assert!(st.apply_event(&json!({"WindowFocusChanged": {"id": null}})));
        let overlay_focus = st.snapshot();
        assert!(overlay_focus.window.is_none());
        assert_eq!(overlay_focus.active_workspace_id, "2");
        assert!(overlay_focus.is_same_workspace_as(&poe));

        // Activating another workspace changes active_workspace_id so HUD hides immediately!
        assert!(st.apply_event(&json!({"WorkspaceActivated": {"id": 5, "focused": true}})));
        let other_ws = st.snapshot();
        assert!(other_ws.window.is_none());
        assert_eq!(other_ws.active_workspace_id, "5");
        assert!(!other_ws.is_same_workspace_as(&poe));
    }

    #[test]
    fn hyprland_socket2_handles_workspacev2_focusedmonv2_and_zero_hex_addresses() {
        let mut st = HyprState::default();

        // Legacy `workspace` passes workspace NAME rather than numeric ID -> must be ignored!
        assert!(!st.apply_line("workspace>>main"));
        assert!(st.snapshot().active_workspace_id.is_empty());

        // `workspacev2` parses numeric ID before `,`
        assert!(st.apply_line("workspacev2>>2,main"));
        assert_eq!(st.snapshot().active_workspace_id, "2");

        // `activewindowv2` strips `0x` / `0X` prefix cleanly
        assert!(st.apply_line("activewindowv2>>0x55a"));
        assert!(st.apply_line("activewindow>>steam_app_2694490,Path of Exile 2"));
        let snap = st.snapshot();
        let poe = snap.window.clone().expect("poe");
        assert_eq!(poe.window_id, "55a");
        assert_eq!(poe.workspace_id, "2");
        assert_eq!(snap.active_workspace_id, "2");
        assert!(snap.is_same_workspace_as(&poe));

        // `activewindowv2>>0x0` clears window while retaining active_workspace_id = "2"
        assert!(st.apply_line("activewindowv2>>0x0"));
        let cleared = st.snapshot();
        assert!(cleared.window.is_none());
        assert_eq!(cleared.active_workspace_id, "2");
        assert!(cleared.is_same_workspace_as(&poe));

        // `focusedmonv2>>DP-1,4` updates active_workspace_id to "4"
        assert!(st.apply_line("focusedmonv2>>DP-1,4"));
        let other_mon = st.snapshot();
        assert!(other_mon.window.is_none());
        assert_eq!(other_mon.active_workspace_id, "4");
        assert!(!other_mon.is_same_workspace_as(&poe));

        // Returning to workspace 2 with same window matches owner; self overlay never hides
        assert!(st.apply_line("workspacev2>>2,main"));
        assert!(st.apply_line("activewindowv2>>0X55a"));
        assert!(st.apply_line("activewindow>>steam_app_2694490,Path of Exile 2"));
        assert!(FocusContext::matches_owner(&poe, st.snapshot().window.as_ref()));

        let self_ctx = FocusContext {
            window_id: "999".into(),
            app_id: "dev.poe2.pob.overlay".into(),
            title: String::new(),
            workspace_id: "2".into(),
        };
        assert!(FocusContext::matches_owner(&poe, Some(&self_ctx)));
    }

    #[test]
    fn niri_socket_candidates_prefer_matching_wayland_display_then_newest_mtime() {
        let t_old = UNIX_EPOCH + Duration::from_secs(100);
        let t_mid = UNIX_EPOCH + Duration::from_secs(200);
        let t_new = UNIX_EPOCH + Duration::from_secs(300);

        let mut cands = vec![
            (PathBuf::from("/run/user/1000/niri.wayland-2.999.sock"), Some(t_new)),
            (PathBuf::from("/run/user/1000/niri.wayland-1.100.sock"), Some(t_old)),
            (PathBuf::from("/run/user/1000/niri.wayland-1.200.sock"), Some(t_mid)),
        ];
        sort_niri_socket_candidates(&mut cands, Some("wayland-1"));
        assert_eq!(
            cands[0].0,
            PathBuf::from("/run/user/1000/niri.wayland-1.200.sock")
        );
        assert_eq!(
            cands[1].0,
            PathBuf::from("/run/user/1000/niri.wayland-1.100.sock")
        );
        assert_eq!(
            cands[2].0,
            PathBuf::from("/run/user/1000/niri.wayland-2.999.sock")
        );
    }

    #[test]
    fn niri_fast_filter_skips_high_freq_irrelevant_events_and_accepts_all_handled_events() {
        for relevant in [
            r#"{"WindowsChanged":{"windows":[]}}"#,
            r#" { "WorkspacesChanged" : {"workspaces":[]} }"#,
            r#"{"WorkspaceActivated":{"id":2,"focused":true}}"#,
            r#"{"WindowFocusChanged":{"id":8}}"#,
            r#"{"WindowOpenedOrChanged":{"window":{}}}"#,
            r#"{"WindowClosed":{"id":8}}"#,
        ] {
            assert!(niri_line_is_relevant(relevant), "should accept {relevant}");
        }
        for ignored in [
            r#"{"WindowLayoutsChanged":{"changes":[]}}"#,
            r#"{"KeyboardLayoutsChanged":{"keyboard_layouts":{}}}"#,
            r#"{"OverviewOpenedOrClosed":{"is_open":false}}"#,
            r#"{"ConfigLoaded":{"failed":false}}"#,
            "",
            "not json",
        ] {
            assert!(!niri_line_is_relevant(ignored), "should skip {ignored}");
        }

        let mut st = NiriState::default();
        assert!(st.apply_line(
            r#"{"WindowsChanged":{"windows":[{"id":8,"title":"Path of Exile 2","app_id":"steam_app_2694490","workspace_id":2,"is_focused":true}]}}"#
        ));
        assert!(!st.apply_line(r#"{"WindowLayoutsChanged":{"changes":[]}}"#));
        assert_eq!(st.snapshot().window.as_ref().map(|w| w.window_id.as_str()), Some("8"));
    }

    #[test]
    fn hyprland_ipc_socket_seeds_state_without_spawning_hyprctl() {
        use std::os::unix::net::UnixListener;

        let dir = env::temp_dir().join(format!("poe2_hypr_ipc_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let sock1 = dir.join(".socket.sock");
        let sock2 = dir.join(".socket2.sock");
        let listener = UnixListener::bind(&sock1).unwrap();

        let srv = thread::spawn(move || {
            if let Ok((mut conn, _)) = listener.accept() {
                let mut req = [0u8; 64];
                let n = conn.read(&mut req).unwrap_or(0);
                if &req[..n] == b"j/activewindow" {
                    let _ = conn.write_all(
                        br#"{"address":"0x55a8f","class":"steam_app_2694490","title":"Path of Exile 2","workspace":{"id":3,"name":"3"}}"#,
                    );
                }
            }
        });

        let mut state = HyprState::default();
        seed_hyprland_state(&mut state, &sock2);
        let _ = srv.join();
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(state.window_id, "55a8f");
        assert_eq!(state.app_id, "steam_app_2694490");
        assert_eq!(state.title, "Path of Exile 2");
        assert_eq!(state.workspace_id, "3");
        assert!(state.matches_snapshot(&state.snapshot()));
    }

    #[test]
    fn hyprland_stream_survives_non_utf8_window_title_and_continues_processing_events() {
        FOCUS_WATCH_SHUTDOWN.store(false, Ordering::Release);
        let mut raw_stream = Vec::new();
        raw_stream.extend_from_slice(b"workspacev2>>2,main\n");
        raw_stream.extend_from_slice(b"activewindowv2>>0x111\n");
        raw_stream.extend_from_slice(b"activewindow>>steam_app_2694490,Path of \xff\xfe Exile 2\n");
        raw_stream.extend_from_slice(b"activewindowv2>>0x222\n");
        raw_stream.extend_from_slice(b"activewindow>>firefox,Mozilla Firefox\n");

        let mut state = HyprState::default();
        let emitted = std::cell::RefCell::new(Vec::new());
        read_hyprland_stream(std::io::Cursor::new(raw_stream), &mut state, &|snap| {
            emitted.borrow_mut().push(snap);
        });

        // Stream MUST NOT terminate on invalid UTF-8; it must reach the subsequent firefox event!
        assert_eq!(state.window_id, "222");
        assert_eq!(state.app_id, "firefox");
        assert_eq!(state.title, "Mozilla Firefox");
        assert_eq!(state.workspace_id, "2");
        let events = emitted.borrow();
        assert!(
            events
                .iter()
                .any(|s| s.window.as_ref().is_some_and(|w| w.app_id == "steam_app_2694490" && w.title.contains('\u{FFFD}'))),
            "non-UTF-8 title should be lossy-decoded instead of aborting stream"
        );
        assert!(
            events
                .last()
                .and_then(|s| s.window.as_ref())
                .is_some_and(|w| w.app_id == "firefox"),
            "subsequent event after non-UTF-8 title must be processed"
        );
    }
}
