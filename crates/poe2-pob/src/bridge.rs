use super::scoring::render_markdown;
use super::{PobEngine, PobError};
use poe2_core::platform::process::ProcessHandle;
use poe2_core::platform::{AtomicWriteOptions, atomic_write_file_with};
use poe2_core::types::ComparisonResult;
use serde::Serialize;
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

/// Structured error type for the PoB 2 LuaJIT JSON-RPC bridge subprocess.
#[derive(Debug)]
pub enum BridgeError {
    RestartRequired,
    Exited {
        stderr: String,
    },
    Spawn {
        path: PathBuf,
        source: std::io::Error,
    },
    Timeout {
        method: String,
        secs: u64,
        stderr: String,
    },
    Io {
        method: String,
        source: std::io::Error,
        stderr: String,
    },
    Codec(serde_json::Error),
    Rpc {
        method: String,
        message: String,
    },
    UnsafeRetryOnMutation {
        method: String,
        stderr: String,
    },
    RepeatedCrash {
        method: String,
        stderr: String,
    },
    RecoveryFailed {
        source: Box<PobError>,
        stderr: String,
    },
    Shutdown,
    NotStarted,
}

impl fmt::Display for BridgeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RestartRequired => f.write_str("PoB 2 LuaJIT bridge restart required"),
            Self::Exited { stderr } => {
                write!(f, "PoB 2 LuaJIT bridge exited unexpectedly{stderr}")
            }
            Self::Spawn { path, source } => {
                write!(f, "failed to start luajit bridge at {:?}: {source}", path)
            }
            Self::Timeout {
                method,
                secs,
                stderr,
            } => write!(
                f,
                "PoB 2 LuaJIT bridge timed out after {secs}s on '{method}'{stderr}"
            ),
            Self::Io {
                method,
                source,
                stderr,
            } => write!(
                f,
                "PoB 2 LuaJIT bridge I/O failed on '{method}': {source}{stderr}"
            ),
            Self::Codec(source) => write!(f, "PoB 2 LuaJIT bridge JSON error: {source}"),
            Self::Rpc { message, .. } => f.write_str(message),
            Self::UnsafeRetryOnMutation { method, stderr } => write!(
                f,
                "PoB 2 LuaJIT bridge exited during '{method}'; skipping auto-retry on file mutation. Re-verify active build and retry{stderr}"
            ),
            Self::RepeatedCrash { method, stderr } => write!(
                f,
                "PoB 2 LuaJIT bridge exited repeatedly during recovery on '{method}'{stderr}"
            ),
            Self::RecoveryFailed { source, stderr } => {
                write!(f, "PoB 2 LuaJIT bridge recovery failed: {source}{stderr}")
            }
            Self::Shutdown => f.write_str("PoB 2 LuaJIT bridge is shutting down"),
            Self::NotStarted => f.write_str("PoB 2 LuaJIT bridge stdout missing"),
        }
    }
}

impl std::error::Error for BridgeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Spawn { source, .. } | Self::Io { source, .. } => Some(source),
            Self::Codec(source) => Some(source),
            Self::RecoveryFailed { source, .. } => Some(source.as_ref()),
            Self::RestartRequired
            | Self::Exited { .. }
            | Self::Timeout { .. }
            | Self::Rpc { .. }
            | Self::UnsafeRetryOnMutation { .. }
            | Self::RepeatedCrash { .. }
            | Self::Shutdown
            | Self::NotStarted => None,
        }
    }
}

impl From<serde_json::Error> for BridgeError {
    fn from(source: serde_json::Error) -> Self {
        Self::Codec(source)
    }
}

/// Owned emergency `SIGKILL` handle for a [`PobEngine`]'s active LuaJIT bridge child.
///
/// Uses PID-reuse-safe [`ProcessHandle::send_sigkill`] under an internal mutex (cleared before
/// `Child::wait()` reaps the child), eliminating process-global bridge state. Once sealed via
/// [`Self::shutdown_and_kill`], no future `start_bridge()` call can leave an orphan child alive.
#[derive(Debug, Clone, Default)]
pub struct BridgeKiller(Arc<Mutex<(Option<ProcessHandle>, bool)>>);

