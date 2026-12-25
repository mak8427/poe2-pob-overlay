//! Zero-fork Linux `/proc` process watcher for Path of Exile 2 game-lifecycle management.
//!
//! Used by `poe2-pob-overlay` to:
//! - Check whether Path of Exile 2 is currently running (`is-game-running` CLI & `doctor`).
//! - Automatically shut down the daemon cleanly (exit code `0`) when Path of Exile 2 closes,
//!   or after a startup grace window when launched via `--follow-game` (`poe2-pob-overlay.path`).

use std::fs;
use std::io::Read;
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::{Duration, Instant};

const POLL_INTERVAL: Duration = Duration::from_secs(2);
const CLOSE_MISS_THRESHOLD: u32 = 3;
const FOLLOW_STARTUP_GRACE: Duration = Duration::from_secs(25);
/// Hard cap for reading `/proc/<pid>/cmdline` so pathological processes never blow memory.
const MAX_CMDLINE_BYTES: usize = 131_072;

/// Last confirmed Path of Exile 2 PID (`0` = none cached).
/// Checked in O(1) via `/proc/<pid>/cmdline` before falling back to a full `/proc` scan.
static CACHED_POE2_PID: AtomicU32 = AtomicU32::new(0);

const POE2_EXES: &[&[u8]] = &[
    b"pathofexilesteam.exe",
    b"pathofexile.exe",
    b"pathofexile_x64steam.exe",
    b"pathofexile_x64.exe",
    b"pathofexile_kg.exe",
    b"pathofexile_x64_kg.exe",
    b"pathofexileegs.exe",
    b"pathofexile_x64egs.exe",
    b"pathofexile_egs.exe",
];

const REJECTED_ARGV0: &[&[u8]] = &[
    b"poe2-pob-overlay",
    b"poe2-pob-launch",
    b"luajit",
    b"firefox",
    b"firefox-bin",
    b"librewolf",
    b"zen-bin",
    b"chrome",
    b"chromium",
    b"brave",
    b"vivaldi",
    b"opera",
    b"msedge",
    b"code",
    b"codium",
    b"t3code",
    b"cursor",
    b"zed",
    b"bash",
    b"sh",
    b"zsh",
    b"fish",
    b"dash",
    b"ash",
    b"grep",
    b"egrep",
    b"fgrep",
    b"rg",
    b"ag",
    b"awk",
    b"gawk",
    b"sed",
    b"less",
    b"cat",
    b"head",
    b"tail",
    b"ps",
    b"pgrep",
    b"pkill",
    b"htop",
    b"btop",
    b"top",
];

#[inline]
fn trim_token_bytes(mut raw: &[u8]) -> &[u8] {
    while let Some(&first) = raw.first() {
        if first.is_ascii_whitespace() || first == b'"' || first == b'\'' {
            raw = &raw[1..];
        } else {
            break;
        }
    }
    while let Some(&last) = raw.last() {
        if last.is_ascii_whitespace() || last == b'"' || last == b'\'' {
            raw = &raw[..raw.len() - 1];
        } else {
            break;
        }
    }
    raw
}

#[inline]
fn trim_ascii_ws(mut raw: &[u8]) -> &[u8] {
    while let Some(&first) = raw.first() {
        if first.is_ascii_whitespace() {
            raw = &raw[1..];
        } else {
            break;
        }
    }
    while let Some(&last) = raw.last() {
        if last.is_ascii_whitespace() {
            raw = &raw[..raw.len() - 1];
        } else {
            break;
        }
    }
    raw
}

#[inline]
fn basename_bytes(raw: &[u8]) -> &[u8] {
    let trimmed = trim_token_bytes(raw);
    trimmed
        .rsplit(|&b| b == b'/' || b == b'\\')
        .find(|seg| !seg.is_empty())
        .unwrap_or(b"")
}

#[inline]
fn bytes_in_list_ci(needle: &[u8], list: &[&[u8]]) -> bool {
    list.iter()
        .any(|&item| needle.len() == item.len() && needle.eq_ignore_ascii_case(item))
}

