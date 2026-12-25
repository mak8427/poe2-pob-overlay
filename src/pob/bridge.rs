use super::PobEngine;
use super::scoring::render_markdown;
use crate::types::ComparisonResult;
use anyhow::{Context, Result, anyhow};
use serde::Serialize;
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

#[cfg(target_os = "linux")]
static ACTIVE_BRIDGE_PIDFD: Mutex<Option<std::os::fd::OwnedFd>> = Mutex::new(None);
static ACTIVE_BRIDGE_PID: AtomicU32 = AtomicU32::new(0);

#[cfg(target_os = "linux")]
fn open_pidfd(pid: u32) -> Option<std::os::fd::OwnedFd> {
    use std::ffi::{c_int, c_long, c_uint};
    use std::os::fd::{FromRawFd, OwnedFd};

    const SYS_PIDFD_OPEN: c_long = 434;
    let pid_i32 = c_int::try_from(pid).ok()?;
    if pid_i32 <= 1 {
        return None;
    }
    let flags: c_uint = 0;
    unsafe extern "C" {
        fn syscall(num: c_long, ...) -> c_long;
    }
    // SAFETY: `pidfd_open(pid, 0)` returns either a new O_CLOEXEC pidfd >= 0 or -1 on error
    // (including ENOSYS on pre-5.3 kernels).
    let ret = unsafe { syscall(SYS_PIDFD_OPEN, pid_i32, flags) };
    if ret < 0 {
        return None;
    }
    let raw_fd = c_int::try_from(ret).ok()?;
    // SAFETY: `raw_fd >= 0` is a freshly created file descriptor exclusively owned here.
    Some(unsafe { OwnedFd::from_raw_fd(raw_fd) })
}

#[cfg(target_os = "linux")]
#[allow(dead_code)]
fn send_sigkill_pidfd(fd: &std::os::fd::OwnedFd) -> bool {
    use std::ffi::{c_int, c_long, c_uint, c_void};
    use std::os::fd::AsRawFd;

    const SYS_PIDFD_SEND_SIGNAL: c_long = 424;
    const SIGKILL: c_int = 9;
    let flags: c_uint = 0;
    unsafe extern "C" {
        fn syscall(num: c_long, ...) -> c_long;
    }
    // SAFETY: `fd` is a valid open pidfd; NULL `siginfo` with flags=0 is the documented
    // `pidfd_send_signal(2)` signature for SIGKILL and returns ESRCH if the process exited.
    let ret = unsafe {
        syscall(
            SYS_PIDFD_SEND_SIGNAL,
            fd.as_raw_fd(),
            SIGKILL,
            std::ptr::null::<c_void>(),
            flags,
        )
    };
    ret == 0
}

#[cfg(unix)]
#[allow(dead_code)]
fn send_sigkill_pid(pid: u32) {
    use std::ffi::c_int;

    if pid <= 1 {
        return;
    }
    let Ok(pid_i32) = c_int::try_from(pid) else {
        return;
    };
    unsafe extern "C" {
        fn kill(pid: c_int, sig: c_int) -> c_int;
    }
    const SIGKILL: c_int = 9;
    // SAFETY: `pid_i32 > 1` is the live LuaJIT child PID cleared before `c.wait()` reaps it.
    unsafe {
        let _ = kill(pid_i32, SIGKILL);
    }
}