impl BridgeKiller {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_sealed(&self) -> bool {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).1
    }

    /// Atomically installs `handle` unless this killer has already been sealed for shutdown.
    /// Returns `false` when sealed so the caller must immediately kill and reap the newly spawned child.
    pub(crate) fn try_install(&self, handle: ProcessHandle) -> bool {
        let old_handle = {
            let mut guard = self.0.lock().unwrap_or_else(|e| e.into_inner());
            if guard.1 {
                return false;
            }
            guard.0.replace(handle)
        };
        drop(old_handle);
        true
    }

    pub(crate) fn pid(&self) -> Option<u32> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .0
            .as_ref()
            .map(ProcessHandle::pid)
    }

    pub(crate) fn clear(&self) {
        let old_handle = {
            let mut guard = self.0.lock().unwrap_or_else(|e| e.into_inner());
            guard.0.take()
        };
        drop(old_handle);
    }

    /// Seals this killer permanently so no new LuaJIT bridge can be installed, and immediately
    /// sends `SIGKILL` to any currently running bridge process.
    pub fn shutdown_and_kill(&self) {
        let mut guard = self.0.lock().unwrap_or_else(|e| e.into_inner());
        guard.1 = true;
        if let Some(ref handle) = guard.0 {
            let _ = handle.send_sigkill();
        }
    }

    /// PID-reuse-proof emergency `SIGKILL` for daemon shutdown when `Mutex<PobEngine>` is
    /// contended. Prefers Linux `pidfd_send_signal`, falling back to `kill(pid, SIGKILL)` only
    /// when `pidfd_open` is unsupported while the mutex prevents `kill_bridge()` from reaping.
    pub fn kill_emergency(&self) {
        let guard = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref handle) = guard.0 {
            let _ = handle.send_sigkill();
        }
    }
}

pub(crate) type StdinWriteReq = (Vec<u8>, mpsc::SyncSender<(std::io::Result<()>, Vec<u8>)>);

struct RecoveryGuard(Arc<AtomicBool>);

impl Drop for RecoveryGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

const BRIDGE_THREAD_STACK_BYTES: usize = 256 * 1024;

pub(crate) fn spawn_stdin_writer(mut stdin: ChildStdin) -> mpsc::Sender<StdinWriteReq> {
    let (tx, rx) = mpsc::channel::<StdinWriteReq>();
    let _ = thread::Builder::new()
        .name("pob-stdin".to_string())
        .stack_size(BRIDGE_THREAD_STACK_BYTES)
        .spawn(move || {
            while let Ok((bytes, ack_tx)) = rx.recv() {
                let res = stdin.write_all(&bytes).and_then(|_| stdin.flush());
                let broken = res.is_err();
                let _ = ack_tx.send((res, bytes));
                if broken {
                    break;
                }
            }
        });
    tx
}

#[derive(Serialize)]
struct RpcRequest<'a> {
    id: u64,
    method: &'a str,
    params: &'a Value,
}

pub(crate) const STAT_FIELDS: &[&str] = &[
    // Offense
    "FullDPS",
    "CombinedDPS",
    "TotalDPS",
    "TotalDotDPS",
    "WithIgniteDPS",
    "AverageDamage",
    "Speed",
    "ActionSpeedMod",
    "CritChance",
    "CritMultiplier",
    "HitChance",
    "AreaOfEffectMod",
    "ArmourBreakPerHit",
    "HeavyStunBuildupAvg",
    "ManaCost",
    "ManaPerSecondCost",
    "Cooldown",
    // Pools & Resources
    "TotalEHP",
    "Life",
    "EnergyShield",
    "Mana",
    "Spirit",
    "SpiritUnreserved",
    "ChaosInoculation",
    // Max Hits
    "PhysicalMaximumHitTaken",
    "FireMaximumHitTaken",
    "ColdMaximumHitTaken",
    "LightningMaximumHitTaken",
    "ChaosMaximumHitTaken",
    // Mitigation
    "Armour",
    "PhysicalDamageReduction",
    "FireEffectiveAppliedArmour",
    "ColdEffectiveAppliedArmour",
    "LightningEffectiveAppliedArmour",
    "Evasion",
    "EvadeChance",
    "DeflectChance",
    "BlockChance",
    "EffectiveBlockChance",
    "EffectiveSpellBlockChance",
    // Sustain & Recovery
    "LifeRegenRecovery",
    "LifeLeechRateTotal",
    "LifeOnHitRate",
    "LifeOnBlock",
    "LifeRecoup",
    "EnergyShieldRegenRecovery",
    "EnergyShieldRecharge",
    "ManaRegenRecovery",
    "ManaLeechRateTotal",
    "ManaOnHitRate",
    // Resists, Overcaps & Dynamic Caps
    "FireResist",
    "FireResistOverCap",
    "FireResistMax",
    "ColdResist",
    "ColdResistOverCap",
    "ColdResistMax",
    "LightningResist",
    "LightningResistOverCap",
    "LightningResistMax",
    "ChaosResist",
    "ChaosResistOverCap",
    "ChaosResistMax",
    // Thresholds & Avoidance
    "StunThreshold",
    "AilmentThreshold",
    "StunAvoidChance",
    "FreezeAvoidChance",
    "CritExtraDamageReduction",
    // Attributes & Build Global Reqs (numeric!)
    "Str",
    "Dex",
    "Int",
    "ReqStr",
    "ReqDex",
    "ReqInt",
    // Utility
    "EffectiveMovementSpeedMod",
    "LightRadiusMod",
    "EffectiveLootRarityMod",
    "PresenceRadiusMetres",
];

