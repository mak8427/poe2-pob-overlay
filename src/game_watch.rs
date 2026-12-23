//! Zero-fork Linux `/proc` process watcher for Path of Exile 2 game-lifecycle management.
//!
//! Used by `poe2-pob-overlay` to:
//! - Check whether Path of Exile 2 is currently running (`is-game-running` CLI & `doctor`).
//! - Automatically shut down the daemon cleanly (exit code `0`) when Path of Exile 2 closes,
//!   or after a startup grace window when launched via `--follow-game` (`poe2-pob-overlay.path`).

use std::fs;
use std::thread;
use std::time::{Duration, Instant};

const POLL_INTERVAL: Duration = Duration::from_secs(2);
const CLOSE_MISS_THRESHOLD: u32 = 3;
const FOLLOW_STARTUP_GRACE: Duration = Duration::from_secs(25);

const POE2_EXES: &[&str] = &[
    "pathofexilesteam.exe",
    "pathofexile.exe",
    "pathofexile_x64steam.exe",
    "pathofexile_x64.exe",
    "pathofexile_kg.exe",
    "pathofexile_x64_kg.exe",
];

const REJECTED_ARGV0: &[&str] = &[
    "poe2-pob-overlay",
    "poe2-pob-launch",
    "luajit",
    "firefox",
    "firefox-bin",
    "librewolf",
    "zen-bin",
    "chrome",
    "chromium",
    "brave",
    "vivaldi",
    "opera",
    "msedge",
    "code",
    "codium",
    "t3code",
    "cursor",
    "zed",
    "bash",
    "sh",
    "zsh",
    "fish",
    "dash",
    "ash",
    "grep",
    "egrep",
    "fgrep",
    "rg",
    "ag",
    "awk",
    "gawk",
    "sed",
    "less",
    "cat",
    "head",
    "tail",
    "ps",
    "pgrep",
    "pkill",
    "htop",
    "btop",
    "top",
];

fn basename_lower(raw: &str) -> String {
    let trimmed = raw.trim_matches(|c: char| c.is_ascii_whitespace() || c == '"' || c == '\'');
    trimmed
        .rsplit(['/', '\\'])
        .find(|seg| !seg.is_empty())
        .unwrap_or("")
        .to_ascii_lowercase()
}

fn is_python_exe(base: &str) -> bool {
    if base == "python" {
        return true;
    }
    base.strip_prefix("python")
        .is_some_and(|rest| rest.as_bytes().first().is_some_and(u8::is_ascii_digit))
}

fn is_proton_wrapper(tokens: &[String]) -> bool {
    let has_proton = tokens.iter().skip(1).any(|t| basename_lower(t) == "proton");
    let has_run_verb = tokens.iter().skip(1).any(|t| {
        t.eq_ignore_ascii_case("waitforexitandrun") || t.eq_ignore_ascii_case("run")
    });
    has_proton && has_run_verb
}

fn token_is_poe2_exe(token: &str) -> bool {
    let trimmed = token.trim_matches(|c: char| c.is_ascii_whitespace() || c == '"' || c == '\'');
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("file://")
    {
        return false;
    }

    let direct_base = basename_lower(&lower);
    if POE2_EXES.contains(&direct_base.as_str()) {
        return true;
    }

    // Handle Wine/Proton merged command lines where argv[0] contains both the
    // Windows executable path and space-separated arguments in a single NUL token,
    // e.g. `S:\steamapps\common\Path of Exile 2\PathOfExileSteam.exe --nopatch`.
    let bytes = lower.as_bytes();
    let mut search_from = 0usize;
    while let Some(rel_idx) = lower[search_from..].find(".exe") {
        let end = search_from + rel_idx + 4;
        let boundary_ok = end == bytes.len()
            || bytes[end].is_ascii_whitespace()
            || bytes[end] == b'"'
            || bytes[end] == b'\'';
        if boundary_ok {
            let prefix = lower[..end]
                .trim_start_matches(|c: char| c.is_ascii_whitespace() || c == '"' || c == '\'');
            let candidate = basename_lower(prefix);
            if POE2_EXES.contains(&candidate.as_str()) {
                return true;
            }
        }
        search_from = end;
    }

    false
}

fn token_looks_like_poe1(token: &str) -> bool {
    let lower = token.to_ascii_lowercase();
    if lower.contains("appid=238960") || lower.contains("compatdata/238960") || lower.contains("compatdata\\238960") {
        return true;
    }
    // Reject explicit Path of Exile 1 directory segments (`.../Path of Exile/...`) while allowing
    // `Path of Exile 2`.
    for seg in lower.split(['/', '\\']) {
        if seg.trim() == "path of exile" {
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

    let tokens: Vec<String> = cmdline_bytes
        .split(|&b| b == 0)
        .filter(|slice| !slice.is_empty())
        .map(|slice| String::from_utf8_lossy(slice).into_owned())
        .collect();
    if tokens.is_empty() {
        return false;
    }

    let argv0_base = basename_lower(&tokens[0]);
    if REJECTED_ARGV0.contains(&argv0_base.as_str()) {
        return false;
    }

    // Never match our own overlay binary or vendored LuaJIT bridge even if wrapped.
    for tok in &tokens {
        let base = basename_lower(tok);
        if matches!(base.as_str(), "poe2-pob-overlay" | "pob_bridge.lua") {
            return false;
        }
    }

    // Reject Path of Exile 1 processes (same .exe basenames, AppId=238960 or `Path of Exile` dir).
    if tokens.iter().any(|tok| token_looks_like_poe1(tok)) {
        return false;
    }

    // Steam reaper is authoritative: return true ONLY for PoE 2 (AppId=2694490), including when
    // launched via `poe2-pob-launch %command%`, and false immediately for all other games.
    if argv0_base == "reaper" {
        return tokens
            .iter()
            .skip(1)
            .any(|t| t.eq_ignore_ascii_case("appid=2694490"));
    }

    if is_python_exe(&argv0_base) && !is_proton_wrapper(&tokens) {
        return false;
    }

    tokens.iter().any(|tok| token_is_poe2_exe(tok))
}

/// Pure-Rust, zero-fork Linux `/proc` scan returning `true` when Path of Exile 2 is running.
pub fn is_poe2_running() -> bool {
    let own_pid = std::process::id();
    let Ok(entries) = fs::read_dir("/proc") else {
        return false;
    };

    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if name_str.is_empty() || !name_str.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(pid) = name_str.parse::<u32>() else {
            continue;
        };
        if pid == own_pid {
            continue;
        }
        let cmdline_path = entry.path().join("cmdline");
        if let Ok(bytes) = fs::read(&cmdline_path)
            && cmdline_is_poe2(&bytes)
        {
            return true;
        }
    }

    false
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

    let _ = thread::Builder::new()
        .name("game-watch".to_string())
        .spawn(move || {
            let started_at = Instant::now();
            let mut state = GameLifecycleState::new(follow_game, exit_when_game_closes);

            loop {
                let running = is_poe2_running();
                if let Some(reason) = state.step(running, started_at.elapsed()) {
                    on_shutdown(reason);
                    return;
                }
                thread::sleep(POLL_INTERVAL);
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
}