#[inline]
fn starts_with_ci(haystack: &[u8], prefix: &[u8]) -> bool {
    haystack.len() >= prefix.len() && haystack[..prefix.len()].eq_ignore_ascii_case(prefix)
}

#[inline]
fn find_ci(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    let n = needle.len();
    if n == 0 || haystack.len() < n {
        return None;
    }
    let first_lo = needle[0].to_ascii_lowercase();
    let first_hi = needle[0].to_ascii_uppercase();
    let limit = haystack.len() - n;
    let mut i = 0;
    while i <= limit {
        let b = haystack[i];
        if (b == first_lo || b == first_hi) && haystack[i..i + n].eq_ignore_ascii_case(needle) {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn is_python_exe_bytes(base: &[u8]) -> bool {
    if base.len() < 6 || !base[..6].eq_ignore_ascii_case(b"python") {
        return false;
    }
    base.len() == 6 || base[6].is_ascii_digit()
}

fn is_proton_wrapper_bytes(cmdline_bytes: &[u8]) -> bool {
    let mut has_proton = false;
    let mut has_run_verb = false;
    for tok in cmdline_bytes
        .split(|&b| b == 0)
        .filter(|s| !s.is_empty())
        .skip(1)
    {
        let base = basename_bytes(tok);
        if base.eq_ignore_ascii_case(b"umu-run") || base.eq_ignore_ascii_case(b"umu_run") {
            return true;
        }
        if !has_proton && base.eq_ignore_ascii_case(b"proton") {
            has_proton = true;
        }
        if !has_run_verb
            && (tok.eq_ignore_ascii_case(b"waitforexitandrun") || tok.eq_ignore_ascii_case(b"run"))
        {
            has_run_verb = true;
        }
        if has_proton && has_run_verb {
            return true;
        }
    }
    false
}

fn token_is_poe2_exe_bytes(token: &[u8]) -> bool {
    let trimmed = trim_token_bytes(token);
    if trimmed.is_empty() {
        return false;
    }
    if starts_with_ci(trimmed, b"http://")
        || starts_with_ci(trimmed, b"https://")
        || starts_with_ci(trimmed, b"file://")
    {
        return false;
    }

    let direct_base = basename_bytes(trimmed);
    if bytes_in_list_ci(direct_base, POE2_EXES) {
        return true;
    }

    // Handle Wine/Proton merged command lines where argv[0] contains both the
    // Windows executable path and space-separated arguments in a single NUL token,
    // e.g. `S:\steamapps\common\Path of Exile 2\PathOfExileSteam.exe --nopatch`.
    let mut search_from = 0usize;
    while let Some(rel_idx) = find_ci(&trimmed[search_from..], b".exe") {
        let end = search_from + rel_idx + 4;
        let boundary_ok = end == trimmed.len()
            || trimmed[end].is_ascii_whitespace()
            || trimmed[end] == b'"'
            || trimmed[end] == b'\'';
        if boundary_ok {
            let candidate = basename_bytes(&trimmed[..end]);
            if bytes_in_list_ci(candidate, POE2_EXES) {
                return true;
            }
        }
        search_from = end;
    }

    false
}

fn token_looks_like_poe1_bytes(token: &[u8]) -> bool {
    if find_ci(token, b"appid=238960").is_some()
        || find_ci(token, b"compatdata/238960").is_some()
        || find_ci(token, b"compatdata\\238960").is_some()
    {
        return true;
    }
    // Reject explicit Path of Exile 1 directory segments (`.../Path of Exile/...`) while allowing
    // `Path of Exile 2`.
    for seg in token.split(|&b| b == b'/' || b == b'\\') {
        if trim_ascii_ws(seg).eq_ignore_ascii_case(b"path of exile") {
            return true;
        }
    }
    false
}

/// Returns `true` if a raw NUL-separated `/proc/<pid>/cmdline` buffer belongs to a real
/// Path of Exile 2 process (Steam Proton, Steam reaper AppId 2694490, Lutris, Heroic, or Wine).
pub fn cmdline_is_poe2(cmdline_bytes: &[u8]) -> bool {
    if cmdline_bytes.is_empty() {
        return false;
    }

    let mut tok_iter = cmdline_bytes.split(|&b| b == 0).filter(|s| !s.is_empty());
    let Some(argv0) = tok_iter.next() else {
        return false;
    };

    let argv0_base = basename_bytes(argv0);
    let is_reaper = argv0_base.eq_ignore_ascii_case(b"reaper");

    // Ultra-fast reject: every valid PoE 2 match either has `argv0 == reaper` (Steam AppId 2694490)
    // or contains a `PathOfExile*.exe` token. Reject 99.8% of unrelated Linux processes in one
    // byte scan before running basename / PoE 1 / `.exe` checks across all argv tokens.
    if !is_reaper && find_ci(cmdline_bytes, b"pathofexile").is_none() {
        return false;
    }

    if bytes_in_list_ci(argv0_base, REJECTED_ARGV0) {
        return false;
    }

    let mut reaper_appid_match = false;
    let mut any_poe2_exe = false;

    // Single pass over argv0 + remaining tokens (zero heap allocations).
    for (idx, tok) in std::iter::once(argv0).chain(tok_iter).enumerate() {
        let base = if idx == 0 {
            argv0_base
        } else {
            basename_bytes(tok)
        };
        // Never match our own overlay binary or vendored LuaJIT bridge even if wrapped.
        if base.eq_ignore_ascii_case(b"poe2-pob-overlay")
            || base.eq_ignore_ascii_case(b"pob_bridge.lua")
        {
            return false;
        }
        // Reject Path of Exile 1 processes (same .exe basenames, AppId=238960 or `Path of Exile` dir).
        if token_looks_like_poe1_bytes(tok) {
            return false;
        }
        if is_reaper {
            if idx > 0 && tok.eq_ignore_ascii_case(b"appid=2694490") {
                reaper_appid_match = true;
            }
        } else if !any_poe2_exe && token_is_poe2_exe_bytes(tok) {
            any_poe2_exe = true;
        }
    }

    // Steam reaper is authoritative: return true ONLY for PoE 2 (AppId=2694490), including when
    // launched via `poe2-pob-launch %command%`, and false immediately for all other games.
    if is_reaper {
        return reaper_appid_match;
    }

    if !any_poe2_exe {
        return false;
    }

    if is_python_exe_bytes(argv0_base) && !is_proton_wrapper_bytes(cmdline_bytes) {
        return false;
    }

    true
}

/// Formats `/proc/<pid>/cmdline` into a 32-byte stack buffer with zero heap allocations.
fn format_proc_cmdline_path(pid: u32, buf: &mut [u8; 32]) -> &str {
    // Max u32 is 10 digits -> "/proc/" (6) + 10 + "/cmdline" (8) = 24 bytes <= 32.
    buf[..6].copy_from_slice(b"/proc/");
    let mut digits = [0u8; 10];
    let mut n = pid;
    let mut dlen = 0usize;
    if n == 0 {
        digits[0] = b'0';
        dlen = 1;
    } else {
        while n > 0 {
            digits[dlen] = b'0' + (n % 10) as u8;
            n /= 10;
            dlen += 1;
        }
    }
    let mut pos = 6;
    for i in (0..dlen).rev() {
        buf[pos] = digits[i];
        pos += 1;
    }
    buf[pos..pos + 8].copy_from_slice(b"/cmdline");
    pos += 8;
    // SAFETY: all written bytes are pure ASCII.
    unsafe { std::str::from_utf8_unchecked(&buf[..pos]) }
}

/// Checks `/proc/<pid>/cmdline` without allocating a `Vec` when cmdline fits in 4 KiB (99.9%+ of
/// Linux processes) and without calling `fstat` (which always reports 0 on `/proc`).
fn pid_matches_poe2(pid: u32, overflow_buf: &mut Vec<u8>) -> bool {
    let mut path_buf = [0u8; 32];
    let path = format_proc_cmdline_path(pid, &mut path_buf);
    let Ok(mut f) = fs::File::open(path) else {
        return false;
    };
    let mut stack_buf = [0u8; 4096];
    let first_n = loop {
        match f.read(&mut stack_buf) {
            Ok(0) => return false,
            Ok(n) => break n,
            Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return false,
        }
    };
    if first_n < stack_buf.len() {
        return cmdline_is_poe2(&stack_buf[..first_n]);
    }
    // Rare >4 KiB cmdline: spill into caller-owned reusable buffer.
    overflow_buf.clear();
    overflow_buf.extend_from_slice(&stack_buf[..first_n]);
    while overflow_buf.len() < MAX_CMDLINE_BYTES {
        match f.read(&mut stack_buf) {
            Ok(0) => break,
            Ok(n) => overflow_buf.extend_from_slice(&stack_buf[..n]),
            Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return false,
        }
    }
    cmdline_is_poe2(overflow_buf)
}

#[inline]
fn parse_ascii_u32(bytes: &[u8]) -> Option<u32> {
    if bytes.is_empty() || bytes.len() > 10 {
        return None;
    }
    let mut acc: u32 = 0;
    for &b in bytes {
        if !b.is_ascii_digit() {
            return None;
        }
        acc = acc.checked_mul(10)?.checked_add((b - b'0') as u32)?;
    }
    Some(acc)
}

/// Pure-Rust, zero-fork Linux `/proc` scan returning the confirmed Path of Exile 2 PID if running.
///
/// Uses an O(1) cached-PID fast path verified against `/proc/<pid>/cmdline` (immune to PID reuse)
/// and falls back to a zero-allocation `/proc` scan only when the cached PID exits or is unset.
fn find_poe2_pid() -> Option<u32> {
    let own_pid = std::process::id();
    let mut overflow_buf = Vec::new();

    // O(1) fast path: re-verify the last known PoE 2 PID before scanning all of `/proc`.
    let cached = CACHED_POE2_PID.load(Ordering::Relaxed);
    if cached != 0 && cached != own_pid {
        if pid_matches_poe2(cached, &mut overflow_buf) {
            return Some(cached);
        }
        let _ = CACHED_POE2_PID.compare_exchange(cached, 0, Ordering::Relaxed, Ordering::Relaxed);
    }

    let entries = fs::read_dir("/proc").ok()?;

    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = parse_ascii_u32(name.as_encoded_bytes()) else {
            continue;
        };
        if pid == own_pid || pid == cached {
            continue;
        }
        if pid_matches_poe2(pid, &mut overflow_buf) {
            CACHED_POE2_PID.store(pid, Ordering::Relaxed);
            return Some(pid);
        }
    }

    None
}

/// Pure-Rust, zero-fork Linux `/proc` scan returning `true` when Path of Exile 2 is running.
pub fn is_poe2_running() -> bool {
    find_poe2_pid().is_some()
}

fn next_absent_poll_interval(
    follow_game: bool,
    ever_seen_game: bool,
    absent_polls: u32,
) -> Duration {
    if ever_seen_game || follow_game {
        return POLL_INTERVAL;
    }
    match absent_polls {
        0 | 1 => Duration::from_secs(2),
        2 => Duration::from_secs(5),
        _ => Duration::from_secs(10),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PidfdWaitResult {
    Exited,
    Unsupported,
    Shutdown,
}

#[cfg(target_os = "linux")]
fn wait_for_pid_exit_pidfd(pid: u32) -> PidfdWaitResult {
    use std::ffi::{c_int, c_long, c_short, c_ulong};

    // Standardized across Linux architectures since kernel 5.3 (`__NR_pidfd_open = 434`).
    const SYS_PIDFD_OPEN: c_long = 434;
    const POLLIN: c_short = 0x0001;
    const ESRCH: i32 = 3;

    #[repr(C)]
    struct PollFd {
        fd: c_int,
        events: c_short,
        revents: c_short,
    }

    struct FdGuard(c_int);
    impl Drop for FdGuard {
        fn drop(&mut self) {
            // SAFETY: `self.0` is a valid file descriptor owned solely by this guard.
            unsafe {
                let _ = close(self.0);
            }
        }
    }

    unsafe extern "C" {
        fn syscall(num: c_long, ...) -> c_long;
        fn poll(fds: *mut PollFd, nfds: c_ulong, timeout: c_int) -> c_int;
        fn close(fd: c_int) -> c_int;
    }

    // SAFETY: `pidfd_open(pid, 0)` takes a PID and flags (0), returning a new fd or -1.
    let raw_fd = unsafe { syscall(SYS_PIDFD_OPEN, pid as c_long, 0 as c_long) as c_int };
    if raw_fd < 0 {
        let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
        return if errno == ESRCH {
            PidfdWaitResult::Exited
        } else {
            PidfdWaitResult::Unsupported
        };
    }
    let _guard = FdGuard(raw_fd);

    // Re-verify cmdline after opening pidfd to close any PID-reuse window.
    let mut overflow_buf = Vec::new();
    if !pid_matches_poe2(pid, &mut overflow_buf) {
        return PidfdWaitResult::Exited;
    }

    let mut pfd = PollFd {
        fd: raw_fd,
        events: POLLIN,
        revents: 0,
    };
    // Block with 0 CPU wakeups until the watched PoE 2 PID exits!
    loop {
        if crate::SHUTDOWN_REQUESTED.load(Ordering::Acquire) {
            return PidfdWaitResult::Shutdown;
        }
        // SAFETY: `pfd` points to 1 valid `PollFd` with an open pidfd.
        let rc = unsafe { poll(&mut pfd, 1, -1) };
        if rc < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return PidfdWaitResult::Unsupported;
        }
        if rc > 0 {
            return PidfdWaitResult::Exited;
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn wait_for_pid_exit_pidfd(_pid: u32) -> PidfdWaitResult {
    PidfdWaitResult::Unsupported
}

fn sleep_game_watch(total: Duration) -> bool {
    !crate::daemon::wait_for_shutdown_timeout(total)
}

#[derive(Debug, Clone)]
struct GameLifecycleState {
    follow_game: bool,
    exit_when_game_closes: bool,
    ever_seen_game: bool,
    missing_streak: u32,
}

impl GameLifecycleState {
    fn new(follow_game: bool, exit_when_game_closes: bool) -> Self {
        Self {
            follow_game,
            exit_when_game_closes,
            ever_seen_game: false,
            missing_streak: 0,
        }
    }

    fn step(&mut self, game_running: bool, elapsed_since_start: Duration) -> Option<&'static str> {
        if !self.follow_game && !self.exit_when_game_closes {
            return None;
        }

        if game_running {
            self.ever_seen_game = true;
            self.missing_streak = 0;
            return None;
        }

        if self.ever_seen_game {
            self.missing_streak = self.missing_streak.saturating_add(1);
            if self.missing_streak >= CLOSE_MISS_THRESHOLD {
                return Some("Path of Exile 2 closed");
            }
        } else if self.follow_game && elapsed_since_start >= FOLLOW_STARTUP_GRACE {
            return Some("Path of Exile 2 not running after startup grace");
        }

        None
    }
}

/// Spawns a lightweight background watcher that invokes `on_shutdown(reason)` when the
/// overlay daemon should exit cleanly in sync with Path of Exile 2's lifecycle.
///
/// If both `follow_game` and `exit_when_game_closes` are `false`, returns immediately
/// without spawning a thread.
pub fn start_game_lifecycle_watcher<F>(
    follow_game: bool,
    exit_when_game_closes: bool,
    on_shutdown: F,
) where
    F: FnOnce(&'static str) + Send + 'static,
{
    if !follow_game && !exit_when_game_closes {
        return;
    }

    let stack_bytes = if cfg!(debug_assertions) {
        512 * 1024
    } else {
        256 * 1024
    };
    let _ = thread::Builder::new()
        .name("game-watch".to_string())
        .stack_size(stack_bytes)
        .spawn(move || {
            let started_at = Instant::now();
            let mut state = GameLifecycleState::new(follow_game, exit_when_game_closes);
            let mut absent_polls: u32 = 0;
            let mut pidfd_supported = true;

            loop {
                if crate::SHUTDOWN_REQUESTED.load(Ordering::Acquire) {
                    return;
                }
                let found_pid = find_poe2_pid();
                let running = found_pid.is_some();
                if let Some(reason) = state.step(running, started_at.elapsed()) {
                    on_shutdown(reason);
                    return;
                }
                if let Some(pid) = found_pid {
                    absent_polls = 0;
                    if pidfd_supported {
                        match wait_for_pid_exit_pidfd(pid) {
                            PidfdWaitResult::Exited => {
                                let _ = CACHED_POE2_PID.compare_exchange(
                                    pid,
                                    0,
                                    Ordering::Relaxed,
                                    Ordering::Relaxed,
                                );
                                // Brief pause so Steam reaper -> game .exe handoff doesn't count
                                // as a close miss before the child process spawns.
                                if !sleep_game_watch(POLL_INTERVAL) {
                                    return;
                                }
                                continue;
                            }
                            PidfdWaitResult::Shutdown => return,
                            PidfdWaitResult::Unsupported => {
                                pidfd_supported = false;
                            }
                        }
                    }
                    if !sleep_game_watch(POLL_INTERVAL) {
                        return;
                    }
                } else {
                    absent_polls = absent_polls.saturating_add(1);
                    let wait = next_absent_poll_interval(
                        follow_game,
                        state.ever_seen_game,
                        absent_polls,
                    );
                    if !sleep_game_watch(wait) {
                        return;
                    }
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cmdline_matches_real_poe2_processes() {
        // Real Proton NUL-separated cmdline
        assert!(cmdline_is_poe2(
            b"S:\\steamapps\\common\\Path of Exile 2\\PathOfExileSteam.exe\0--nopatch\0"
        ));
        // Wine single-token cmdline with space-separated args
        assert!(cmdline_is_poe2(
            b"S:\\steamapps\\common\\Path of Exile 2\\PathOfExileSteam.exe --nopatch\0"
        ));
        // Standalone / Lutris / Heroic exe variants
        assert!(cmdline_is_poe2(
            b"C:\\Program Files\\Grinding Gear Games\\Path of Exile 2\\PathOfExile_x64.exe\0"
        ));
        assert!(cmdline_is_poe2(
            b"/usr/bin/wine64\0/home/user/Games/Path of Exile 2/PathOfExile.exe\0"
        ));
        assert!(cmdline_is_poe2(
            b"Z:\\games\\PathOfExile_x64Steam.exe\0"
        ));
        assert!(cmdline_is_poe2(b"Z:\\games\\PathOfExile_KG.exe\0"));
        assert!(cmdline_is_poe2(b"Z:\\games\\PathOfExile_x64_KG.exe\0"));
        // Steam reaper during launch before the game .exe spawns (including via poe2-pob-launch %command%)
        assert!(cmdline_is_poe2(
            b"/home/user/.local/share/Steam/ubuntu12_32/reaper\0SteamLaunch\0AppId=2694490\0--\0"
        ));
        assert!(cmdline_is_poe2(
            b"/home/user/.local/share/Steam/steamrt64/reaper\0SteamLaunch\0AppId=2694490\0--\0/home/user/.local/bin/poe2-pob-launch\0/home/user/.local/share/Steam/steamapps/common/Proton/proton\0waitforexitandrun\0/home/user/.local/share/Steam/steamapps/common/Path of Exile 2/PathOfExileSteam.exe\0"
        ));
        assert!(cmdline_is_poe2(b"reaper\0SteamLaunch\0AppId=2694490\0--"));
        // Proton python wrapper launching PoE 2
        assert!(cmdline_is_poe2(
            b"/usr/bin/python3\0/home/user/.local/share/Steam/steamapps/common/Proton - Experimental/proton\0waitforexitandrun\0/home/user/.local/share/Steam/steamapps/common/Path of Exile 2/PathOfExileSteam.exe\0--nopatch\0"
        ));
        // Epic Games Store binaries & umu-run / umu_run Python wrappers
        assert!(cmdline_is_poe2(b"Z:\\games\\PathOfExileEGS.exe\0"));
        assert!(cmdline_is_poe2(b"Z:\\games\\PathOfExile_x64EGS.exe\0"));
        assert!(cmdline_is_poe2(b"Z:\\games\\PathOfExile_EGS.exe\0"));
        assert!(cmdline_is_poe2(
            b"/usr/bin/python3\0/usr/bin/umu-run\0/home/user/Games/Path of Exile 2/PathOfExile_x64EGS.exe\0"
        ));
        assert!(cmdline_is_poe2(
            b"/usr/bin/python3\0/usr/local/bin/umu_run\0/home/user/Games/Path of Exile 2/PathOfExile_x64.exe\0"
        ));
    }

    #[test]
    fn absent_poll_backoff_ramps_2s_5s_10s_only_when_idle_absent() {
        assert_eq!(next_absent_poll_interval(false, false, 1), Duration::from_secs(2));
        assert_eq!(next_absent_poll_interval(false, false, 2), Duration::from_secs(5));
        assert_eq!(next_absent_poll_interval(false, false, 3), Duration::from_secs(10));
        assert_eq!(next_absent_poll_interval(false, false, 99), Duration::from_secs(10));
        // Active close debounce & --follow-game grace stay at 2s
        assert_eq!(next_absent_poll_interval(false, true, 5), Duration::from_secs(2));
        assert_eq!(next_absent_poll_interval(true, false, 5), Duration::from_secs(2));
    }

    #[test]
    fn cmdline_rejects_self_unrelated_tools_and_false_positives() {
        assert!(!cmdline_is_poe2(b""));
        assert!(!cmdline_is_poe2(b"\0\0"));
        assert!(!cmdline_is_poe2(b"poe2-pob-overlay\0--follow-game\0"));
        assert!(!cmdline_is_poe2(
            b"/home/user/.local/bin/poe2-pob-overlay\0PathOfExileSteam.exe\0"
        ));
        assert!(!cmdline_is_poe2(
            b"/usr/bin/luajit\0/home/user/.local/share/poe2-pob-overlay/lua/pob_bridge.lua\0"
        ));
        assert!(!cmdline_is_poe2(
            b"luajit\0pob_bridge.lua\0"
        ));
        assert!(!cmdline_is_poe2(
            b"/usr/lib/firefox/firefox\0https://www.pathofexile.com/trade2\0"
        ));
        assert!(!cmdline_is_poe2(
            b"firefox\0https://example.com/PathOfExileSteam.exe\0"
        ));
        assert!(!cmdline_is_poe2(
            b"/usr/bin/chromium\0https://www.pathofexile.com/trade2\0"
        ));
        assert!(!cmdline_is_poe2(b"grep\0PathOfExileSteam.exe\0"));
        assert!(!cmdline_is_poe2(b"rg\0PathOfExileSteam.exe\0"));
        assert!(!cmdline_is_poe2(b"bash\0-c\0PathOfExileSteam.exe\0"));
        assert!(!cmdline_is_poe2(b"/bin/sh\0-c\0PathOfExileSteam.exe\0"));
        assert!(!cmdline_is_poe2(b"code\0PathOfExileSteam.exe\0"));
        assert!(!cmdline_is_poe2(b"t3code\0PathOfExileSteam.exe\0"));
        assert!(!cmdline_is_poe2(
            b"/usr/bin/python3\0/tmp/test_e2e.py\0PathOfExileSteam.exe\0"
        ));
        assert!(!cmdline_is_poe2(b"Path of Building\0"));
        assert!(!cmdline_is_poe2(
            b"/home/user/.local/share/Steam/ubuntu12_32/reaper\0SteamLaunch\0AppId=238960\0--\0"
        ));
        // Real Path of Exile 1 reaper, Proton, and Wine cmdlines must NOT match PoE 2
        assert!(!cmdline_is_poe2(
            b"/home/user/.local/share/Steam/steamrt64/reaper\0SteamLaunch\0AppId=238960\0--\0/home/user/.local/share/Steam/steamapps/common/Path of Exile/PathOfExileSteam.exe\0"
        ));
        assert!(!cmdline_is_poe2(
            b"S:\\steamapps\\common\\Path of Exile\\PathOfExileSteam.exe\0--nopatch\0"
        ));
        assert!(!cmdline_is_poe2(
            b"/home/user/.local/bin/poe2-pob-launch\0/home/user/.local/share/Steam/steamapps/common/Path of Exile 2/PathOfExileSteam.exe\0"
        ));
        assert!(!cmdline_is_poe2(b"PathOfExileSteam.exe.bak\0"));
    }

    #[test]
    fn lifecycle_state_machine_debounce_grace_and_manual_mode() {
        // 1. Debounce after game is seen: 2 misses do NOT exit; recovery resets streak; 3 misses exit.
        let mut st = GameLifecycleState::new(true, true);
        assert_eq!(st.step(true, Duration::from_secs(0)), None);
        assert_eq!(st.step(false, Duration::from_secs(2)), None);
        assert_eq!(st.step(false, Duration::from_secs(4)), None);
        // Transient restart/handoff recovers on next tick
        assert_eq!(st.step(true, Duration::from_secs(6)), None);
        assert_eq!(st.missing_streak, 0);
        // Three continuous misses trigger clean shutdown
        assert_eq!(st.step(false, Duration::from_secs(8)), None);
        assert_eq!(st.step(false, Duration::from_secs(10)), None);
        assert_eq!(
            st.step(false, Duration::from_secs(12)),
            Some("Path of Exile 2 closed")
        );

        // 2. --follow-game startup grace: stays alive up to 24s, exits cleanly at >=25s if game never seen.
        let mut follow = GameLifecycleState::new(true, true);
        assert_eq!(follow.step(false, Duration::from_secs(0)), None);
        assert_eq!(follow.step(false, Duration::from_secs(10)), None);
        assert_eq!(follow.step(false, Duration::from_secs(24)), None);
        assert_eq!(
            follow.step(false, Duration::from_secs(25)),
            Some("Path of Exile 2 not running after startup grace")
        );

        // 3. Manual mode (!follow_game && exit_when_game_closes): waits indefinitely while game never seen,
        //    then exits cleanly once game is observed running and later closes.
        let mut manual = GameLifecycleState::new(false, true);
        assert_eq!(manual.step(false, Duration::from_secs(0)), None);
        assert_eq!(manual.step(false, Duration::from_secs(30)), None);
        assert_eq!(manual.step(false, Duration::from_secs(3600)), None);
        assert_eq!(manual.step(true, Duration::from_secs(3602)), None);
        assert_eq!(manual.step(false, Duration::from_secs(3604)), None);
        assert_eq!(manual.step(false, Duration::from_secs(3606)), None);
        assert_eq!(
            manual.step(false, Duration::from_secs(3608)),
            Some("Path of Exile 2 closed")
        );

        // 4. Always-on mode (!follow_game && !exit_when_game_closes): never exits.
        let mut always_on = GameLifecycleState::new(false, false);
        assert_eq!(always_on.step(true, Duration::from_secs(0)), None);
        assert_eq!(always_on.step(false, Duration::from_secs(10)), None);
        assert_eq!(always_on.step(false, Duration::from_secs(20)), None);
        assert_eq!(always_on.step(false, Duration::from_secs(30)), None);
    }

    #[test]
    fn proc_path_formatter_and_pid_parser_handle_boundaries() {
        let mut buf = [0u8; 32];
        assert_eq!(format_proc_cmdline_path(0, &mut buf), "/proc/0/cmdline");
        assert_eq!(format_proc_cmdline_path(1, &mut buf), "/proc/1/cmdline");
        assert_eq!(
            format_proc_cmdline_path(4_194_304, &mut buf),
            "/proc/4194304/cmdline"
        );
        assert_eq!(
            format_proc_cmdline_path(u32::MAX, &mut buf),
            "/proc/4294967295/cmdline"
        );

        assert_eq!(parse_ascii_u32(b"0"), Some(0));
        assert_eq!(parse_ascii_u32(b"123456"), Some(123456));
        assert_eq!(parse_ascii_u32(b"4294967295"), Some(u32::MAX));
        assert_eq!(parse_ascii_u32(b"4294967296"), None);
        assert_eq!(parse_ascii_u32(b""), None);
        assert_eq!(parse_ascii_u32(b"self"), None);
        assert_eq!(parse_ascii_u32(b"123a"), None);
    }
}