pub(crate) fn scan_newest_build_xml(
    dir: &Path,
) -> (Option<PathBuf>, Vec<(PathBuf, Option<SystemTime>)>) {
    let mut watched_dirs = Vec::new();
    if !dir.is_dir() {
        return (None, watched_dirs);
    }
    let mut best: Option<(SystemTime, PathBuf)> = None;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let dir_mt = fs::metadata(&d).and_then(|m| m.modified()).ok();
        watched_dirs.push((d.clone(), dir_mt));
        let Ok(entries) = fs::read_dir(&d) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            let p = entry.path();
            if ft.is_dir() {
                stack.push(p);
            } else if ft.is_file()
                && p.extension().and_then(|e| e.to_str()) == Some("xml")
                && let Ok(md) = entry.metadata()
                && let Ok(mt) = md.modified()
                && best.as_ref().is_none_or(|(b, _)| mt > *b)
            {
                best = Some((mt, p));
            }
        }
    }
    (best.map(|(_, p)| p), watched_dirs)
}

pub(crate) fn f64_map(val: &Value) -> HashMap<String, f64> {
    let Some(obj) = val.as_object() else {
        return HashMap::new();
    };
    let mut out = HashMap::with_capacity(obj.len());
    for (k, v) in obj {
        if let Some(n) = v.as_f64() {
            if n.is_finite() {
                out.insert(k.clone(), n);
            }
        } else if let Some(b) = v.as_bool() {
            if b {
                out.insert(k.clone(), 1.0);
            }
        } else if let Some(s) = v.as_str() {
            let t = s.trim();
            if t.eq_ignore_ascii_case("inf") || t.eq_ignore_ascii_case("infinity") {
                out.insert(k.clone(), 1e15);
            } else if let Ok(n) = t.parse::<f64>()
                && n.is_finite()
            {
                out.insert(k.clone(), n);
            }
        }
    }
    out
}

pub(crate) fn spawn_state_writer(state_dir: PathBuf) -> mpsc::Sender<Arc<ComparisonResult>> {
    let (tx, rx) = mpsc::channel::<Arc<ComparisonResult>>();
    let _ = thread::Builder::new()
        .name("pob-state-writer".to_string())
        .stack_size(BRIDGE_THREAD_STACK_BYTES)
        .spawn(move || {
            let json_path = state_dir.join("last_comparison.json");
            let md_path = state_dir.join("last_comparison.md");
            while let Ok(mut latest) = rx.recv() {
                // Drain any queued older writes BEFORE serializing so rapid Ctrl+C only formats & persists the latest
                while let Ok(newer) = rx.try_recv() {
                    latest = newer;
                }
                if let Ok(json_str) = serde_json::to_string(latest.as_ref()) {
                    let _ = atomic_write_file_with(
                        &json_path,
                        json_str.as_bytes(),
                        AtomicWriteOptions::CACHE,
                    );
                }
                let md_str = render_markdown(latest.as_ref());
                let _ =
                    atomic_write_file_with(&md_path, md_str.as_bytes(), AtomicWriteOptions::CACHE);
            }
        });
    tx
}