pub(crate) type StdinWriteReq = (Vec<u8>, mpsc::SyncSender<std::io::Result<()>>);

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
                let _ = ack_tx.send(res);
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
            let json_tmp = state_dir.join(".last_comparison.json.tmp");
            let md_tmp = state_dir.join(".last_comparison.md.tmp");
            while let Ok(mut latest) = rx.recv() {
                // Drain any queued older writes BEFORE serializing so rapid Ctrl+C only formats & persists the latest
                while let Ok(newer) = rx.try_recv() {
                    latest = newer;
                }
                if let Ok(json_str) = serde_json::to_string(latest.as_ref())
                    && fs::write(&json_tmp, &json_str).is_ok()
                {
                    let _ = fs::rename(&json_tmp, &json_path);
                }
                let md_str = render_markdown(latest.as_ref());
                if fs::write(&md_tmp, &md_str).is_ok() {
                    let _ = fs::rename(&md_tmp, &md_path);
                }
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

    pub(crate) fn kill_bridge(&mut self) {
        self.stdin_tx = None;
        self.stdout_rx = None;
        if let Some(mut c) = self.child.take() {
            let pid = c.id();
            let _ = c.kill();
            // Clear active pidfd + fallback PID *before* `c.wait()` reaps the child and
            // releases its PID back to the OS for reuse.
            #[cfg(target_os = "linux")]
            let old_fd = {
                let mut guard = ACTIVE_BRIDGE_PIDFD
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if ACTIVE_BRIDGE_PID
                    .compare_exchange(pid, 0, Ordering::AcqRel, Ordering::Relaxed)
                    .is_ok()
                {
                    guard.take()
                } else {
                    None
                }
            };
            #[cfg(target_os = "linux")]
            drop(old_fd);
            #[cfg(not(target_os = "linux"))]
            ACTIVE_BRIDGE_PID
                .compare_exchange(pid, 0, Ordering::AcqRel, Ordering::Relaxed)
                .ok();
            let _ = c.wait();
        }
        self.loaded_path = None;
        self.loaded_mtime = None;
        self.cache_stamp = None;
        self.clear_compare_cache();
        self.clear_mod_removal_cache();
    }

    pub(crate) fn start_bridge(&mut self) -> Result<()> {
        self.kill_bridge();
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
            .with_context(|| format!("failed to start luajit bridge at {:?}", abs_bridge_lua))?;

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
        let pid = child.id();
        #[cfg(target_os = "linux")]
        {
            let pidfd = open_pidfd(pid);
            let old_fd = {
                let mut guard = ACTIVE_BRIDGE_PIDFD
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let prev = std::mem::replace(&mut *guard, pidfd);
                ACTIVE_BRIDGE_PID.store(pid, Ordering::Release);
                prev
            };
            drop(old_fd);
        }
        #[cfg(not(target_os = "linux"))]
        ACTIVE_BRIDGE_PID.store(pid, Ordering::Release);
        self.child = Some(child);
        Ok(())
    }

    /// PID-reuse-proof emergency SIGKILL for daemon shutdown when `Mutex<PobEngine>` is contended.
    /// Uses Linux `pidfd_send_signal` under `ACTIVE_BRIDGE_PIDFD` lock (never signals a recycled PID),
    /// gracefully falling back to `ACTIVE_BRIDGE_PID` only when `pidfd_open` is unavailable.
    #[allow(dead_code)]
    pub(crate) fn kill_active_bridge_emergency() {
        #[cfg(target_os = "linux")]
        {
            let guard = ACTIVE_BRIDGE_PIDFD
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(ref fd) = *guard {
                let _ = send_sigkill_pidfd(fd);
                return;
            }
            // Fallback only when `pidfd_open` was unavailable (pre-5.3 kernel); holding
            // `ACTIVE_BRIDGE_PIDFD` lock ensures `kill_bridge()` cannot reach `c.wait()`
            // and release this PID for OS reuse while we signal it.
            let pid = ACTIVE_BRIDGE_PID.load(Ordering::Acquire);
            if pid > 1 {
                send_sigkill_pid(pid);
            }
        }
        #[cfg(all(unix, not(target_os = "linux")))]
        {
            let pid = ACTIVE_BRIDGE_PID.load(Ordering::Acquire);
            if pid > 1 {
                send_sigkill_pid(pid);
            }
        }
    }

    fn write_rpc_payload_timed(
        &self,
        payload: Vec<u8>,
        deadline: Instant,
    ) -> std::result::Result<(), std::io::Error> {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "stdin write timed out",
            ));
        }
        let Some(tx) = self.stdin_tx.as_ref() else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "no stdin",
            ));
        };
        let (ack_tx, ack_rx) = mpsc::sync_channel(1);
        tx.send((payload, ack_tx)).map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::BrokenPipe, "stdin writer closed")
        })?;
        match ack_rx.recv_timeout(remaining) {
            Ok(res) => res,
            Err(mpsc::RecvTimeoutError::Timeout) => Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "stdin write timed out",
            )),
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "stdin writer exited",
            )),
        }
    }

    /// Low-level RPC over the LuaJIT bridge. Enforces a per-RPC timeout across both stdin
    /// writes (preventing >64 KiB pipe deadlocks if LuaJIT hangs) and stdout reads, and cleans
    /// up dead or hung bridge state on timeout/pipe/EOF errors.
    pub(crate) fn rpc_raw(&mut self, method: &str, params: &Value) -> Result<(Value, bool)> {
        let mut restarted = false;
        if self.child.is_none() {
            if !is_no_build_method(method) {
                return Err(anyhow!("__BRIDGE_RESTARTED__"));
            }
            self.start_bridge()?;
            restarted = true;
        }
        let id = self.next_id;
        self.next_id += 1;
        self.rpc_write_buf.clear();
        serde_json::to_writer(&mut self.rpc_write_buf, &RpcRequest { id, method, params })?;
        self.rpc_write_buf.push(b'\n');
        let payload = self.rpc_write_buf.clone();
        if self.rpc_write_buf.capacity() > SHRINK_BUF_THRESHOLD {
            self.rpc_write_buf = Vec::with_capacity(2048);
        }

        let timeout = if method == "load_build_xml" || method == "load_build_code" {
            Duration::from_secs(LOAD_BUILD_TIMEOUT_SECS)
        } else {
            Duration::from_secs(RPC_TIMEOUT_SECS)
        };
        let mut deadline = Instant::now() + timeout;

        let write_res = self.write_rpc_payload_timed(payload.clone(), deadline);

        if let Err(we) = write_res {
            if we.kind() == std::io::ErrorKind::TimedOut {
                self.kill_bridge();
                let detail = self.recent_stderr_summary();
                return Err(anyhow!(
                    "PoB 2 LuaJIT bridge timed out writing request after {}s on '{method}'{detail}",
                    timeout.as_secs()
                ));
            }
            // If caller needs a build loaded, kill the dead bridge and let rpc() boot + reload ONCE
            // instead of booting LuaJIT twice.
            if !is_no_build_method(method) {
                self.kill_bridge();
                return Err(anyhow!("__BRIDGE_RESTARTED__"));
            }
            self.start_bridge()?;
            restarted = true;
            deadline = Instant::now() + timeout;
            if let Err(e2) = self.write_rpc_payload_timed(payload, deadline) {
                self.kill_bridge();
                let detail = self.recent_stderr_summary();
                return Err(anyhow!(
                    "PoB 2 LuaJIT bridge write failed after restart on '{method}': {e2}{detail}"
                ));
            }
        }

        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                self.kill_bridge();
                let detail = self.recent_stderr_summary();
                return Err(anyhow!(
                    "PoB 2 LuaJIT bridge timed out after {}s on '{method}'{detail}",
                    timeout.as_secs()
                ));
            }

            let resp_line = {
                let rx = self.stdout_rx.as_ref().context("bridge stdout missing")?;
                match rx.recv_timeout(remaining) {
                    Ok(Ok(s)) => s,
                    Ok(Err(e)) => {
                        self.kill_bridge();
                        let detail = self.recent_stderr_summary();
                        return Err(anyhow!("PoB 2 LuaJIT bridge read failed: {e}{detail}"));
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        self.kill_bridge();
                        let detail = self.recent_stderr_summary();
                        return Err(anyhow!(
                            "PoB 2 LuaJIT bridge timed out after {}s on '{method}'{detail}",
                            timeout.as_secs()
                        ));
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        self.kill_bridge();
                        return Err(anyhow!("__BRIDGE_EXITED__"));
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
                    let msg = err
                        .get("message")
                        .and_then(|m| m.as_str())
                        .unwrap_or("unknown bridge error");
                    return Err(anyhow!("{msg}"));
                }
                continue;
            }
            if v.get("id").and_then(|x| x.as_u64()) == Some(id) {
                let result = v.get_mut("result").map(Value::take).unwrap_or(Value::Null);
                return Ok((result, restarted));
            }
        }
    }

    pub(crate) fn rpc(&mut self, method: &str, params: Value) -> Result<Value> {
        match self.rpc_raw(method, &params) {
            Ok((v, _)) => Ok(v),
            Err(e) => {
                let msg = e.to_string();
                if msg == "__BRIDGE_RESTARTED__" || msg == "__BRIDGE_EXITED__" {
                    if is_file_mutating_method(method) {
                        self.kill_bridge();
                        let detail = self.recent_stderr_summary();
                        return Err(anyhow!(
                            "PoB 2 LuaJIT bridge exited during '{method}'; refusing to auto-retry file mutation — re-verify active build and retry{detail}"
                        ));
                    }
                    if self.in_rpc_recovery.swap(true, Ordering::AcqRel) {
                        let detail = self.recent_stderr_summary();
                        return Err(anyhow!(
                            "PoB 2 LuaJIT bridge exited repeatedly during recovery on '{method}'{detail}"
                        ));
                    }
                    let _recovery_guard = RecoveryGuard(Arc::clone(&self.in_rpc_recovery));
                    let res = (|| -> Result<Value> {
                        if is_no_build_method(method) {
                            self.start_bridge()?;
                            return self.rpc_raw(method, &params).map(|(v, _)| v);
                        }
                        // Restart bridge, reload the build XML, then retry the RPC once
                        self.start_bridge()?;
                        self.ensure_build_fresh()?;
                        self.rpc_raw(method, &params).map(|(v, _)| v)
                    })();
                    drop(_recovery_guard);
                    return res.map_err(|e2| {
                        let s = e2.to_string();
                        if s.contains("[stderr:") {
                            anyhow!("PoB 2 LuaJIT bridge exited unexpectedly ({s})")
                        } else {
                            let detail = self.recent_stderr_summary();
                            anyhow!("PoB 2 LuaJIT bridge exited unexpectedly ({s}){detail}")
                        }
                    });
                }
                Err(e)
            }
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
        let mut child = Command::new("sleep")
            .arg("30")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn dummy sleep child");
        let pid = child.id();
        let Some(fd) = open_pidfd(pid) else {
            // Older kernel without pidfd_open: clean up and skip.
            let _ = child.kill();
            let _ = child.wait();
            return;
        };
        assert!(
            send_sigkill_pidfd(&fd),
            "pidfd_send_signal(SIGKILL) must succeed on live child"
        );
        let status = child.wait().expect("reap killed child");
        assert!(!status.success(), "SIGKILLed child must not exit 0");
        assert!(
            !send_sigkill_pidfd(&fd),
            "pidfd_send_signal must fail (ESRCH) after child is reaped and never target a recycled PID"
        );
        // No-op when no active bridge is registered
        PobEngine::kill_active_bridge_emergency();
    }
}