const STDERR_RING_CAP: usize = 30;
const RPC_TIMEOUT_SECS: u64 = 30;
const LOAD_BUILD_TIMEOUT_SECS: u64 = 45;
const MAX_STDOUT_LINE_BYTES: usize = 64 * 1024 * 1024;
const SHRINK_BUF_THRESHOLD: usize = 256 * 1024;

fn is_no_build_method(method: &str) -> bool {
    matches!(
        method,
        "load_build_xml" | "load_build_code" | "decode_pob_code" | "export_craft_pool" | "ping"
    )
}

fn is_file_mutating_method(method: &str) -> bool {
    matches!(method, "equip_and_save" | "import_character_json")
}

pub(crate) fn resolve_abs_path(path: &Path) -> PathBuf {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    fs::canonicalize(&abs).unwrap_or(abs)
}

pub(crate) fn bridge_lua_env(pob_dir: &Path) -> (PathBuf, String, String) {
    let abs_pob_dir = resolve_abs_path(pob_dir);
    let runtime = abs_pob_dir.to_string_lossy();
    let lua_path = format!("{runtime}/lua/?.lua;{runtime}/lua/?/init.lua;;");
    let lua_cpath = format!("{runtime}/?.so;{runtime}/?.dll;;");
    (abs_pob_dir, lua_path, lua_cpath)
}

impl PobEngine {
    pub(crate) fn recent_stderr_summary(&self) -> String {
        let Ok(buf) = self.stderr_ring.lock() else {
            return String::new();
        };
        if buf.is_empty() {
            return String::new();
        }
        let start = buf.len().saturating_sub(5);
        let tail: Vec<&str> = buf.iter().skip(start).map(|s| s.as_str()).collect();
        format!(" [stderr: {}]", tail.join(" | "))
    }

    pub fn kill_bridge(&mut self) {
        self.stdin_tx = None;
        self.stdout_rx = None;
        if let Some(mut c) = self.child.take() {
            let pid = c.id();
            let _ = c.kill();
            // Clear active handle *before* `c.wait()` reaps the child and
            // releases its PID back to the OS for reuse.
            if self.bridge_killer.pid() == Some(pid) {
                self.bridge_killer.clear();
            }
            let _ = c.wait();
        }
        self.loaded_path = None;
        self.loaded_mtime = None;
        self.cache_stamp = None;
        self.clear_compare_cache();
        self.clear_mod_removal_cache();
    }

    pub(crate) fn start_bridge(&mut self) -> Result<(), BridgeError> {
        self.kill_bridge();
        if self.bridge_killer.is_sealed() {
            return Err(BridgeError::Shutdown);
        }
        let (abs_pob_dir, lua_path, lua_cpath) = bridge_lua_env(&self.pob_dir);
        let abs_bridge_lua = resolve_abs_path(&self.bridge_lua);

        let mut child = Command::new(&self.luajit)
            .arg(&abs_bridge_lua)
            .current_dir(&abs_pob_dir)
            .env("LUA_PATH", lua_path)
            .env("LUA_CPATH", lua_cpath)
            .env("POB_MCP_ZLIB_PATH", &self.zlib_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|source| BridgeError::Spawn {
                path: abs_bridge_lua,
                source,
            })?;

        if !self
            .bridge_killer
            .try_install(ProcessHandle::for_pid(child.id()))
        {
            let _ = child.kill();
            let _ = child.wait();
            return Err(BridgeError::Shutdown);
        }

        let stderr_ring = Arc::new(Mutex::new(VecDeque::with_capacity(STDERR_RING_CAP)));
        if let Some(stderr) = child.stderr.take() {
            let ring = Arc::clone(&stderr_ring);
            let _ = thread::Builder::new()
                .name("pob-stderr".to_string())
                .stack_size(BRIDGE_THREAD_STACK_BYTES)
                .spawn(move || {
                    let mut reader = BufReader::new(stderr);
                    let mut raw_buf = Vec::new();
                    loop {
                        raw_buf.clear();
                        match reader.read_until(b'\n', &mut raw_buf) {
                            Ok(0) | Err(_) => break,
                            Ok(_) => {
                                let line = String::from_utf8_lossy(&raw_buf);
                                let trimmed = line.trim();
                                if !trimmed.is_empty() {
                                    eprintln!("[pob-lua] {trimmed}");
                                    if let Ok(mut buf) = ring.lock() {
                                        if buf.len() >= STDERR_RING_CAP {
                                            buf.pop_front();
                                        }
                                        buf.push_back(trimmed.to_string());
                                    }
                                }
                            }
                        }
                    }
                });
        }

        let (stdout_tx, stdout_rx) = mpsc::channel::<std::io::Result<String>>();
        if let Some(stdout) = child.stdout.take() {
            let _ = thread::Builder::new()
                .name("pob-stdout".to_string())
                .stack_size(BRIDGE_THREAD_STACK_BYTES)
                .spawn(move || {
                    let mut reader = BufReader::with_capacity(64 * 1024, stdout);
                    let mut raw_buf = Vec::with_capacity(16 * 1024);
                    loop {
                        raw_buf.clear();
                        let read_res = reader
                            .by_ref()
                            .take((MAX_STDOUT_LINE_BYTES + 1) as u64)
                            .read_until(b'\n', &mut raw_buf);
                        match read_res {
                            Ok(0) => break,
                            Ok(n) => {
                                if n > MAX_STDOUT_LINE_BYTES && !raw_buf.ends_with(b"\n") {
                                    let _ = stdout_tx.send(Err(std::io::Error::new(
                                        std::io::ErrorKind::InvalidData,
                                        "PoB 2 LuaJIT bridge stdout line exceeded 64 MiB limit",
                                    )));
                                    break;
                                }
                                let line = match std::str::from_utf8(&raw_buf) {
                                    Ok(s) => s.to_owned(),
                                    Err(_) => String::from_utf8_lossy(&raw_buf).into_owned(),
                                };
                                if raw_buf.capacity() > SHRINK_BUF_THRESHOLD {
                                    raw_buf = Vec::with_capacity(16 * 1024);
                                }
                                if stdout_tx.send(Ok(line)).is_err() {
                                    break;
                                }
                            }
                            Err(e) => {
                                let _ = stdout_tx.send(Err(e));
                                break;
                            }
                        }
                    }
                });
        }

        self.stderr_ring = stderr_ring;
        self.stdin_tx = child.stdin.take().map(spawn_stdin_writer);
        self.stdout_rx = Some(stdout_rx);
        self.child = Some(child);
        Ok(())
    }

    fn write_rpc_payload_timed(
        &self,
        payload: Vec<u8>,
        deadline: Instant,
    ) -> (std::result::Result<(), std::io::Error>, Option<Vec<u8>>) {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return (
                Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "stdin write timed out",
                )),
                Some(payload),
            );
        }
        let Some(tx) = self.stdin_tx.as_ref() else {
            return (
                Err(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "no stdin",
                )),
                Some(payload),
            );
        };
        let (ack_tx, ack_rx) = mpsc::sync_channel(1);
        if let Err(mpsc::SendError((returned, _))) = tx.send((payload, ack_tx)) {
            return (
                Err(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "stdin writer closed",
                )),
                Some(returned),
            );
        }
        match ack_rx.recv_timeout(remaining) {
            Ok((res, buf)) => (res, Some(buf)),
            Err(mpsc::RecvTimeoutError::Timeout) => (
                Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "stdin write timed out",
                )),
                None,
            ),
            Err(mpsc::RecvTimeoutError::Disconnected) => (
                Err(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "stdin writer exited",
                )),
                None,
            ),
        }
    }

    /// Low-level RPC over the LuaJIT bridge. Enforces a per-RPC timeout across both stdin
    /// writes (preventing >64 KiB pipe deadlocks if LuaJIT hangs) and stdout reads, and cleans
    /// up dead or hung bridge state on timeout/pipe/EOF errors.
    pub(crate) fn rpc_raw(
        &mut self,
        method: &str,
        params: &Value,
    ) -> Result<(Value, bool), BridgeError> {
        let mut restarted = false;
        if self.child.is_none() {
            if self.bridge_killer.is_sealed() {
                return Err(BridgeError::Shutdown);
            }
            if !is_no_build_method(method) {
                return Err(BridgeError::RestartRequired);
            }
            self.start_bridge()?;
            restarted = true;
        }
        let id = self.next_id;
        self.next_id += 1;
        let mut payload = std::mem::take(&mut self.rpc_write_buf);
        if payload.capacity() == 0 {
            payload.reserve(2048);
        }
        payload.clear();
        serde_json::to_writer(&mut payload, &RpcRequest { id, method, params })?;
        payload.push(b'\n');

        let timeout = if method == "load_build_xml" || method == "load_build_code" {
            Duration::from_secs(LOAD_BUILD_TIMEOUT_SECS)
        } else {
            Duration::from_secs(RPC_TIMEOUT_SECS)
        };
        let mut deadline = Instant::now() + timeout;

        let (write_res, returned_buf) = self.write_rpc_payload_timed(payload, deadline);

        if let Err(we) = write_res {
            if we.kind() == std::io::ErrorKind::TimedOut {
                if let Some(buf) = returned_buf
                    && buf.capacity() <= SHRINK_BUF_THRESHOLD
                {
                    self.rpc_write_buf = buf;
                }
                self.kill_bridge();
                let stderr = self.recent_stderr_summary();
                return Err(BridgeError::Timeout {
                    method: method.to_string(),
                    secs: timeout.as_secs(),
                    stderr,
                });
            }
            // If caller needs a build loaded, kill the dead bridge and let rpc() boot + reload ONCE
            // instead of booting LuaJIT twice.
            if !is_no_build_method(method) {
                if let Some(buf) = returned_buf
                    && buf.capacity() <= SHRINK_BUF_THRESHOLD
                {
                    self.rpc_write_buf = buf;
                }
                self.kill_bridge();
                return Err(BridgeError::RestartRequired);
            }
            let retry_payload = match returned_buf {
                Some(buf) => buf,
                None => {
                    let mut fresh = Vec::with_capacity(2048);
                    serde_json::to_writer(&mut fresh, &RpcRequest { id, method, params })?;
                    fresh.push(b'\n');
                    fresh
                }
            };
            self.start_bridge()?;
            restarted = true;
            deadline = Instant::now() + timeout;
            let (retry_res, retry_buf) = self.write_rpc_payload_timed(retry_payload, deadline);
            if let Some(buf) = retry_buf
                && buf.capacity() <= SHRINK_BUF_THRESHOLD
            {
                self.rpc_write_buf = buf;
            }
            if let Err(source) = retry_res {
                self.kill_bridge();
                let stderr = self.recent_stderr_summary();
                return Err(BridgeError::Io {
                    method: method.to_string(),
                    source,
                    stderr,
                });
            }
        } else if let Some(buf) = returned_buf {
            if buf.capacity() <= SHRINK_BUF_THRESHOLD {
                self.rpc_write_buf = buf;
            } else {
                self.rpc_write_buf = Vec::with_capacity(2048);
            }
        }

        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                self.kill_bridge();
                let stderr = self.recent_stderr_summary();
                return Err(BridgeError::Timeout {
                    method: method.to_string(),
                    secs: timeout.as_secs(),
                    stderr,
                });
            }

            let resp_line = {
                let rx = self.stdout_rx.as_ref().ok_or(BridgeError::NotStarted)?;
                match rx.recv_timeout(remaining) {
                    Ok(Ok(s)) => s,
                    Ok(Err(source)) => {
                        self.kill_bridge();
                        let stderr = self.recent_stderr_summary();
                        return Err(BridgeError::Io {
                            method: method.to_string(),
                            source,
                            stderr,
                        });
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        self.kill_bridge();
                        let stderr = self.recent_stderr_summary();
                        return Err(BridgeError::Timeout {
                            method: method.to_string(),
                            secs: timeout.as_secs(),
                            stderr,
                        });
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        self.kill_bridge();
                        let stderr = self.recent_stderr_summary();
                        return Err(BridgeError::Exited { stderr });
                    }
                }
            };

            let trimmed = resp_line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(mut v) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            if let Some(err) = v.get("error").filter(|e| !e.is_null()) {
                let frame_id = v.get("id").and_then(|x| x.as_u64());
                if frame_id.is_none() || frame_id == Some(id) {
                    if frame_id.is_none() {
                        self.kill_bridge();
                    }
                    let message = err
                        .get("message")
                        .and_then(|m| m.as_str())
                        .unwrap_or("unknown bridge error")
                        .to_string();
                    return Err(BridgeError::Rpc {
                        method: method.to_string(),
                        message,
                    });
                }
                continue;
            }
            if v.get("id").and_then(|x| x.as_u64()) == Some(id) {
                let result = v.get_mut("result").map(Value::take).unwrap_or(Value::Null);
                return Ok((result, restarted));
            }
        }
    }

    pub(crate) fn rpc(&mut self, method: &str, params: Value) -> Result<Value, BridgeError> {
        match self.rpc_raw(method, &params) {
            Ok((v, _)) => Ok(v),
            Err(BridgeError::RestartRequired | BridgeError::Exited { .. }) => {
                if is_file_mutating_method(method) {
                    self.kill_bridge();
                    let stderr = self.recent_stderr_summary();
                    return Err(BridgeError::UnsafeRetryOnMutation {
                        method: method.to_string(),
                        stderr,
                    });
                }
                if self.in_rpc_recovery.swap(true, Ordering::AcqRel) {
                    let stderr = self.recent_stderr_summary();
                    return Err(BridgeError::RepeatedCrash {
                        method: method.to_string(),
                        stderr,
                    });
                }
                let _recovery_guard = RecoveryGuard(Arc::clone(&self.in_rpc_recovery));
                let res = (|| -> Result<Value, PobError> {
                    if is_no_build_method(method) {
                        self.start_bridge()?;
                        return Ok(self.rpc_raw(method, &params).map(|(v, _)| v)?);
                    }
                    // Restart bridge, reload the build XML, then retry the RPC once
                    self.start_bridge()?;
                    self.ensure_build_fresh()?;
                    Ok(self.rpc_raw(method, &params).map(|(v, _)| v)?)
                })();
                drop(_recovery_guard);
                res.map_err(|e2| match e2 {
                    PobError::Bridge(
                        be @ (BridgeError::Rpc { .. }
                        | BridgeError::Timeout { .. }
                        | BridgeError::Spawn { .. }
                        | BridgeError::RepeatedCrash { .. }
                        | BridgeError::Shutdown),
                    ) => be,
                    other => {
                        let s = other.to_string();
                        let stderr = if s.contains("[stderr:") {
                            String::new()
                        } else {
                            self.recent_stderr_summary()
                        };
                        BridgeError::RecoveryFailed {
                            source: Box::new(other),
                            stderr,
                        }
                    }
                })
            }
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bridge_lua_env_absolutizes_relative_pob_dir() {
        let rel = Path::new("./relative-pob-install-dir");
        let (abs_dir, lua_path, lua_cpath) = bridge_lua_env(rel);
        assert!(
            abs_dir.is_absolute(),
            "expected absolute pob_dir, got {:?}",
            abs_dir
        );
        let dir_str = abs_dir.to_string_lossy();
        assert_eq!(
            lua_path,
            format!("{dir_str}/lua/?.lua;{dir_str}/lua/?/init.lua;;")
        );
        assert_eq!(lua_cpath, format!("{dir_str}/?.so;{dir_str}/?.dll;;"));
        assert!(!lua_path.starts_with("./"));
        assert!(!lua_cpath.starts_with("./"));
    }

    #[test]
    fn stat_fields_boolean_f64_map_and_recovery_guard_unwind_safety() {
        for req_field in [
            "StunAvoidChance",
            "FreezeAvoidChance",
            "Cooldown",
            "ChaosInoculation",
        ] {
            assert!(
                STAT_FIELDS.contains(&req_field),
                "STAT_FIELDS missing {req_field}"
            );
        }

        let m = f64_map(&serde_json::json!({
            "ChaosInoculation": true,
            "SomeFalseFlag": false,
            "StunAvoidChance": 100.0,
            "ChaosMaximumHitTaken": "inf"
        }));
        assert_eq!(m.get("ChaosInoculation"), Some(&1.0));
        assert!(!m.contains_key("SomeFalseFlag"));
        assert_eq!(m.get("StunAvoidChance"), Some(&100.0));
        assert_eq!(m.get("ChaosMaximumHitTaken"), Some(&1e15));

        let flag = Arc::new(AtomicBool::new(true));
        let flag_c = Arc::clone(&flag);
        let res = std::panic::catch_unwind(move || {
            let _g = RecoveryGuard(flag_c);
            panic!("simulated ensure_build_fresh unwind");
        });
        assert!(res.is_err());
        assert!(
            !flag.load(Ordering::Acquire),
            "RecoveryGuard must clear in_rpc_recovery on unwind"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn pidfd_open_and_send_sigkill_kills_live_child_and_rejects_reaped_pid() {
        use poe2_core::platform::process::PidFd;

        let mut child = Command::new("sleep")
            .arg("30")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn dummy sleep child");
        let pid = child.id();
        let Ok(fd) = PidFd::open(pid) else {
            // Older kernel without pidfd_open: clean up and skip.
            let _ = child.kill();
            let _ = child.wait();
            return;
        };
        assert!(
            fd.send_sigkill(),
            "pidfd_send_signal(SIGKILL) must succeed on live child"
        );
        let status = child.wait().expect("reap killed child");
        assert!(!status.success(), "SIGKILLed child must not exit 0");
        assert!(
            !fd.send_sigkill(),
            "pidfd_send_signal must fail (ESRCH) after child is reaped and never target a recycled PID"
        );
        // No-op when no active bridge is registered on an owned BridgeKiller
        BridgeKiller::new().kill_emergency();
    }

    #[test]
    fn bridge_error_variants_display_and_sources() {
        use std::error::Error as _;

        let spawn_err = BridgeError::Spawn {
            path: PathBuf::from("/missing/bridge.lua"),
            source: std::io::Error::new(std::io::ErrorKind::NotFound, "no such file"),
        };
        assert!(spawn_err.source().is_some());
        assert!(
            spawn_err
                .to_string()
                .contains("failed to start luajit bridge")
        );

        let io_err = BridgeError::Io {
            method: "compare_item_raw".to_string(),
            source: std::io::Error::new(std::io::ErrorKind::BrokenPipe, "broken pipe"),
            stderr: " [stderr: lua panic]".to_string(),
        };
        assert!(io_err.source().is_some());
        assert!(io_err.to_string().contains("compare_item_raw"));

        let codec_err = BridgeError::from(serde_json::from_str::<Value>("{bad").unwrap_err());
        assert!(matches!(codec_err, BridgeError::Codec(_)));
        assert!(codec_err.source().is_some());

        let restart = BridgeError::RestartRequired;
        assert!(restart.source().is_none());
        let exited = BridgeError::Exited {
            stderr: " [stderr: segfault]".to_string(),
        };
        assert!(exited.source().is_none());
        assert!(exited.to_string().contains("exited unexpectedly"));

        let recovery = BridgeError::RecoveryFailed {
            source: Box::new(PobError::Invalid("missing xml".to_string())),
            stderr: " [stderr: oops]".to_string(),
        };
        assert!(recovery.source().is_some());
        assert!(recovery.to_string().contains("missing xml"));

        let shutdown = BridgeError::Shutdown;
        assert!(shutdown.source().is_none());
        assert!(shutdown.to_string().contains("shutting down"));
    }

    #[test]
    fn bridge_killer_shutdown_and_kill_seals_and_rejects_future_installs() {
        let killer = BridgeKiller::new();
        assert!(!killer.is_sealed());

        let mut child = Command::new("sleep")
            .arg("30")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn dummy sleep child");
        let pid = child.id();
        assert!(killer.try_install(ProcessHandle::for_pid(pid)));
        assert_eq!(killer.pid(), Some(pid));

        killer.shutdown_and_kill();
        assert!(killer.is_sealed());
        let status = child.wait().expect("reap killed child");
        assert!(
            !status.success(),
            "shutdown_and_kill must SIGKILL the installed child"
        );
        killer.clear();

        // Any subsequent try_install after sealing must be rejected atomically
        let mut child2 = Command::new("sleep")
            .arg("30")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn second dummy sleep child");
        let installed = killer.try_install(ProcessHandle::for_pid(child2.id()));
        let _ = child2.kill();
        let _ = child2.wait();
        assert!(
            !installed,
            "sealed BridgeKiller must reject future handle installs"
        );
    }
}
