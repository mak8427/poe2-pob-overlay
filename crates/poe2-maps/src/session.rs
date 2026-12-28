//! Zero-API, ToS-safe `Client.txt` Map Run Timer & Session Div/hr Tracker.
//!
//! Incrementally tails Path of Exile 2's local `Client.txt` using `(offset, inode/dev)`
//! so every poll reads strictly newly appended bytes (`< 0.1 ms`), gracefully handling
//! rotation, truncation, missing files, CRLF endings, and invalid UTF-8 bytes.
//!
//! Tracks map clear times (resuming the same map run across quick `<= 90s` hideout loot
//! dumps), deaths, level-ups, and passive `Ctrl+C` loot drop value with sliding-window
//! fingerprint deduplication and atomic `0600` JSON persistence.

use poe2_core::config::cache_dir;
use poe2_core::item_text::{parse_item_header, parse_stack_size};
use poe2_core::platform::time::{days_from_civil, now_epoch_secs};
use poe2_core::platform::{AtomicWriteOptions, atomic_write_file_with};
use poe2_core::text::contains_ascii_ci;
use poe2_price::economy::sanitize_league_filename;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fmt;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// Structured error type for map session persistence and validation.
#[derive(Debug)]
pub enum MapSessionError {
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    Json(serde_json::Error),
}

impl fmt::Display for MapSessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => {
                write!(
                    f,
                    "failed to persist map session {}: {source}",
                    path.display()
                )
            }
            Self::Json(source) => write!(f, "failed to serialize map session JSON: {source}"),
        }
    }
}

impl std::error::Error for MapSessionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Json(source) => Some(source),
        }
    }
}

impl From<serde_json::Error> for MapSessionError {
    fn from(source: serde_json::Error) -> Self {
        Self::Json(source)
    }
}
#[cfg(test)]
use std::fs::OpenOptions;
#[cfg(test)]
use std::io::Write;
#[cfg(test)]
use std::time::{SystemTime, UNIX_EPOCH};

/// Maximum completed map runs kept in rolling session history (strictly bounded RAM).
pub const MAX_COMPLETED_MAPS: usize = 50;
/// Maximum recent loot entries kept in rolling session history.
pub const MAX_NOTABLE_DROPS: usize = 40;
/// Re-entering the same map zone within this many seconds resumes the active map run.
pub const PORTAL_RESUME_WINDOW_SECS: u64 = 90;
/// Minimum active combat duration for a map run to count as a completed map.
pub const MIN_COMPLETED_MAP_SECS: u64 = 15;
/// Sliding deduplication window for passive `Ctrl+C` loot drop capture.
pub const DROP_DEDUP_WINDOW_SECS: u64 = 180;
/// Idle gap beyond which Hideout timers (and persisted live timers on process restart)
/// are cleared instead of poisoning `MAPS/HR`, `DIV/HR`, and `HO %` (30 minutes).
pub const STALE_LIVE_TIMER_SECS: u64 = 1800;
/// Idle gap beyond which an in-progress combat map / Trial run is cleared during a live
/// session (3 hours) so long 4-floor Sekhema & ESC-paused maps aren't dropped mid-run.
pub const STALE_ACTIVE_MAP_SECS: u64 = 3 * 3600;
const MAX_DEDUP_ENTRIES: usize = 256;
const MAX_READ_BYTES_PER_POLL: usize = 4 * 1024 * 1024;
const MAX_SESSION_FILE_BYTES: u64 = 16 * 1024 * 1024;

/// Reusable persistent `Client.txt` tail handle + line buffer (non-serialized, re-opened
/// automatically on clone, rotation, truncation, or path switch).
#[derive(Debug, Default)]
struct TailReader {
    path: PathBuf,
    reader: Option<BufReader<File>>,
    line_buf: Vec<u8>,
}

impl Clone for TailReader {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl TailReader {
    fn reset(&mut self) {
        self.reader = None;
        self.path.clear();
        self.line_buf.clear();
        if self.line_buf.capacity() > 16 * 1024 {
            self.line_buf.shrink_to(512);
        }
    }
}

/// High-level zone classification for PoE 2 map timing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ZoneKind {
    HideoutOrTown,
    CombatMap,
}

/// Parsed PoE 2 `Client.txt` event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientLogEvent {
    InstanceSeed {
        epoch_secs: u64,
        area_id: String,
        seed: u64,
    },
    ZoneEntered {
        epoch_secs: u64,
        zone: String,
        kind: ZoneKind,
    },
    PlayerDied {
        epoch_secs: u64,
        character: Option<String>,
    },
    LevelUp {
        epoch_secs: u64,
        character: String,
        level: u32,
    },
}

/// Currently running map instance.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActiveMapRun {
    pub zone: String,
    pub started_epoch: u64,
    pub resumed_epoch: u64,
    pub accumulated_secs: u64,
    pub deaths: u32,
    pub portal_trips: u32,
    pub loot_ex: f64,
    pub drops_count: usize,
    #[serde(default)]
    pub instance_seed: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct PausedMapRun {
    zone: String,
    started_epoch: u64,
    paused_at_epoch: u64,
    accumulated_secs: u64,
    deaths: u32,
    portal_trips: u32,
    loot_ex: f64,
    drops_count: usize,
    #[serde(default)]
    instance_seed: Option<u64>,
}

/// Finished map run stored in rolling session history.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompletedMapRun {
    pub zone: String,
    pub started_epoch: u64,
    pub completed_epoch: u64,
    pub duration_secs: u64,
    pub deaths: u32,
    pub portal_trips: u32,
    pub loot_ex: f64,
    pub drops_count: usize,
}

/// Passive `Ctrl+C` loot drop recorded during a mapping session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionLootEntry {
    pub item_name: String,
    pub base_name: String,
    pub stack_size: u64,
    pub value_ex: f64,
    pub zone: String,
    pub timestamp_epoch: u64,
}

/// Read-only HUD / CLI snapshot of the current mapping session.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MapSessionSnapshot {
    pub league: String,
    pub active_zone: String,
    pub in_map: bool,
    pub active_map_secs: u64,
    pub maps_completed: usize,
    pub maps_per_hour: f64,
    pub avg_map_secs: f64,
    pub hideout_pct: f64,
    pub deaths: u32,
    pub gross_ex: f64,
    pub gross_div: f64,
    pub ex_per_hour: f64,
    pub div_per_hour: f64,
    pub divine_exalt_rate: f64,
    pub drops_logged: usize,
    pub total_map_secs: u64,
    pub total_hideout_secs: u64,
    pub current_level: Option<u32>,
    pub recent_maps: Vec<CompletedMapRun>,
    pub notable_drops: Vec<SessionLootEntry>,
}

/// Incremental `Client.txt` session tracker with map timer, hideout portal resume,
/// passive `Ctrl+C` drop ledger, and atomic `0600` JSON persistence.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionTracker {
    pub league: String,
    #[serde(default)]
    pub character_name: Option<String>,
    pub divine_exalt_rate: f64,
    pub active_zone: String,
    pub active_map: Option<ActiveMapRun>,
    paused_map: Option<PausedMapRun>,
    hideout_since_epoch: Option<u64>,
    last_event_epoch: u64,
    pub completed_maps: VecDeque<CompletedMapRun>,
    completed_maps_total: usize,
    completed_map_secs_total: u64,
    pub total_map_secs: u64,
    pub total_hideout_secs: u64,
    pub total_deaths: u32,
    pub current_level: Option<u32>,
    pub session_loot_ex: f64,
    pub drops_logged: usize,
    pub notable_drops: VecDeque<SessionLootEntry>,
    #[serde(skip)]
    pending_instance_seed: Option<u64>,
    #[serde(skip)]
    recent_drop_fingerprints: VecDeque<(u64, u64)>,
    #[serde(skip)]
    log_offset: u64,
    #[cfg(unix)]
    #[serde(skip)]
    log_ino_dev: Option<(u64, u64)>,
    #[serde(skip)]
    tail: TailReader,
}

impl Default for SessionTracker {
    fn default() -> Self {
        Self {
            league: "Standard".to_string(),
            character_name: None,
            divine_exalt_rate: 100.0,
            active_zone: String::new(),
            active_map: None,
            paused_map: None,
            hideout_since_epoch: None,
            last_event_epoch: 0,
            completed_maps: VecDeque::new(),
            completed_maps_total: 0,
            completed_map_secs_total: 0,
            total_map_secs: 0,
            total_hideout_secs: 0,
            total_deaths: 0,
            current_level: None,
            session_loot_ex: 0.0,
            drops_logged: 0,
            notable_drops: VecDeque::new(),
            pending_instance_seed: None,
            recent_drop_fingerprints: VecDeque::new(),
            log_offset: 0,
            #[cfg(unix)]
            log_ino_dev: None,
            tail: TailReader::default(),
        }
    }
}

impl SessionTracker {
    pub fn new(league: impl Into<String>, divine_exalt_rate: f64) -> Self {
        Self {
            league: league.into(),
            divine_exalt_rate: sanitize_div_rate(divine_exalt_rate),
            ..Default::default()
        }
    }

    pub fn set_divine_exalt_rate(&mut self, rate: f64) {
        self.divine_exalt_rate = sanitize_div_rate(rate);
    }

    /// Sets an optional active character-name filter so party deaths & level-ups in
    /// `Client.txt` do not corrupt local stats when the character name is known.
    pub fn set_character_name(&mut self, name: Option<String>) {
        self.character_name = name.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    }

    fn matches_local_character(&self, event_char: Option<&str>) -> bool {
        let Some(expected) = self
            .character_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return true;
        };
        match event_char {
            // "You have died." has no character name and always refers to the local player.
            None => true,
            Some(actual) => actual.trim().eq_ignore_ascii_case(expected),
        }
    }

    /// Resets all session timers, maps, deaths, and loot totals while keeping the active
    /// league, character filter, currency rate, and `Client.txt` tail cursor intact.
    pub fn reset(&mut self) {
        self.active_zone.clear();
        self.active_map = None;
        self.paused_map = None;
        self.hideout_since_epoch = None;
        self.last_event_epoch = 0;
        self.pending_instance_seed = None;
        self.completed_maps.clear();
        self.completed_maps_total = 0;
        self.completed_map_secs_total = 0;
        self.total_map_secs = 0;
        self.total_hideout_secs = 0;
        self.total_deaths = 0;
        self.current_level = None;
        self.session_loot_ex = 0.0;
        self.drops_logged = 0;
        self.notable_drops.clear();
        self.recent_drop_fingerprints.clear();
    }

    /// Seeks the tail cursor to the current end of `log_path` so startup never replays
    /// historical `Client.txt` sessions. Safe if `log_path` does not exist yet.
    pub fn seek_to_end(&mut self, log_path: &Path) {
        self.tail.reset();
        if let Ok(meta) = fs::metadata(log_path) {
            self.log_offset = meta.len();
            self.tail.path.push(log_path);
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                self.log_ino_dev = Some((meta.ino(), meta.dev()));
            }
        } else {
            self.log_offset = 0;
            #[cfg(unix)]
            {
                self.log_ino_dev = None;
            }
        }
    }

    /// Clears stale live Hideout/Map timers whenever `now_epoch` exceeds the live idle
    /// thresholds ([`STALE_LIVE_TIMER_SECS`] = 30 min for hideout/paused maps,
    /// [`STALE_ACTIVE_MAP_SECS`] = 3 hours for an active combat map/trial), preventing
    /// overnight restarts or long AFK gaps from poisoning `MAPS/HR`, `DIV/HR`, or `HO %`.
    pub fn clear_stale_live_timers(&mut self, now_epoch: u64) {
        let _ = self.clear_stale_live_timers_changed(now_epoch);
    }

    fn clear_stale_live_timers_changed(&mut self, now_epoch: u64) -> bool {
        self.clear_stale_live_timers_with_caps(
            now_epoch,
            STALE_LIVE_TIMER_SECS,
            STALE_ACTIVE_MAP_SECS,
        )
    }

    fn clear_stale_live_timers_on_load(&mut self, now_epoch: u64) -> bool {
        // On process restart / cross-session reload, cap both hideout and active combat runs at 30 min.
        self.clear_stale_live_timers_with_caps(
            now_epoch,
            STALE_LIVE_TIMER_SECS,
            STALE_LIVE_TIMER_SECS,
        )
    }

    fn clear_stale_live_timers_with_caps(
        &mut self,
        now_epoch: u64,
        hideout_cap_secs: u64,
        active_map_cap_secs: u64,
    ) -> bool {
        if self.last_event_epoch == 0 {
            return false;
        }
        let gap = now_epoch.saturating_sub(self.last_event_epoch);
        let mut changed = false;
        if gap > hideout_cap_secs {
            if self.hideout_since_epoch.take().is_some() {
                changed = true;
            }
            if let Some(paused) = self.paused_map.take() {
                changed = true;
                self.finalize_paused_map(paused);
            }
        }
        if gap > active_map_cap_secs
            && let Some(active) = self.active_map.take()
        {
            changed = true;
            self.active_zone.clear();
            if active.accumulated_secs >= MIN_COMPLETED_MAP_SECS {
                self.push_completed_map(CompletedMapRun {
                    zone: active.zone,
                    started_epoch: active.started_epoch,
                    completed_epoch: active.resumed_epoch.max(self.last_event_epoch),
                    duration_secs: active.accumulated_secs,
                    deaths: active.deaths,
                    portal_trips: active.portal_trips,
                    loot_ex: active.loot_ex,
                    drops_count: active.drops_count,
                });
            }
        }
        changed
    }

    /// Incrementally polls newly appended complete lines from `Client.txt` (`< 0.1 ms`
    /// when idle), reusing a persistent `BufReader<File>` + line buffer across ticks while
    /// handling rotation, truncation, CRLF, and non-UTF8 bytes cleanly.
    /// Returns the number of PoE 2 session events processed.
    pub fn poll_client_log(&mut self, log_path: &Path) -> usize {
        self.poll_client_log_with_cap(log_path, MAX_READ_BYTES_PER_POLL)
    }

    fn poll_client_log_with_cap(&mut self, log_path: &Path, max_read_bytes: usize) -> usize {
        let meta = match fs::metadata(log_path) {
            Ok(m) => m,
            Err(e) => {
                if e.kind() == std::io::ErrorKind::NotFound {
                    self.log_offset = 0;
                    #[cfg(unix)]
                    {
                        self.log_ino_dev = None;
                    }
                }
                self.tail.reset();
                return 0;
            }
        };
        let file_len = meta.len();

        #[cfg(unix)]
        let rotated = {
            use std::os::unix::fs::MetadataExt;
            let cur = (meta.ino(), meta.dev());
            let changed = self.log_ino_dev.is_some_and(|prev| prev != cur);
            self.log_ino_dev = Some(cur);
            changed
        };
        #[cfg(not(unix))]
        let rotated = !self.tail.path.as_os_str().is_empty() && self.tail.path != log_path;

        let path_changed = self.tail.path != log_path;
        if rotated || file_len < self.log_offset {
            self.log_offset = 0;
            self.tail.reset();
        } else if path_changed {
            self.tail.reset();
        }

        if file_len <= self.log_offset {
            return 0;
        }

        if self.tail.reader.is_none() {
            let mut file = match File::open(log_path) {
                Ok(f) => f,
                Err(e) => {
                    if e.kind() == std::io::ErrorKind::NotFound {
                        self.log_offset = 0;
                        #[cfg(unix)]
                        {
                            self.log_ino_dev = None;
                        }
                        self.tail.reset();
                    }
                    return 0;
                }
            };
            if file.seek(SeekFrom::Start(self.log_offset)).is_err() {
                return 0;
            }
            self.tail.path.clear();
            self.tail.path.push(log_path);
            self.tail.reader = Some(BufReader::new(file));
        }

        let cap = max_read_bytes.max(1);
        let mut bytes_read = 0usize;
        let mut events_processed = 0usize;

        // Temporarily take `tail` fields out so we can invoke `self.apply_event(...)` cleanly
        // without double-borrowing `self`, then always restore the persistent handle & buffer.
        let mut reader = self.tail.reader.take().expect("tail reader initialized");
        let mut line_buf = std::mem::take(&mut self.tail.line_buf);
        if line_buf.capacity() < 512 {
            line_buf.reserve(512 - line_buf.capacity());
        }

        let mut keep_reader = true;
        while bytes_read < cap {
            line_buf.clear();
            let remaining = (cap - bytes_read) as u64;
            match Read::take(&mut reader, remaining).read_until(b'\n', &mut line_buf) {
                Ok(0) => break,
                Ok(n) => {
                    if !line_buf.ends_with(b"\n") {
                        // Incomplete mid-write line — rewind stream back to `log_offset` so the
                        // next poll reads the full line once PoE 2 finishes flushing `\n`.
                        // If a single corrupted newline-free chunk fills the entire per-poll
                        // cap (`bytes_read == 0`), advance past it so we never livelock.
                        if (n as u64) >= remaining && bytes_read == 0 {
                            self.log_offset = self.log_offset.saturating_add(n as u64);
                        } else if reader.seek(SeekFrom::Start(self.log_offset)).is_err() {
                            keep_reader = false;
                        }
                        break;
                    }
                    self.log_offset = self.log_offset.saturating_add(n as u64);
                    bytes_read = bytes_read.saturating_add(n);

                    let line = String::from_utf8_lossy(&line_buf);
                    let parsed = if self.last_event_epoch > 0 {
                        parse_client_log_line_local_after(
                            &line,
                            self.last_event_epoch,
                            self.last_event_epoch,
                        )
                    } else {
                        let now = now_epoch_secs();
                        parse_client_log_line_local_near(&line, now, now)
                    };
                    if let Some(ev) = parsed {
                        self.apply_event(ev);
                        events_processed += 1;
                    }
                }
                Err(_) => {
                    keep_reader = false;
                    break;
                }
            }
        }

        line_buf.clear();
        if line_buf.capacity() > 16 * 1024 {
            line_buf.shrink_to(512);
        }
        self.tail.line_buf = line_buf;
        if keep_reader {
            self.tail.reader = Some(reader);
        }

        events_processed
    }

    /// Advances idle state (e.g., clearing stale overnight timers and finalizing a map
    /// that has been paused in Hideout for longer than [`PORTAL_RESUME_WINDOW_SECS`]).
    /// Returns `true` if any persisted session state changed.
    pub fn tick(&mut self, now_epoch: u64) -> bool {
        let mut changed = self.clear_stale_live_timers_changed(now_epoch);
        if let Some(paused) = self.paused_map.as_ref()
            && now_epoch.saturating_sub(paused.paused_at_epoch) > PORTAL_RESUME_WINDOW_SECS
            && let Some(finished) = self.paused_map.take()
        {
            self.finalize_paused_map(finished);
            changed = true;
        }
        changed
    }

    /// Zero-allocation change-detection key matching the HUD summary fields
    /// `(in_map, active_zone, maps_completed, deaths, drops_logged)` so periodic pollers
    /// can skip cloning full [`MapSessionSnapshot`] histories when state is unchanged.
    pub fn state_key(&self, now_epoch: u64) -> (bool, &str, usize, u32, usize) {
        let now = now_epoch.max(self.last_event_epoch);
        let stale_map = self.last_event_epoch > 0
            && now.saturating_sub(self.last_event_epoch) > STALE_ACTIVE_MAP_SECS;
        let in_map = !stale_map && self.active_map.is_some();
        let active_zone = if stale_map && self.active_map.is_some() {
            ""
        } else {
            self.active_zone.as_str()
        };
        (
            in_map,
            active_zone,
            self.completed_maps_total,
            self.total_deaths,
            self.drops_logged,
        )
    }

    /// Applies a single parsed [`ClientLogEvent`] to the map timer and session stats.
    pub fn apply_event(&mut self, event: ClientLogEvent) {
        // Ignore party member deaths/level-ups before touching timers or `last_event_epoch`.
        match &event {
            ClientLogEvent::PlayerDied { character, .. }
                if !self.matches_local_character(character.as_deref()) =>
            {
                return;
            }
            ClientLogEvent::LevelUp { character, .. }
                if !self.matches_local_character(Some(character.as_str())) =>
            {
                return;
            }
            _ => {}
        }

        let ev_epoch = match &event {
            ClientLogEvent::InstanceSeed { epoch_secs, .. }
            | ClientLogEvent::ZoneEntered { epoch_secs, .. }
            | ClientLogEvent::PlayerDied { epoch_secs, .. }
            | ClientLogEvent::LevelUp { epoch_secs, .. } => *epoch_secs,
        };
        self.clear_stale_live_timers(ev_epoch);
        match event {
            ClientLogEvent::InstanceSeed {
                epoch_secs, seed, ..
            } => {
                let ts = epoch_secs.max(self.last_event_epoch);
                self.last_event_epoch = ts;
                self.pending_instance_seed = Some(seed);
            }
            ClientLogEvent::ZoneEntered {
                epoch_secs,
                zone,
                kind,
            } => {
                let ts = epoch_secs.max(self.last_event_epoch);
                self.last_event_epoch = ts;
                self.handle_zone_entered(ts, zone, kind);
            }
            ClientLogEvent::PlayerDied { epoch_secs, .. } => {
                let ts = epoch_secs.max(self.last_event_epoch);
                self.last_event_epoch = ts;
                self.total_deaths = self.total_deaths.saturating_add(1);
                if let Some(ref mut map) = self.active_map {
                    map.deaths = map.deaths.saturating_add(1);
                }
            }
            ClientLogEvent::LevelUp {
                epoch_secs, level, ..
            } => {
                let ts = epoch_secs.max(self.last_event_epoch);
                self.last_event_epoch = ts;
                self.current_level = Some(level);
            }
        }
    }

    fn handle_zone_entered(&mut self, ts: u64, zone: String, kind: ZoneKind) {
        let current_seed = self.pending_instance_seed.take();
        match kind {
            ZoneKind::HideoutOrTown => {
                if let Some(active) = self.active_map.take() {
                    let seg = ts.saturating_sub(active.resumed_epoch);
                    self.total_map_secs = self.total_map_secs.saturating_add(seg);
                    self.paused_map = Some(PausedMapRun {
                        zone: active.zone,
                        started_epoch: active.started_epoch,
                        paused_at_epoch: ts,
                        accumulated_secs: active.accumulated_secs.saturating_add(seg),
                        deaths: active.deaths,
                        portal_trips: active.portal_trips,
                        loot_ex: active.loot_ex,
                        drops_count: active.drops_count,
                        instance_seed: active.instance_seed,
                    });
                } else if let Some(since) = self.hideout_since_epoch {
                    let seg = ts.saturating_sub(since);
                    self.total_hideout_secs = self.total_hideout_secs.saturating_add(seg);
                    // Also check if a previously paused map aged past the 90s resume window
                    self.tick(ts);
                }
                self.hideout_since_epoch = Some(ts);
                self.active_zone = zone;
            }
            ZoneKind::CombatMap => {
                if let Some(since) = self.hideout_since_epoch.take() {
                    let seg = ts.saturating_sub(since);
                    self.total_hideout_secs = self.total_hideout_secs.saturating_add(seg);
                }

                // If transitioning directly from one combat zone to another without hideout
                if let Some(prev) = self.active_map.take() {
                    let same_prev = prev.zone.eq_ignore_ascii_case(&zone)
                        && match (prev.instance_seed, current_seed) {
                            (Some(ps), Some(cs)) => ps == cs,
                            _ => true,
                        };
                    if same_prev {
                        // Same zone/instance re-entry (e.g. sub-arena or reconnect) — continue timer
                        self.active_map = Some(prev);
                        self.active_zone = zone;
                        return;
                    }
                    let seg = ts.saturating_sub(prev.resumed_epoch);
                    self.total_map_secs = self.total_map_secs.saturating_add(seg);
                    let total_dur = prev.accumulated_secs.saturating_add(seg);
                    if total_dur >= MIN_COMPLETED_MAP_SECS {
                        self.push_completed_map(CompletedMapRun {
                            zone: prev.zone,
                            started_epoch: prev.started_epoch,
                            completed_epoch: ts,
                            duration_secs: total_dur,
                            deaths: prev.deaths,
                            portal_trips: prev.portal_trips,
                            loot_ex: prev.loot_ex,
                            drops_count: prev.drops_count,
                        });
                    }
                }

                // Resume paused map only when instance seed matches (falling back to the 90s
                // same-name heuristic only when no instance seed was observed).
                if let Some(paused) = self.paused_map.take() {
                    let away_secs = ts.saturating_sub(paused.paused_at_epoch);
                    let can_resume = match (paused.instance_seed, current_seed) {
                        (Some(ps), Some(cs)) => ps == cs && paused.zone.eq_ignore_ascii_case(&zone),
                        (None, None) => {
                            paused.zone.eq_ignore_ascii_case(&zone)
                                && away_secs <= PORTAL_RESUME_WINDOW_SECS
                        }
                        _ => false,
                    };
                    if can_resume {
                        self.active_map = Some(ActiveMapRun {
                            zone: paused.zone,
                            started_epoch: paused.started_epoch,
                            resumed_epoch: ts,
                            accumulated_secs: paused.accumulated_secs,
                            deaths: paused.deaths,
                            portal_trips: paused.portal_trips.saturating_add(1),
                            loot_ex: paused.loot_ex,
                            drops_count: paused.drops_count,
                            instance_seed: paused.instance_seed.or(current_seed),
                        });
                        self.active_zone = zone;
                        return;
                    }
                    self.finalize_paused_map(paused);
                }

                self.active_map = Some(ActiveMapRun {
                    zone: zone.clone(),
                    started_epoch: ts,
                    resumed_epoch: ts,
                    accumulated_secs: 0,
                    deaths: 0,
                    portal_trips: 0,
                    loot_ex: 0.0,
                    drops_count: 0,
                    instance_seed: current_seed,
                });
                self.active_zone = zone;
            }
        }
    }

    fn finalize_paused_map(&mut self, paused: PausedMapRun) {
        if paused.accumulated_secs >= MIN_COMPLETED_MAP_SECS {
            self.push_completed_map(CompletedMapRun {
                zone: paused.zone,
                started_epoch: paused.started_epoch,
                completed_epoch: paused.paused_at_epoch,
                duration_secs: paused.accumulated_secs,
                deaths: paused.deaths,
                portal_trips: paused.portal_trips,
                loot_ex: paused.loot_ex,
                drops_count: paused.drops_count,
            });
        }
    }

    fn push_completed_map(&mut self, run: CompletedMapRun) {
        self.completed_maps_total = self.completed_maps_total.saturating_add(1);
        self.completed_map_secs_total = self
            .completed_map_secs_total
            .saturating_add(run.duration_secs);
        self.completed_maps.push_front(run);
        while self.completed_maps.len() > MAX_COMPLETED_MAPS {
            self.completed_maps.pop_back();
        }
    }

    /// Passively logs a `Ctrl+C` priced loot drop with sliding-window fingerprint deduplication.
    ///
    /// Returns `true` if the drop was logged, or `false` if it was invalid or a duplicate
    /// copy of the same item within [`DROP_DEDUP_WINDOW_SECS`].
    pub fn record_copied_drop(
        &mut self,
        item_name: &str,
        base_name: &str,
        mods_signature: &str,
        stack_size: u64,
        value_ex: f64,
        now_epoch: u64,
    ) -> bool {
        let clean_name = item_name.trim();
        let clean_base = base_name.trim();
        let qty = stack_size.max(1);
        let fp = drop_fingerprint(clean_name, clean_base, mods_signature, qty);
        self.record_copied_drop_with_fp(clean_name, clean_base, qty, fp, value_ex, now_epoch)
    }

    fn record_copied_drop_with_fp(
        &mut self,
        clean_name: &str,
        clean_base: &str,
        qty: u64,
        fp: u64,
        value_ex: f64,
        now_epoch: u64,
    ) -> bool {
        self.tick(now_epoch);
        if !value_ex.is_finite() || value_ex <= 0.0 {
            return false;
        }
        if clean_name.is_empty() && clean_base.is_empty() {
            return false;
        }

        // Evict stale dedup entries outside the sliding window
        let cutoff = now_epoch.saturating_sub(DROP_DEDUP_WINDOW_SECS);
        while let Some(&(_, seen_ts)) = self.recent_drop_fingerprints.front() {
            if seen_ts < cutoff {
                self.recent_drop_fingerprints.pop_front();
            } else {
                break;
            }
        }
        if self
            .recent_drop_fingerprints
            .iter()
            .any(|&(seen_fp, _)| seen_fp == fp)
        {
            return false;
        }

        self.recent_drop_fingerprints.push_back((fp, now_epoch));
        while self.recent_drop_fingerprints.len() > MAX_DEDUP_ENTRIES {
            self.recent_drop_fingerprints.pop_front();
        }

        self.session_loot_ex += value_ex;
        self.drops_logged = self.drops_logged.saturating_add(1);

        let drop_zone = if let Some(ref mut active) = self.active_map {
            active.loot_ex += value_ex;
            active.drops_count = active.drops_count.saturating_add(1);
            active.zone.clone()
        } else if let Some(ref mut paused) = self.paused_map {
            paused.loot_ex += value_ex;
            paused.drops_count = paused.drops_count.saturating_add(1);
            paused.zone.clone()
        } else if let Some(recent) = self.completed_maps.front_mut()
            && now_epoch.saturating_sub(recent.completed_epoch) <= 120
        {
            recent.loot_ex += value_ex;
            recent.drops_count = recent.drops_count.saturating_add(1);
            recent.zone.clone()
        } else {
            self.active_zone.clone()
        };

        let display_name = if !clean_name.is_empty() {
            clean_name.to_string()
        } else {
            clean_base.to_string()
        };

        self.notable_drops.push_front(SessionLootEntry {
            item_name: display_name,
            base_name: clean_base.to_string(),
            stack_size: qty,
            value_ex,
            zone: drop_zone,
            timestamp_epoch: now_epoch,
        });
        while self.notable_drops.len() > MAX_NOTABLE_DROPS {
            self.notable_drops.pop_back();
        }

        true
    }

    /// Convenience wrapper that extracts name, base, stack size, and modifier signature
    /// straight from PoE 2 `Ctrl+C` clipboard text without allocating an intermediate
    /// signature `String`.
    pub fn record_copied_drop_from_clipboard(
        &mut self,
        raw_text: &str,
        value_ex: f64,
        now_epoch: u64,
    ) -> bool {
        let hdr = parse_item_header(raw_text);
        let stack = parse_stack_size(raw_text).unwrap_or(1).max(1);
        let clean_name = hdr.name.trim();
        let clean_base = hdr.base.trim();
        let fp = drop_fingerprint_from_clipboard(clean_name, clean_base, raw_text, stack);
        self.record_copied_drop_with_fp(clean_name, clean_base, stack, fp, value_ex, now_epoch)
    }

    /// Produces a finite, NaN-free [`MapSessionSnapshot`] at timestamp `now_epoch`.
    pub fn snapshot(&self, now_epoch: u64) -> MapSessionSnapshot {
        let now = now_epoch.max(self.last_event_epoch);
        let gap = if self.last_event_epoch > 0 {
            now.saturating_sub(self.last_event_epoch)
        } else {
            0
        };
        let stale_hideout = self.last_event_epoch > 0 && gap > STALE_LIVE_TIMER_SECS;
        let stale_map = self.last_event_epoch > 0 && gap > STALE_ACTIVE_MAP_SECS;

        let (in_map, active_map_secs, live_map_seg) = if stale_map {
            (false, 0, 0)
        } else {
            match self.active_map.as_ref() {
                Some(m) => {
                    let seg = now.saturating_sub(m.resumed_epoch);
                    (true, m.accumulated_secs.saturating_add(seg), seg)
                }
                None => (false, 0, 0),
            }
        };
        let live_hideout_seg = if stale_hideout {
            0
        } else {
            self.hideout_since_epoch
                .map_or(0, |since| now.saturating_sub(since))
        };

        let active_zone = if stale_map && self.active_map.is_some() {
            String::new()
        } else {
            self.active_zone.clone()
        };

        let total_map_secs = self.total_map_secs.saturating_add(live_map_seg);
        let total_hideout_secs = self.total_hideout_secs.saturating_add(live_hideout_seg);
        let total_session_secs = total_map_secs.saturating_add(total_hideout_secs);

        let maps_completed = self.completed_maps_total;
        let avg_map_secs = if maps_completed > 0 {
            finite_or_zero(self.completed_map_secs_total as f64 / maps_completed as f64)
        } else {
            0.0
        };

        let maps_per_hour = if total_session_secs > 0 && maps_completed > 0 {
            finite_or_zero((maps_completed as f64) * 3600.0 / (total_session_secs as f64))
        } else {
            0.0
        };

        let hideout_pct = if total_session_secs > 0 {
            finite_or_zero((total_hideout_secs as f64 / total_session_secs as f64) * 100.0)
                .clamp(0.0, 100.0)
        } else {
            0.0
        };

        let div_rate = sanitize_div_rate(self.divine_exalt_rate);
        let gross_ex = finite_or_zero(self.session_loot_ex).max(0.0);
        let gross_div = finite_or_zero(gross_ex / div_rate);
        let ex_per_hour = if total_session_secs > 0 {
            finite_or_zero(gross_ex * 3600.0 / (total_session_secs as f64))
        } else {
            0.0
        };
        let div_per_hour = finite_or_zero(ex_per_hour / div_rate);

        MapSessionSnapshot {
            league: self.league.clone(),
            active_zone,
            in_map,
            active_map_secs,
            maps_completed,
            maps_per_hour,
            avg_map_secs,
            hideout_pct,
            deaths: self.total_deaths,
            gross_ex,
            gross_div,
            ex_per_hour,
            div_per_hour,
            divine_exalt_rate: div_rate,
            drops_logged: self.drops_logged,
            total_map_secs,
            total_hideout_secs,
            current_level: self.current_level,
            recent_maps: self.completed_maps.iter().cloned().collect(),
            notable_drops: self.notable_drops.iter().cloned().collect(),
        }
    }

    /// Disk persistence path: `~/.cache/poe2-pob-overlay/map_session_<sanitized_league>.json`.
    pub fn path_for_league(league: &str) -> PathBuf {
        cache_dir().join(format!(
            "map_session_{}.json",
            sanitize_league_filename(league)
        ))
    }

    /// Atomically persists the session tracker JSON to `path` with `0600` permissions on Unix.
    pub fn save_to_path(&self, path: &Path) -> Result<(), MapSessionError> {
        let body = serde_json::to_string_pretty(self)?;
        atomic_write_file_with(path, body.as_bytes(), AtomicWriteOptions::PRIVATE).map_err(
            |source| MapSessionError::Io {
                path: path.to_path_buf(),
                source,
            },
        )?;
        Ok(())
    }

    /// Saves to `~/.cache/poe2-pob-overlay/map_session_<sanitized_league>.json`.
    pub fn save(&self) -> Result<PathBuf, MapSessionError> {
        let path = Self::path_for_league(&self.league);
        self.save_to_path(&path)?;
        Ok(path)
    }

    /// Loads a persisted session tracker from `path`, enforcing queue & file-size bounds on load.
    /// Corrupt UTF-8, oversized files, invalid JSON, or JSON missing a non-empty `"league"` field
    /// are logged and renamed to `<path>.corrupt.<epoch>.bak` so subsequent saves never silently
    /// destroy user history or overwrite `map_session_standard.json`.
    pub fn load_from_path(path: &Path) -> Option<Self> {
        let file = match File::open(path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
            Err(e) => {
                eprintln!(
                    "Warning: failed opening map session {}: {e}",
                    path.display()
                );
                return None;
            }
        };

        let meta_len = file.metadata().ok().map(|m| m.len());
        if meta_len.is_some_and(|len| len > MAX_SESSION_FILE_BYTES) {
            backup_corrupt_session_file(path, "file exceeds 16 MiB size cap");
            return None;
        }

        let cap = meta_len
            .map(|len| {
                (len as usize)
                    .min(MAX_SESSION_FILE_BYTES as usize)
                    .saturating_add(1)
            })
            .unwrap_or(0);
        let mut raw_bytes = Vec::with_capacity(cap);
        if let Err(e) = file
            .take(MAX_SESSION_FILE_BYTES.saturating_add(1))
            .read_to_end(&mut raw_bytes)
        {
            eprintln!(
                "Warning: failed reading map session {}: {e}",
                path.display()
            );
            return None;
        }
        if (raw_bytes.len() as u64) > MAX_SESSION_FILE_BYTES {
            backup_corrupt_session_file(path, "file exceeds 16 MiB size cap");
            return None;
        }

        let raw = match String::from_utf8(raw_bytes) {
            Ok(s) => s,
            Err(e) => {
                backup_corrupt_session_file(path, &format!("invalid UTF-8: {e}"));
                return None;
            }
        };

        #[derive(Deserialize)]
        struct LeaguePresence {
            league: Option<String>,
        }
        let has_valid_league = serde_json::from_str::<LeaguePresence>(&raw)
            .ok()
            .and_then(|p| p.league)
            .is_some_and(|l| !l.trim().is_empty());
        if !has_valid_league {
            backup_corrupt_session_file(path, "missing or empty \"league\" field");
            return None;
        }

        let mut parsed: Self = match serde_json::from_str(&raw) {
            Ok(s) => s,
            Err(e) => {
                backup_corrupt_session_file(path, &format!("invalid JSON: {e}"));
                return None;
            }
        };
        parsed.divine_exalt_rate = sanitize_div_rate(parsed.divine_exalt_rate);
        if !parsed.session_loot_ex.is_finite() || parsed.session_loot_ex < 0.0 {
            parsed.session_loot_ex = 0.0;
        }
        while parsed.completed_maps.len() > MAX_COMPLETED_MAPS {
            parsed.completed_maps.pop_back();
        }
        while parsed.notable_drops.len() > MAX_NOTABLE_DROPS {
            parsed.notable_drops.pop_back();
        }
        if parsed.completed_maps_total < parsed.completed_maps.len() {
            parsed.completed_maps_total = parsed.completed_maps.len();
        }
        let retained_map_secs: u64 = parsed
            .completed_maps
            .iter()
            .fold(0u64, |acc, run| acc.saturating_add(run.duration_secs));
        if parsed.completed_map_secs_total < retained_map_secs {
            parsed.completed_map_secs_total = retained_map_secs;
        }
        parsed.clear_stale_live_timers_on_load(now_epoch_secs());
        Some(parsed)
    }

    /// Loads the persisted session for `league`, or creates a fresh tracker,
    /// forcing `loaded.league` to match `league` so saves never target another league's file.
    pub fn load_or_default(league: &str, divine_exalt_rate: f64) -> Self {
        let path = Self::path_for_league(league);
        match Self::load_from_path(&path) {
            Some(mut loaded) => {
                loaded.league = league.to_string();
                loaded.set_divine_exalt_rate(divine_exalt_rate);
                if !loaded.session_loot_ex.is_finite() || loaded.session_loot_ex < 0.0 {
                    loaded.session_loot_ex = 0.0;
                }
                loaded.clear_stale_live_timers_on_load(now_epoch_secs());
                loaded
            }
            None => Self::new(league, divine_exalt_rate),
        }
    }
}

fn backup_corrupt_session_file(path: &Path, reason: &str) {
    let epoch = now_epoch_secs();
    let mut bak_os = path.as_os_str().to_os_string();
    bak_os.push(format!(".corrupt.{epoch}.bak"));
    let bak_path = PathBuf::from(bak_os);
    eprintln!(
        "Warning: corrupt map session at {} ({reason}); backing up to {}",
        path.display(),
        bak_path.display()
    );
    if let Err(rename_err) = fs::rename(path, &bak_path) {
        eprintln!(
            "Warning: failed backing up corrupt map session {} -> {}: {rename_err}",
            path.display(),
            bak_path.display()
        );
    }
}

// =============================================================================
// Client.txt Parsing, Zone Classification & Helpers
// =============================================================================

/// Classifies a PoE 2 zone name as a safe Hideout/Town hub or an active Combat/Map/Trial zone.
pub fn classify_zone(zone: &str) -> ZoneKind {
    let z = zone.trim();
    if z.is_empty() {
        return ZoneKind::HideoutOrTown;
    }
    if contains_ascii_ci(z, "hideout")
        || contains_ascii_ci(z, "encampment")
        || contains_ascii_ci(z, "refuge")
        || contains_ascii_ci(z, "caravan")
    {
        return ZoneKind::HideoutOrTown;
    }

    const SAFE_HUBS: &[&str] = &[
        "kingsmarch",
        "the kingsmarch",
        "the realmgate",
        "realmgate",
        "karui shores",
        "lioneye's watch",
        "the rogue harbour",
        "oriath",
        "the temple of chaos",
        "temple of chaos",
        "the khari bazaar",
        "khari bazaar",
        "the glade",
        "the well of souls",
        "well of souls",
    ];
    if SAFE_HUBS.iter().any(|h| z.eq_ignore_ascii_case(h)) {
        return ZoneKind::HideoutOrTown;
    }

    ZoneKind::CombatMap
}

/// Parses a single PoE 2 `Client.txt` line into a [`ClientLogEvent`] using deterministic
/// civil UTC timestamp parsing (ideal for pure unit tests and timezone-independent replay).
///
/// Rejects player chat lines (`@From`, `@To`, `#`, `$`, `%`, `&`) so chat messages
/// containing `"You have entered ..."` or `"has been slain."` can never spoof events.
pub fn parse_client_log_line(raw_line: &str, fallback_epoch: u64) -> Option<ClientLogEvent> {
    parse_client_log_line_with_tz(raw_line, fallback_epoch, LogTimestampMode::Utc)
}

/// Like [`parse_client_log_line`], converting PoE 2's OS-local wall-clock `Client.txt`
/// timestamp into UTC Unix seconds so live timers match `SystemTime::now()` in every timezone.
pub fn parse_client_log_line_local(raw_line: &str, fallback_epoch: u64) -> Option<ClientLogEvent> {
    let ref_epoch = if fallback_epoch > 0 {
        fallback_epoch
    } else {
        now_epoch_secs()
    };
    parse_client_log_line_local_near(raw_line, fallback_epoch, ref_epoch)
}

/// Like [`parse_client_log_line_local`], disambiguating DST fall-back repeated local hours
/// closest to `ref_epoch` (e.g. `now_epoch_secs()` for the first live event).
pub fn parse_client_log_line_local_near(
    raw_line: &str,
    fallback_epoch: u64,
    ref_epoch: u64,
) -> Option<ClientLogEvent> {
    parse_client_log_line_with_tz(
        raw_line,
        fallback_epoch,
        LogTimestampMode::LocalNear(ref_epoch),
    )
}

/// Like [`parse_client_log_line_local`], disambiguating DST fall-back repeated local hours
/// monotonically forward from `min_epoch` (e.g. `last_event_epoch` during sequential `Client.txt`
/// tailing/replay so gaps > 30m across fall-back never jump backward in time).
pub fn parse_client_log_line_local_after(
    raw_line: &str,
    fallback_epoch: u64,
    min_epoch: u64,
) -> Option<ClientLogEvent> {
    parse_client_log_line_with_tz(
        raw_line,
        fallback_epoch,
        LogTimestampMode::LocalAfter(min_epoch),
    )
}

#[derive(Clone, Copy)]
enum LogTimestampMode {
    Utc,
    LocalNear(u64),
    LocalAfter(u64),
}

fn parse_generating_level_seed(payload: &str) -> Option<(String, u64)> {
    let rest = payload.strip_prefix("Generating level ")?;
    let (_, after_area) = rest.split_once(" area \"")?;
    let (area_id, after_seed) = after_area.split_once("\" with seed ")?;
    let area_id = area_id.trim();
    if area_id.is_empty() {
        return None;
    }
    let seed_tok = after_seed.split_whitespace().next()?.trim_end_matches('.');
    let seed = seed_tok.parse::<u64>().ok()?;
    Some((area_id.to_string(), seed))
}

fn parse_client_log_line_with_tz(
    raw_line: &str,
    fallback_epoch: u64,
    tz_mode: LogTimestampMode,
) -> Option<ClientLogEvent> {
    let line = raw_line.trim_end_matches(['\r', '\n']).trim();
    if line.is_empty() {
        return None;
    }

    let (before_bracket, has_bracket, payload) =
        if let Some((before, after)) = line.split_once("] ") {
            (before, true, after.trim_start())
        } else if let Some((before, after)) = line.split_once(']') {
            (before, true, after.trim_start())
        } else {
            ("", false, line)
        };

    // Reject whisper/global/trade/party/guild chat lines before stripping `: `.
    let first_byte = payload.as_bytes().first().copied()?;
    if matches!(first_byte, b'@' | b'#' | b'$' | b'%' | b'&' | b'<') {
        return None;
    }

    // Defer local timezone conversion (`libc::mktime` / `stat("/etc/localtime")`)
    // strictly until AFTER a session event pattern matches.
    let parse_ts = || {
        match tz_mode {
            LogTimestampMode::Utc => parse_poe_log_timestamp(line),
            LogTimestampMode::LocalNear(ref_epoch) => {
                parse_poe_log_timestamp_local_near(line, ref_epoch)
            }
            LogTimestampMode::LocalAfter(min_epoch) => {
                parse_poe_log_timestamp_local_after(line, min_epoch)
            }
        }
        .unwrap_or(fallback_epoch)
    };

    // 0. Instance generation seed:
    // `[DEBUG Client N] Generating level <L> area "<id>" with seed <seed>`
    let is_debug_client = !has_bracket
        || before_bracket
            .rsplit_once('[')
            .is_some_and(|(_, tag)| tag.starts_with("DEBUG Client"));
    if is_debug_client && let Some((area_id, seed)) = parse_generating_level_seed(payload) {
        return Some(ClientLogEvent::InstanceSeed {
            epoch_secs: parse_ts(),
            area_id,
            seed,
        });
    }

    // PoE 2 system events in `[INFO Client N]` lines ALWAYS carry a leading `: ` prefix;
    // local town/area chat lines omit `: ` (e.g. `SomeTroll: Bob is now level 100`).
    let msg = if has_bracket {
        payload.strip_prefix(": ")?.trim()
    } else {
        payload.strip_prefix(": ").unwrap_or(payload).trim()
    };
    if msg.is_empty() {
        return None;
    }

    // 1. Zone entry: "You have entered <Zone>."
    if let Some(rest) = msg.strip_prefix("You have entered ") {
        let zone = rest.trim().trim_end_matches('.').trim();
        if !zone.is_empty() {
            let kind = classify_zone(zone);
            return Some(ClientLogEvent::ZoneEntered {
                epoch_secs: parse_ts(),
                zone: zone.to_string(),
                kind,
            });
        }
        return None;
    }

    // 2. Character death: "You have died.", "<Name> has been slain.", or "<Name> has committed suicide."
    if msg.eq_ignore_ascii_case("You have died.") || msg.eq_ignore_ascii_case("You have died") {
        return Some(ClientLogEvent::PlayerDied {
            epoch_secs: parse_ts(),
            character: None,
        });
    }
    if let Some(who) = msg
        .strip_suffix(" has been slain.")
        .or_else(|| msg.strip_suffix(" has been slain"))
        .or_else(|| msg.strip_suffix(" has committed suicide."))
        .or_else(|| msg.strip_suffix(" has committed suicide"))
    {
        let name = who.trim();
        if !name.is_empty() && !name.contains(':') {
            return Some(ClientLogEvent::PlayerDied {
                epoch_secs: parse_ts(),
                character: Some(name.to_string()),
            });
        }
    }

    // 3. Level up: "<Name> (<Class>) is now level <N>" or "<Name> is now level <N>"
    if let Some((left, right)) = msg.split_once(" is now level ")
        && !left.contains(':')
    {
        let lvl_digits: String = right
            .trim()
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        if let Ok(level) = lvl_digits.parse::<u32>()
            && (1..=100).contains(&level)
        {
            let character = left
                .split_once(" (")
                .map_or(left, |(n, _)| n)
                .trim()
                .to_string();
            if !character.is_empty() {
                return Some(ClientLogEvent::LevelUp {
                    epoch_secs: parse_ts(),
                    character,
                    level,
                });
            }
        }
    }

    None
}

fn parse_poe_log_civil(line: &str) -> Option<(i64, u32, u32, u64, u64, u64)> {
    let b = line.as_bytes();
    if b.len() < 19 {
        return None;
    }
    if b[4] != b'/' || b[7] != b'/' || b[10] != b' ' || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let year: i64 = line.get(0..4)?.parse().ok()?;
    let month: u32 = line.get(5..7)?.parse().ok()?;
    let day: u32 = line.get(8..10)?.parse().ok()?;
    let hour: u64 = line.get(11..13)?.parse().ok()?;
    let min: u64 = line.get(14..16)?.parse().ok()?;
    let sec: u64 = line.get(17..19)?.parse().ok()?;

    if !(1970..=2100).contains(&year)
        || !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || min > 59
        || sec > 59
    {
        return None;
    }

    Some((year, month, day, hour, min, sec))
}

/// Parses a leading `YYYY/MM/DD HH:MM:SS` PoE 2 `Client.txt` timestamp into deterministic
/// civil UTC Unix seconds.
pub fn parse_poe_log_timestamp(line: &str) -> Option<u64> {
    let (year, month, day, hour, min, sec) = parse_poe_log_civil(line)?;
    let days = days_from_civil(year, month, day);
    if days < 0 {
        return None;
    }
    Some((days as u64) * 86_400 + hour * 3600 + min * 60 + sec)
}

/// Parses a leading `YYYY/MM/DD HH:MM:SS` PoE 2 `Client.txt` timestamp written in OS local
/// wall-clock time into true UTC Unix seconds matching `SystemTime::now()`.
pub fn parse_poe_log_timestamp_local(line: &str) -> Option<u64> {
    parse_poe_log_timestamp_local_near(line, now_epoch_secs())
}

/// Parses a leading `YYYY/MM/DD HH:MM:SS` PoE 2 `Client.txt` local wall-clock timestamp into
/// UTC Unix seconds, disambiguating DST fall-back repeated hours closest to `ref_epoch`.
pub fn parse_poe_log_timestamp_local_near(line: &str, ref_epoch: u64) -> Option<u64> {
    let (year, month, day, hour, min, sec) = parse_poe_log_civil(line)?;
    local_civil_to_utc_epoch_near(year, month, day, hour, min, sec, ref_epoch)
}

/// Parses a leading `YYYY/MM/DD HH:MM:SS` PoE 2 `Client.txt` local wall-clock timestamp into
/// UTC Unix seconds, disambiguating DST fall-back repeated hours monotonically at or after
/// `min_epoch`.
pub fn parse_poe_log_timestamp_local_after(line: &str, min_epoch: u64) -> Option<u64> {
    let (year, month, day, hour, min, sec) = parse_poe_log_civil(line)?;
    local_civil_to_utc_epoch_after(year, month, day, hour, min, sec, min_epoch)
}

/// Converts a local civil wall-clock date/time (`YYYY-MM-DD HH:MM:SS`) into UTC Unix
/// seconds via [`poe2_core::platform::local_civil_to_utc_epoch_near`] anchored to now.
pub fn local_civil_to_utc_epoch(
    year: i64,
    month: u32,
    day: u32,
    hour: u64,
    min: u64,
    sec: u64,
) -> Option<u64> {
    local_civil_to_utc_epoch_near(year, month, day, hour, min, sec, now_epoch_secs())
}

/// Converts a local civil wall-clock date/time (`YYYY-MM-DD HH:MM:SS`) into UTC Unix
/// seconds via [`poe2_core::platform::local_civil_to_utc_epoch_near`], disambiguating DST
/// fall-back repeated hours against `ref_epoch`.
pub fn local_civil_to_utc_epoch_near(
    year: i64,
    month: u32,
    day: u32,
    hour: u64,
    min: u64,
    sec: u64,
    ref_epoch: u64,
) -> Option<u64> {
    let year_i32 = i32::try_from(year).ok()?;
    let hour_u32 = u32::try_from(hour).ok()?;
    let min_u32 = u32::try_from(min).ok()?;
    let sec_u32 = u32::try_from(sec).ok()?;
    poe2_core::platform::local_civil_to_utc_epoch_near(
        year_i32, month, day, hour_u32, min_u32, sec_u32, ref_epoch,
    )
}

/// Converts a local civil wall-clock date/time (`YYYY-MM-DD HH:MM:SS`) into UTC Unix
/// seconds via [`poe2_core::platform::local_civil_to_utc_epoch_after`], disambiguating DST
/// fall-back repeated hours monotonically at or after `min_epoch`.
pub fn local_civil_to_utc_epoch_after(
    year: i64,
    month: u32,
    day: u32,
    hour: u64,
    min: u64,
    sec: u64,
    min_epoch: u64,
) -> Option<u64> {
    let year_i32 = i32::try_from(year).ok()?;
    let hour_u32 = u32::try_from(hour).ok()?;
    let min_u32 = u32::try_from(min).ok()?;
    let sec_u32 = u32::try_from(sec).ok()?;
    poe2_core::platform::local_civil_to_utc_epoch_after(
        year_i32, month, day, hour_u32, min_u32, sec_u32, min_epoch,
    )
}

/// Deterministic 64-bit FNV-1a fingerprint over `(name, base, mods, stack_size)`.
fn drop_fingerprint(name: &str, base: &str, mods: &str, stack_size: u64) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut feed_str_ci = |s: &str| {
        for b in s.trim().bytes() {
            let lb = b.to_ascii_lowercase();
            h ^= u64::from(lb);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        h ^= 0xff;
        h = h.wrapping_mul(0x0100_0000_01b3);
    };
    feed_str_ci(name);
    feed_str_ci(base);
    feed_str_ci(mods);
    for b in stack_size.to_le_bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Streaming zero-allocation equivalent of [`drop_fingerprint`] for raw PoE 2 clipboard text
/// (feeds trimmed non-empty post-divider lines joined by `\n` directly into FNV-1a).
fn drop_fingerprint_from_clipboard(name: &str, base: &str, raw_text: &str, stack_size: u64) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut feed_byte = |b: u8| {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    };
    for s in [name, base] {
        for b in s.trim().bytes() {
            feed_byte(b.to_ascii_lowercase());
        }
        feed_byte(0xff);
    }
    let mut after_first_sep = false;
    let mut any_mod_line = false;
    for line in raw_text.lines() {
        let l = line.trim();
        if l.starts_with("--------") {
            after_first_sep = true;
            continue;
        }
        if after_first_sep && !l.is_empty() {
            if any_mod_line {
                feed_byte(b'\n');
            }
            for b in l.bytes() {
                feed_byte(b.to_ascii_lowercase());
            }
            any_mod_line = true;
        }
    }
    feed_byte(0xff);
    for b in stack_size.to_le_bytes() {
        feed_byte(b);
    }
    h
}

fn sanitize_div_rate(rate: f64) -> f64 {
    if rate.is_finite() && rate > 0.0 {
        rate
    } else {
        100.0
    }
}

fn finite_or_zero(v: f64) -> f64 {
    if v.is_finite() { v } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_test_path(tag: &str) -> PathBuf {
        let seq = poe2_core::platform::next_unique_id();
        std::env::temp_dir().join(format!(
            "poe2_maps_session_{}_{}_{}.tmp",
            tag,
            std::process::id(),
            seq
        ))
    }

    #[test]
    fn parses_poe2_client_log_lines_and_blocks_chat_spoofing() {
        let enter =
            "2026/04/12 19:42:10 123456 cff [INFO Client 1] : You have entered Blooming Field.\r\n";
        let ev = parse_client_log_line(enter, 0).unwrap();
        match ev {
            ClientLogEvent::ZoneEntered {
                zone,
                kind,
                epoch_secs,
            } => {
                assert_eq!(zone, "Blooming Field");
                assert_eq!(kind, ZoneKind::CombatMap);
                assert!(epoch_secs > 1_700_000_000);
            }
            _ => panic!("expected ZoneEntered"),
        }

        let ho =
            "2026/04/12 19:45:00 123456 cff [INFO Client 1] : You have entered Limestone Hideout.";
        assert_eq!(
            parse_client_log_line(ho, 0).map(|e| match e {
                ClientLogEvent::ZoneEntered { kind, .. } => kind,
                _ => panic!("expected ZoneEntered"),
            }),
            Some(ZoneKind::HideoutOrTown)
        );
        assert_eq!(classify_zone("Ziggurat Refuge"), ZoneKind::HideoutOrTown);
        assert_eq!(classify_zone("The Ardura Caravan"), ZoneKind::HideoutOrTown);
        assert_eq!(
            classify_zone("Clearfell Encampment"),
            ZoneKind::HideoutOrTown
        );
        assert_eq!(classify_zone("Trial of the Sekhemas"), ZoneKind::CombatMap);

        let death1 = "2026/04/12 19:46:12 123456 cff [INFO Client 1] : ExileTitan has been slain.";
        assert!(matches!(
            parse_client_log_line(death1, 0),
            Some(ClientLogEvent::PlayerDied { character: Some(ref c), .. }) if c == "ExileTitan"
        ));

        let death2 = "2026/04/12 19:46:15 123456 cff [INFO Client 1] : You have died.";
        assert!(matches!(
            parse_client_log_line(death2, 0),
            Some(ClientLogEvent::PlayerDied {
                character: None,
                ..
            })
        ));

        let lvl =
            "2026/04/12 19:47:00 123456 cff [INFO Client 1] : ExileTitan (Titan) is now level 93";
        assert!(matches!(
            parse_client_log_line(lvl, 0),
            Some(ClientLogEvent::LevelUp { ref character, level: 93, .. }) if character == "ExileTitan"
        ));

        // Chat spoofing MUST be ignored
        let fake_whisper = "2026/04/12 19:48:00 123456 cff [INFO Client 1] @From Troll: You have entered Blooming Field.";
        let fake_global =
            "2026/04/12 19:48:01 123456 cff [INFO Client 1] #Troll: ExileTitan has been slain.";
        assert_eq!(parse_client_log_line(fake_whisper, 0), None);
        assert_eq!(parse_client_log_line(fake_global, 0), None);
    }

    #[test]
    fn incremental_tailing_handles_appends_partial_lines_truncation_and_rotation() {
        let log_path = temp_test_path("tail");
        let rotated_path = temp_test_path("tail_old");

        // 1. Initial write with an incomplete trailing line
        fs::write(
            &log_path,
            "2026/04/12 10:00:00 1 1 [INFO Client 1] : You have entered Limestone Hideout.\r\n\
             2026/04/12 10:00:30 1 1 [INFO Client 1] : You have entered Sand",
        )
        .unwrap();

        let mut tracker = SessionTracker::new("Conquerors", 100.0);
        assert_eq!(tracker.poll_client_log(&log_path), 1);
        assert_eq!(tracker.active_zone, "Limestone Hideout");

        // 2. Finish flushing the partial line
        {
            let mut f = OpenOptions::new().append(true).open(&log_path).unwrap();
            f.write_all(b"spit.\r\n").unwrap();
        }
        assert_eq!(tracker.poll_client_log(&log_path), 1);
        assert_eq!(tracker.active_zone, "Sandspit");
        assert!(tracker.active_map.is_some());

        // Idle re-poll reads 0 bytes
        assert_eq!(tracker.poll_client_log(&log_path), 0);

        // 3. Log truncation (shorter file rewritten) resets offset cleanly
        fs::write(
            &log_path,
            "2026/04/12 10:03:00 1 1 [INFO Client 1] : Hero has been slain.\n",
        )
        .unwrap();
        assert_eq!(tracker.poll_client_log(&log_path), 1);
        assert_eq!(tracker.total_deaths, 1);

        // 4. Log rotation (rename old file + create brand-new inode with longer content)
        fs::rename(&log_path, &rotated_path).unwrap();
        fs::write(
            &log_path,
            "2026/04/12 10:04:00 1 1 [INFO Client 1] : You have entered Limestone Hideout.\n\
             2026/04/12 10:04:10 1 1 [INFO Client 1] : Hero (Deadeye) is now level 94\n",
        )
        .unwrap();
        assert_eq!(tracker.poll_client_log(&log_path), 2);
        assert_eq!(tracker.current_level, Some(94));

        // 5. Missing file returns 0 gracefully without panicking
        let _ = fs::remove_file(&log_path);
        let _ = fs::remove_file(&rotated_path);
        assert_eq!(tracker.poll_client_log(&log_path), 0);
    }

    #[test]
    fn hideout_portal_within_90s_resumes_same_map_and_distinct_map_completes_previous() {
        let mut t = SessionTracker::new("Conquerors", 120.0);

        // Start in hideout -> enter Blooming Field at t=100
        t.apply_event(ClientLogEvent::ZoneEntered {
            epoch_secs: 60,
            zone: "Limestone Hideout".into(),
            kind: ZoneKind::HideoutOrTown,
        });
        t.apply_event(ClientLogEvent::ZoneEntered {
            epoch_secs: 100,
            zone: "Blooming Field".into(),
            kind: ZoneKind::CombatMap,
        });

        // Port to hideout at t=200 (100s in map) to dump loot
        t.apply_event(ClientLogEvent::ZoneEntered {
            epoch_secs: 200,
            zone: "Limestone Hideout".into(),
            kind: ZoneKind::HideoutOrTown,
        });
        assert_eq!(t.completed_maps_total, 0);

        // Return to SAME map 45s later (t=245 <= 90s) -> MUST resume, NOT double-count!
        t.apply_event(ClientLogEvent::ZoneEntered {
            epoch_secs: 245,
            zone: "Blooming Field".into(),
            kind: ZoneKind::CombatMap,
        });
        assert_eq!(t.completed_maps_total, 0);
        assert_eq!(t.active_map.as_ref().unwrap().portal_trips, 1);
        assert_eq!(t.active_map.as_ref().unwrap().accumulated_secs, 100);

        // Die once inside map, finish at t=325 (total map time = 100 + 80 = 180s), return to Hideout
        t.apply_event(ClientLogEvent::PlayerDied {
            epoch_secs: 290,
            character: Some("Runner".into()),
        });
        t.apply_event(ClientLogEvent::ZoneEntered {
            epoch_secs: 325,
            zone: "Limestone Hideout".into(),
            kind: ZoneKind::HideoutOrTown,
        });

        // Enter a DISTINCT map (Sandspit) at t=355 -> completes Blooming Field cleanly!
        t.apply_event(ClientLogEvent::ZoneEntered {
            epoch_secs: 355,
            zone: "Sandspit".into(),
            kind: ZoneKind::CombatMap,
        });
        assert_eq!(t.completed_maps_total, 1);
        let first = t.completed_maps.front().unwrap();
        assert_eq!(first.zone, "Blooming Field");
        assert_eq!(first.duration_secs, 180);
        assert_eq!(first.deaths, 1);
        assert_eq!(first.portal_trips, 1);

        // Direct transition from Sandspit (after 120s >= 15s) to Savannah completes Sandspit
        t.apply_event(ClientLogEvent::ZoneEntered {
            epoch_secs: 475,
            zone: "Savannah".into(),
            kind: ZoneKind::CombatMap,
        });
        assert_eq!(t.completed_maps_total, 2);
        assert_eq!(t.completed_maps.front().unwrap().zone, "Sandspit");
        assert_eq!(t.completed_maps.front().unwrap().duration_secs, 120);

        // Short < 15s zone visit should NOT inflate completed_maps
        t.apply_event(ClientLogEvent::ZoneEntered {
            epoch_secs: 482,
            zone: "Crypt".into(),
            kind: ZoneKind::CombatMap,
        });
        assert_eq!(t.completed_maps_total, 2);
    }

    #[test]
    fn ctrl_c_drop_dedup_and_div_per_hour_math_are_exact_and_nan_free() {
        let mut t = SessionTracker::new("Conquerors", 100.0);

        // Zero elapsed time MUST NEVER produce NaN or Inf!
        let zero_snap = t.snapshot(0);
        assert!(zero_snap.maps_per_hour.is_finite() && zero_snap.maps_per_hour == 0.0);
        assert!(zero_snap.avg_map_secs.is_finite() && zero_snap.avg_map_secs == 0.0);
        assert!(zero_snap.hideout_pct.is_finite() && zero_snap.hideout_pct == 0.0);
        assert!(zero_snap.ex_per_hour.is_finite() && zero_snap.ex_per_hour == 0.0);
        assert!(zero_snap.div_per_hour.is_finite() && zero_snap.div_per_hour == 0.0);

        // Run a 15-minute (900s) session with 2 completed maps + 300s hideout + 250 Ex loot
        t.apply_event(ClientLogEvent::ZoneEntered {
            epoch_secs: 0,
            zone: "Limestone Hideout".into(),
            kind: ZoneKind::HideoutOrTown,
        });
        t.apply_event(ClientLogEvent::ZoneEntered {
            epoch_secs: 150,
            zone: "Savannah".into(),
            kind: ZoneKind::CombatMap,
        });

        let div_clip = "Item Class: Stackable Currency\nRarity: Currency\nDivine Orb\n--------\nStack Size: 2/20\n";
        assert!(t.record_copied_drop_from_clipboard(div_clip, 200.0, 200));
        // Pressing Ctrl+C a second time within 180s MUST be deduplicated!
        assert!(!t.record_copied_drop_from_clipboard(div_clip, 200.0, 205));

        // Different drop logs normally
        assert!(t.record_copied_drop("Exalted Orb", "", "", 50, 50.0, 210));
        // Invalid/zero values ignored
        assert!(!t.record_copied_drop("Trash", "", "", 1, 0.0, 211));
        assert!(!t.record_copied_drop("NaN", "", "", 1, f64::NAN, 212));

        t.apply_event(ClientLogEvent::ZoneEntered {
            epoch_secs: 450,
            zone: "Limestone Hideout".into(),
            kind: ZoneKind::HideoutOrTown,
        });
        t.apply_event(ClientLogEvent::ZoneEntered {
            epoch_secs: 600,
            zone: "Steaming Springs".into(),
            kind: ZoneKind::CombatMap,
        });
        t.apply_event(ClientLogEvent::ZoneEntered {
            epoch_secs: 900,
            zone: "Limestone Hideout".into(),
            kind: ZoneKind::HideoutOrTown,
        });
        // Wait >90s so Steaming Springs finalizes
        t.tick(1000);

        // Total map = 600s, hideout = 300s (0..150, 450..600) + 100s (900..1000) -> 1000s total
        let snap = t.snapshot(1000);
        assert_eq!(snap.maps_completed, 2);
        assert_eq!(snap.drops_logged, 2);
        assert!((snap.gross_ex - 250.0).abs() < 1e-6);
        assert!((snap.gross_div - 2.5).abs() < 1e-6);
        assert!((snap.avg_map_secs - 300.0).abs() < 1e-6);
        // 2 maps in 1000s = 7.2 maps/hr
        assert!((snap.maps_per_hour - 7.2).abs() < 1e-6);
        // 250 Ex in 1000s = 900 Ex/hr = 9.0 Div/hr
        assert!((snap.ex_per_hour - 900.0).abs() < 1e-6);
        assert!((snap.div_per_hour - 9.0).abs() < 1e-6);
        // Hideout = 400 / 1000 = 40%
        assert!((snap.hideout_pct - 40.0).abs() < 1e-6);

        // Reset clears stats while keeping league
        t.reset();
        let reset_snap = t.snapshot(1005);
        assert_eq!(reset_snap.maps_completed, 0);
        assert_eq!(reset_snap.gross_ex, 0.0);
        assert_eq!(reset_snap.league, "Conquerors");
    }

    #[test]
    fn league_path_sanitization_and_atomic_0600_persistence() {
        let safe_path = SessionTracker::path_for_league("../Evil / Conquerors: 2026!");
        let fname = safe_path.file_name().unwrap().to_str().unwrap();
        assert_eq!(fname, "map_session_evil_conquerors_2026.json");

        let mut tracker = SessionTracker::new("Conquerors of Wraeclast", 115.0);
        tracker.apply_event(ClientLogEvent::ZoneEntered {
            epoch_secs: 100,
            zone: "Savannah".into(),
            kind: ZoneKind::CombatMap,
        });
        tracker.record_copied_drop("Divine Orb", "", "", 1, 115.0, 120);
        tracker.apply_event(ClientLogEvent::ZoneEntered {
            epoch_secs: 280,
            zone: "Limestone Hideout".into(),
            kind: ZoneKind::HideoutOrTown,
        });
        tracker.tick(400);

        let path = temp_test_path("persist");
        tracker.save_to_path(&path).unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "map session file must have 0600 permissions");
        }

        let loaded = SessionTracker::load_from_path(&path).unwrap();
        assert_eq!(loaded.league, "Conquerors of Wraeclast");
        assert_eq!(loaded.completed_maps_total, 1);
        assert_eq!(loaded.drops_logged, 1);
        assert!((loaded.session_loot_ex - 115.0).abs() < 1e-6);

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn completed_maps_and_notable_drops_stay_strictly_bounded() {
        let mut t = SessionTracker::new("Standard", 100.0);
        let mut ts = 1000u64;
        for i in 0..70 {
            let zone = format!("MapZone{i}");
            t.apply_event(ClientLogEvent::ZoneEntered {
                epoch_secs: ts,
                zone,
                kind: ZoneKind::CombatMap,
            });
            ts += 60;
            t.record_copied_drop(&format!("Item {i}"), "Base", "", 1, 10.0, ts);
        }
        t.apply_event(ClientLogEvent::ZoneEntered {
            epoch_secs: ts + 60,
            zone: "Limestone Hideout".into(),
            kind: ZoneKind::HideoutOrTown,
        });
        t.tick(ts + 200);

        assert_eq!(t.completed_maps.len(), MAX_COMPLETED_MAPS);
        assert_eq!(t.completed_maps_total, 70);
        assert_eq!(t.notable_drops.len(), MAX_NOTABLE_DROPS);
        assert_eq!(t.drops_logged, 70);
    }

    #[test]
    fn seek_to_end_skips_old_history_and_handles_invalid_utf8_and_90s_timeout_reentry() {
        let log_path = temp_test_path("seek_utf8");
        fs::write(
            &log_path,
            "2026/04/11 08:00:00 1 1 [INFO Client 1] : You have entered Crypt.\n\
             2026/04/11 08:05:00 1 1 [INFO Client 1] : OldHero has been slain.\n",
        )
        .unwrap();

        let mut tracker = SessionTracker::new("Conquerors", 100.0);
        tracker.seek_to_end(&log_path);
        assert_eq!(tracker.poll_client_log(&log_path), 0);
        assert_eq!(tracker.total_deaths, 0);

        // Append raw non-UTF8 bytes followed by valid PoE 2 map lines
        {
            let mut f = OpenOptions::new().append(true).open(&log_path).unwrap();
            f.write_all(b"2026/04/12 12:00:00 1 1 [INFO Client 1] : \xff\xfe invalid\n")
                .unwrap();
            f.write_all(
                b"2026/04/12 12:00:10 1 1 [INFO Client 1] : You have entered Blooming Field.\n\
                  2026/04/12 12:02:10 1 1 [INFO Client 1] : You have entered Limestone Hideout.\n\
                  2026/04/12 12:04:00 1 1 [INFO Client 1] : You have entered Blooming Field.\n",
            )
            .unwrap();
        }
        assert_eq!(tracker.poll_client_log(&log_path), 3);
        // Away for 110s (> 90s) before re-entering Blooming Field -> completed first run, started fresh second run!
        assert_eq!(tracker.completed_maps_total, 1);
        assert_eq!(tracker.completed_maps.front().unwrap().duration_secs, 120);
        assert_eq!(tracker.active_map.as_ref().unwrap().portal_trips, 0);

        let _ = fs::remove_file(&log_path);
    }

    #[test]
    fn hideout_loot_dump_attributes_drop_to_paused_map() {
        let mut t = SessionTracker::new("Conquerors", 100.0);
        t.apply_event(ClientLogEvent::ZoneEntered {
            epoch_secs: 100,
            zone: "Savannah".into(),
            kind: ZoneKind::CombatMap,
        });
        t.apply_event(ClientLogEvent::ZoneEntered {
            epoch_secs: 220,
            zone: "Limestone Hideout".into(),
            kind: ZoneKind::HideoutOrTown,
        });
        // Player prices an item in hideout right after porting out (within 90s pause window)
        assert!(t.record_copied_drop("Perfect Jeweller's Orb", "", "", 1, 80.0, 235));
        t.apply_event(ClientLogEvent::ZoneEntered {
            epoch_secs: 250,
            zone: "Creek".into(),
            kind: ZoneKind::CombatMap,
        });
        let finished = t.completed_maps.front().unwrap();
        assert_eq!(finished.zone, "Savannah");
        assert!((finished.loot_ex - 80.0).abs() < 1e-6);
        assert_eq!(finished.drops_count, 1);
    }

    #[test]
    fn local_civil_to_utc_epoch_matches_system_clock_and_poll_avoids_tz_skew() {
        let now = now_epoch_secs();
        assert!(now > 1_700_000_000);

        // Format `now` in OS local wall-clock time (exactly how PoE 2 writes Client.txt)
        // and verify `local_civil_to_utc_epoch` + `poll_client_log` roundtrip cleanly to UTC!
        let (year, month, day, hour, min, sec) =
            poe2_core::platform::time::utc_epoch_to_local_civil(now)
                .expect("utc_epoch_to_local_civil must succeed for current epoch");
        let converted = local_civil_to_utc_epoch(
            i64::from(year),
            month,
            day,
            u64::from(hour),
            u64::from(min),
            u64::from(sec),
        )
        .expect("local_civil_to_utc_epoch must convert local wall clock");
        assert_eq!(
            converted, now,
            "local wall-clock roundtrip must match exact UTC epoch without timezone skew"
        );
        let local_stamp = format!("{year:04}/{month:02}/{day:02} {hour:02}:{min:02}:{sec:02}");

        let log_path = temp_test_path("local_tz");
        fs::write(
            &log_path,
            format!("{local_stamp} 1 1 [INFO Client 1] : You have entered Blooming Field.\n"),
        )
        .unwrap();

        let mut tracker = SessionTracker::new("Conquerors", 100.0);
        assert_eq!(tracker.poll_client_log(&log_path), 1);

        #[cfg(unix)]
        {
            // Snapshot 15s later MUST report exactly 15s elapsed (never +18,000s or frozen 0s!)
            let snap = tracker.snapshot(now + 15);
            assert!(snap.in_map);
            assert_eq!(snap.active_map_secs, 15);
            assert_eq!(snap.total_map_secs, 15);
        }

        let _ = fs::remove_file(&log_path);
    }

    #[test]
    fn poll_client_log_disambiguates_dst_fallback_repeated_hour_monotonically() {
        let fmt_stamp = |epoch: u64| -> String {
            let (y, m, d, hh, mm, ss) = poe2_core::platform::time::utc_epoch_to_local_civil(epoch)
                .expect("utc_epoch_to_local_civil");
            format!("{y:04}/{m:02}/{d:02} {hh:02}:{mm:02}:{ss:02}")
        };

        // Search 2024 in 1-hour steps for an OS-local DST fall-back repeated hour
        // (`civil(t) == civil(t + 3600)`). On non-DST zones (e.g. UTC), fall back to a
        // deterministic mid-year epoch so the sequential replay progression test still runs.
        let jan1_2024: u64 = 1_704_067_200;
        let fallback_start = (0..8784u64)
            .map(|h| jan1_2024 + h * 3600)
            .find(|&t| {
                poe2_core::platform::time::utc_epoch_to_local_civil(t)
                    == poe2_core::platform::time::utc_epoch_to_local_civil(t + 3600)
            })
            .unwrap_or(jan1_2024 + 4000 * 3600);

        // Simulate a real PoE 2 play session spanning across the DST fall-back boundary:
        // t0 (before repeated hour, unambiguous) -> t1 (first pass, 01:15 DST) ->
        // t2 (first pass, 01:50 DST) -> t3 (second pass, 01:10 STD — wall clock jumps back!) ->
        // t4 (second pass, 01:25 STD) -> t5 (after repeated hour, unambiguous).
        let t0 = fallback_start - 900; // -15m (unambiguous)
        let t1 = fallback_start + 900; // +15m (first repeated hour)
        let t2 = fallback_start + 3000; // +50m (first repeated hour)
        let t3 = fallback_start + 4200; // +70m (second repeated hour: +20m after t2!)
        let t4 = fallback_start + 5100; // +85m (second repeated hour: +15m after t3!)
        let t5 = fallback_start + 7500; // +125m (unambiguous)

        let log_contents = format!(
            "{s0} 1 1 [INFO Client 1] : You have entered Limestone Hideout.\n\
             {s1} 1 1 [INFO Client 1] : You have entered Blooming Field.\n\
             {s2} 1 1 [INFO Client 1] : You have entered Limestone Hideout.\n\
             {s3} 1 1 [INFO Client 1] : You have entered Savannah.\n\
             {s4} 1 1 [INFO Client 1] : You have entered Limestone Hideout.\n\
             {s5} 1 1 [INFO Client 1] : You have entered Willow.\n",
            s0 = fmt_stamp(t0),
            s1 = fmt_stamp(t1),
            s2 = fmt_stamp(t2),
            s3 = fmt_stamp(t3),
            s4 = fmt_stamp(t4),
            s5 = fmt_stamp(t5),
        );

        let log_path = temp_test_path("dst_fallback_replay");
        fs::write(&log_path, &log_contents).unwrap();

        let mut tracker = SessionTracker::new("Conquerors", 100.0);
        assert_eq!(tracker.poll_client_log(&log_path), 6);
        assert_eq!(
            tracker.last_event_epoch, t5,
            "last_event_epoch must track exact monotonic UTC epoch through DST fall-back"
        );
        // Map 1 (Blooming Field): t2 - t1 = 2100s; Map 2 (Savannah): t4 - t3 = 900s!
        assert_eq!(tracker.completed_maps.len(), 2);
        assert_eq!(tracker.completed_maps[0].zone, "Savannah");
        assert_eq!(tracker.completed_maps[0].duration_secs, t4 - t3);
        assert_eq!(tracker.completed_maps[1].zone, "Blooming Field");
        assert_eq!(tracker.completed_maps[1].duration_secs, t2 - t1);

        // Also verify direct `parse_poe_log_timestamp_local_near` resolves both sides of a repeated hour!
        let repeated_line_first = format!("{} 1 1 [INFO Client 1] : a", fmt_stamp(t1));
        let repeated_line_second = format!("{} 1 1 [INFO Client 1] : b", fmt_stamp(t1 + 3600));
        assert_eq!(
            parse_poe_log_timestamp_local_near(&repeated_line_first, t1 + 60),
            Some(t1)
        );
        assert_eq!(
            parse_poe_log_timestamp_local_near(&repeated_line_second, t1 + 3660),
            Some(t1 + 3600)
        );

        // Verify >30m gap across DST fall-back (e.g. :55 first pass -> :50 second pass = +55m):
        // symmetric `abs_diff` would jump -5m backward, while monotonic `poll_client_log` /
        // `parse_poe_log_timestamp_local_after` must advance +55m forward.
        let t_enter_late = fallback_start + 55 * 60; // :55 first pass
        let t_exit_late = fallback_start + 110 * 60; // :50 second pass (+55m later)
        let late_exit_line = format!("{} 1 1 [INFO Client 1] : exit", fmt_stamp(t_exit_late));
        assert_eq!(
            parse_poe_log_timestamp_local_after(&late_exit_line, t_enter_late),
            Some(t_exit_late)
        );
        let wide_gap_path = temp_test_path("dst_fallback_wide_gap");
        let wide_gap_contents = format!(
            "{s0} 1 1 [INFO Client 1] : You have entered Limestone Hideout.\n\
             {s1} 1 1 [INFO Client 1] : You have entered Blooming Field.\n\
             {s2} 1 1 [INFO Client 1] : You have entered Limestone Hideout.\n",
            s0 = fmt_stamp(t0),
            s1 = fmt_stamp(t_enter_late),
            s2 = fmt_stamp(t_exit_late),
        );
        fs::write(&wide_gap_path, &wide_gap_contents).unwrap();
        let mut wide_tracker = SessionTracker::new("Conquerors", 100.0);
        assert_eq!(wide_tracker.poll_client_log(&wide_gap_path), 3);
        assert_eq!(wide_tracker.last_event_epoch, t_exit_late);
        wide_tracker.tick(t_exit_late + PORTAL_RESUME_WINDOW_SECS + 1);
        assert_eq!(wide_tracker.completed_maps.len(), 1);
        assert_eq!(
            wide_tracker.completed_maps[0].duration_secs,
            t_exit_late - t_enter_late
        );

        let _ = fs::remove_file(&wide_gap_path);
        let _ = fs::remove_file(&log_path);
    }

    #[test]
    fn clear_stale_live_timers_prevents_overnight_idle_poisoning() {
        let mut t = SessionTracker::new("Conquerors", 100.0);
        // Complete one 300s map + 60s hideout, then stay in Hideout and close app overnight (20h).
        t.apply_event(ClientLogEvent::ZoneEntered {
            epoch_secs: 1000,
            zone: "Limestone Hideout".into(),
            kind: ZoneKind::HideoutOrTown,
        });
        t.apply_event(ClientLogEvent::ZoneEntered {
            epoch_secs: 1060,
            zone: "Savannah".into(),
            kind: ZoneKind::CombatMap,
        });
        t.record_copied_drop("Divine Orb", "", "", 1, 100.0, 1200);
        t.apply_event(ClientLogEvent::ZoneEntered {
            epoch_secs: 1360,
            zone: "Limestone Hideout".into(),
            kind: ZoneKind::HideoutOrTown,
        });
        t.tick(1500);
        assert_eq!(t.completed_maps_total, 1);
        assert_eq!(t.total_map_secs, 300);
        assert_eq!(t.total_hideout_secs, 60);

        // 20 hours (72,000s) later — snapshot, tick, and reload must NOT add 20h of Hideout!
        let next_day = 1360 + 72_000;
        let snap_before_tick = t.snapshot(next_day);
        assert_eq!(snap_before_tick.total_hideout_secs, 60);
        assert!(snap_before_tick.maps_per_hour > 5.0);
        assert!(snap_before_tick.div_per_hour > 5.0);
        assert!(snap_before_tick.hideout_pct < 25.0);

        t.tick(next_day);
        assert!(t.hideout_since_epoch.is_none());
        assert_eq!(t.total_hideout_secs, 60);

        // Also verify stale active_map is cleared without adding overnight duration on load_from_path
        let mut t_map = SessionTracker::new("Conquerors", 100.0);
        t_map.apply_event(ClientLogEvent::ZoneEntered {
            epoch_secs: 1000,
            zone: "Sandspit".into(),
            kind: ZoneKind::CombatMap,
        });
        let path = temp_test_path("overnight_map");
        t_map.save_to_path(&path).unwrap();
        let loaded = SessionTracker::load_from_path(&path).unwrap();
        assert!(
            loaded.active_map.is_none(),
            "stale persisted active_map must be cleared on load"
        );
        assert!(loaded.hideout_since_epoch.is_none());
        assert_eq!(loaded.total_map_secs, 0);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn poll_client_log_bounds_single_line_read_on_huge_newline_free_chunk() {
        let log_path = temp_test_path("bounded_read");
        // Write 600 bytes of corrupted newline-free data followed by a newline and a valid line
        let mut payload = vec![b'X'; 600];
        payload.push(b'\n');
        payload.extend_from_slice(
            b"2026/04/12 10:00:00 1 1 [INFO Client 1] : You have entered Blooming Field.\n",
        );
        fs::write(&log_path, &payload).unwrap();

        let mut tracker = SessionTracker::new("Conquerors", 100.0);
        // Poll 1 with 256-byte cap MUST NOT read more than 256 bytes!
        assert_eq!(tracker.poll_client_log_with_cap(&log_path, 256), 0);
        assert_eq!(tracker.log_offset, 256);
        assert!(tracker.active_zone.is_empty());

        // Subsequent polls drain the corrupted chunk safely and then parse the valid line cleanly!
        assert_eq!(tracker.poll_client_log_with_cap(&log_path, 256), 0);
        assert_eq!(tracker.log_offset, 512);
        assert_eq!(tracker.poll_client_log_with_cap(&log_path, 256), 1);
        assert_eq!(tracker.active_zone, "Blooming Field");

        // Verify a normal line straddling the cap boundary is NOT skipped or truncated
        let valid_line =
            b"2026/04/12 10:01:00 1 1 [INFO Client 1] : You have entered Limestone Hideout.\n";
        let valid_line2 = b"2026/04/12 10:02:00 1 1 [INFO Client 1] : Hero has been slain.\n";
        {
            let mut f = OpenOptions::new().append(true).open(&log_path).unwrap();
            f.write_all(valid_line).unwrap();
            f.write_all(valid_line2).unwrap();
        }
        // Cap fits line 1 (78 bytes) plus only part of line 2 -> reads line 1, preserves line 2 for next poll!
        assert_eq!(
            tracker.poll_client_log_with_cap(&log_path, valid_line.len() + 10),
            1
        );
        assert_eq!(tracker.active_zone, "Limestone Hideout");
        assert_eq!(tracker.total_deaths, 0);
        assert_eq!(tracker.poll_client_log_with_cap(&log_path, 256), 1);
        assert_eq!(tracker.total_deaths, 1);

        let _ = fs::remove_file(&log_path);
    }

    #[test]
    fn blocks_local_chat_levelup_spoofing_and_backs_up_corrupt_or_league_less_sessions() {
        // 1. Local town chat lines without `: ` or with `Sender:` MUST NEVER spoof LevelUp
        let local_spoof =
            "2026/04/12 19:48:05 123456 cff [INFO Client 1] SomeTroll: Bob is now level 100";
        let colon_spoof =
            "2026/04/12 19:48:05 123456 cff [INFO Client 1] : SomeTroll: Bob is now level 100";
        let local_zone_spoof =
            "2026/04/12 19:48:06 123456 cff [INFO Client 1] You have entered Blooming Field.";
        assert_eq!(parse_client_log_line(local_spoof, 0), None);
        assert_eq!(parse_client_log_line(colon_spoof, 0), None);
        assert_eq!(parse_client_log_line(local_zone_spoof, 0), None);

        // 2. Corrupt JSON, non-UTF-8 bytes, and missing `"league"` JSON are backed up to `.corrupt.<epoch>.bak`
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "poe2_session_corrupt_test_{}_{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();

        let p_bad_json = dir.join("map_session_a.json");
        fs::write(&p_bad_json, "{corrupt json").unwrap();
        assert!(SessionTracker::load_from_path(&p_bad_json).is_none());
        assert!(!p_bad_json.exists());

        let p_bad_utf8 = dir.join("map_session_b.json");
        fs::write(&p_bad_utf8, [0xffu8, 0xfe, 0x00, b'{']).unwrap();
        assert!(SessionTracker::load_from_path(&p_bad_utf8).is_none());
        assert!(!p_bad_utf8.exists());

        let p_missing_league = dir.join("map_session_c.json");
        fs::write(&p_missing_league, r#"{"total_deaths": 5}"#).unwrap();
        assert!(SessionTracker::load_from_path(&p_missing_league).is_none());
        assert!(
            !p_missing_league.exists(),
            "session file missing `league` must be backed up so it never overwrites map_session_standard.json"
        );

        let baks: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| n.contains(".corrupt.") && n.ends_with(".bak"))
            .collect();
        assert_eq!(
            baks.len(),
            3,
            "expected 3 corrupt backup files, got: {baks:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn state_key_and_tick_return_bool_match_snapshot_without_allocating() {
        let mut t = SessionTracker::new("Conquerors", 100.0);
        assert!(!t.tick(100));

        t.apply_event(ClientLogEvent::ZoneEntered {
            epoch_secs: 100,
            zone: "Savannah".into(),
            kind: ZoneKind::CombatMap,
        });
        let snap1 = t.snapshot(150);
        assert_eq!(
            t.state_key(150),
            (
                snap1.in_map,
                snap1.active_zone.as_str(),
                snap1.maps_completed,
                snap1.deaths,
                snap1.drops_logged,
            )
        );
        assert!(t.state_key(150).0);

        t.apply_event(ClientLogEvent::ZoneEntered {
            epoch_secs: 200,
            zone: "Limestone Hideout".into(),
            kind: ZoneKind::HideoutOrTown,
        });
        // Within 90s resume window -> tick does not finalize yet
        assert!(!t.tick(250));
        // Past 90s resume window -> tick finalizes and returns true!
        assert!(t.tick(300));
        assert!(!t.tick(305));
        assert_eq!(t.state_key(305).2, 1);

        // Verify streaming clipboard drop fingerprint matches explicit drop_fingerprint identically
        let clip = "Item Class: Rings\nRarity: Rare\nDoom Band\nRuby Ring\n--------\nItem Level: 82\n--------\n+90 to maximum Life\n+40% to Fire Resistance\n";
        let fp_stream = drop_fingerprint_from_clipboard("Doom Band", "Ruby Ring", clip, 1);
        let fp_ref = drop_fingerprint(
            "Doom Band",
            "Ruby Ring",
            "Item Level: 82\n+90 to maximum Life\n+40% to Fire Resistance",
            1,
        );
        assert_eq!(fp_stream, fp_ref);
    }

    #[test]
    fn instance_seed_distinguishes_same_name_maps_and_resumes_same_seed() {
        let log_path = temp_test_path("instance_seed");
        fs::write(
            &log_path,
            "\
2026/04/12 10:00:00 1 1 [DEBUG Client 1] Generating level 79 area \"MapBloomingField\" with seed 11111\n\
2026/04/12 10:00:01 1 1 [INFO Client 1] : You have entered Blooming Field.\n\
2026/04/12 10:01:41 1 1 [DEBUG Client 1] Generating level 60 area \"HideoutLimestone\" with seed 99999\n\
2026/04/12 10:01:42 1 1 [INFO Client 1] : You have entered Limestone Hideout.\n\
2026/04/12 10:02:10 1 1 [DEBUG Client 1] Generating level 79 area \"MapBloomingField\" with seed 11111\n\
2026/04/12 10:02:11 1 1 [INFO Client 1] : You have entered Blooming Field.\n\
2026/04/12 10:03:00 1 1 [DEBUG Client 1] Generating level 60 area \"HideoutLimestone\" with seed 99999\n\
2026/04/12 10:03:01 1 1 [INFO Client 1] : You have entered Limestone Hideout.\n\
2026/04/12 10:03:20 1 1 [DEBUG Client 1] Generating level 79 area \"MapBloomingField\" with seed 22222\n\
2026/04/12 10:03:21 1 1 [INFO Client 1] : You have entered Blooming Field.\n",
        )
        .unwrap();

        let mut tracker = SessionTracker::new("Conquerors", 100.0);
        assert_eq!(tracker.poll_client_log(&log_path), 10);
        // Same seed (11111) resumed -> portal_trips = 1; different seed (22222) within 20s completed run #1!
        assert_eq!(tracker.completed_maps_total, 1);
        let completed = tracker.completed_maps.front().unwrap();
        assert_eq!(completed.zone, "Blooming Field");
        assert_eq!(completed.portal_trips, 1);
        assert_eq!(completed.duration_secs, 101 + 50);
        let active = tracker.active_map.as_ref().unwrap();
        assert_eq!(active.zone, "Blooming Field");
        assert_eq!(active.instance_seed, Some(22222));
        assert_eq!(active.portal_trips, 0);

        // [INFO Client] chat cannot spoof Generating level
        let spoof = "2026/04/12 10:04:00 1 1 [INFO Client 1] Generating level 79 area \"MapX\" with seed 777";
        assert_eq!(parse_client_log_line(spoof, 0), None);

        let _ = fs::remove_file(&log_path);
    }

    #[test]
    fn stale_active_map_cap_allows_long_sekhema_and_clears_active_zone_when_expired() {
        let mut t = SessionTracker::new("Conquerors", 100.0);
        t.apply_event(ClientLogEvent::ZoneEntered {
            epoch_secs: 1000,
            zone: "Trial of the Sekhemas".into(),
            kind: ZoneKind::CombatMap,
        });

        // 75 minutes (> 30m hideout timeout, < 3h combat cap) must NOT drop an active Trial run!
        let mid_run = 1000 + 75 * 60;
        assert!(!t.tick(mid_run));
        assert!(t.active_map.is_some());
        assert_eq!(t.active_zone, "Trial of the Sekhemas");
        let snap_mid = t.snapshot(mid_run);
        assert!(snap_mid.in_map);
        assert_eq!(snap_mid.active_map_secs, 75 * 60);

        // Past 3h live cap: clears active_map AND clears active_zone!
        let expired = 1000 + STALE_ACTIVE_MAP_SECS + 60;
        assert!(t.tick(expired));
        assert!(t.active_map.is_none());
        assert!(t.active_zone.is_empty());

        // Process restart (`load_from_path`) still applies the 30-min cap and clears active_zone.
        let mut t_reload = SessionTracker::new("Conquerors", 100.0);
        let now = now_epoch_secs();
        t_reload.apply_event(ClientLogEvent::ZoneEntered {
            epoch_secs: now.saturating_sub(45 * 60),
            zone: "Sandspit".into(),
            kind: ZoneKind::CombatMap,
        });
        let path = temp_test_path("reload_stale_zone");
        t_reload.save_to_path(&path).unwrap();
        let loaded = SessionTracker::load_from_path(&path).unwrap();
        assert!(loaded.active_map.is_none());
        assert!(
            loaded.active_zone.is_empty(),
            "stale persisted active_zone must clear with active_map on reload"
        );
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn expanded_safe_hubs_suicide_deaths_and_character_filter() {
        for hub in [
            "The Temple of Chaos",
            "Temple of Chaos",
            "The Khari Bazaar",
            "Khari Bazaar",
            "The Glade",
            "The Well of Souls",
            "Well of Souls",
        ] {
            assert_eq!(classify_zone(hub), ZoneKind::HideoutOrTown, "hub: {hub}");
        }
        assert_eq!(classify_zone("Trial of Chaos"), ZoneKind::CombatMap);
        assert_eq!(classify_zone("Trial of the Sekhemas"), ZoneKind::CombatMap);

        let sui1 = "2026/04/12 19:46:12 1 1 [INFO Client 1] : ExileTitan has committed suicide.";
        let sui2 = "2026/04/12 19:46:13 1 1 [INFO Client 1] : ExileTitan has committed suicide";
        assert!(matches!(
            parse_client_log_line(sui1, 0),
            Some(ClientLogEvent::PlayerDied { character: Some(ref c), .. }) if c == "ExileTitan"
        ));
        assert!(matches!(
            parse_client_log_line(sui2, 0),
            Some(ClientLogEvent::PlayerDied { character: Some(ref c), .. }) if c == "ExileTitan"
        ));

        let mut t = SessionTracker::new("Conquerors", 100.0);
        t.set_character_name(Some("ExileTitan".into()));
        // Party member death & level-up are ignored
        t.apply_event(ClientLogEvent::PlayerDied {
            epoch_secs: 100,
            character: Some("PartyFriend".into()),
        });
        t.apply_event(ClientLogEvent::LevelUp {
            epoch_secs: 101,
            character: "PartyFriend".into(),
            level: 99,
        });
        assert_eq!(t.total_deaths, 0);
        assert_eq!(t.current_level, None);

        // Local character suicide, level-up, and nameless "You have died." are recorded
        t.apply_event(parse_client_log_line(sui1, 200).unwrap());
        t.apply_event(ClientLogEvent::PlayerDied {
            epoch_secs: 205,
            character: None,
        });
        t.apply_event(ClientLogEvent::LevelUp {
            epoch_secs: 210,
            character: "exiletitan".into(),
            level: 95,
        });
        assert_eq!(t.total_deaths, 2);
        assert_eq!(t.current_level, Some(95));
    }

    #[test]
    fn not_found_resets_log_offset_and_load_reconciles_completed_map_secs_and_drop_ticks() {
        // R11-13: deleting Client.txt resets log_offset so a newly created larger file is read from 0
        let log_path = temp_test_path("not_found_reset");
        let line1 = "2026/04/12 10:00:00 1 1 [INFO Client 1] : You have entered Savannah.\n";
        fs::write(&log_path, line1).unwrap();
        let mut tracker = SessionTracker::new("Conquerors", 100.0);
        assert_eq!(tracker.poll_client_log(&log_path), 1);
        assert_eq!(tracker.log_offset, line1.len() as u64);

        fs::remove_file(&log_path).unwrap();
        assert_eq!(tracker.poll_client_log(&log_path), 0);
        assert_eq!(tracker.log_offset, 0);

        let recreated = "\
2026/04/12 10:05:00 1 1 [INFO Client 1] : You have entered Blooming Field.\n\
2026/04/12 10:06:00 1 1 [INFO Client 1] : Hero has been slain.\n";
        assert!(recreated.len() > line1.len());
        fs::write(&log_path, recreated).unwrap();
        assert_eq!(tracker.poll_client_log(&log_path), 2);
        assert_eq!(tracker.active_zone, "Blooming Field");
        assert_eq!(tracker.total_deaths, 1);
        let _ = fs::remove_file(&log_path);

        // R11-16a: record_copied_drop ticks expired paused_map before attributing drop
        let mut dt = SessionTracker::new("Conquerors", 100.0);
        dt.apply_event(ClientLogEvent::ZoneEntered {
            epoch_secs: 100,
            zone: "Savannah".into(),
            kind: ZoneKind::CombatMap,
        });
        dt.apply_event(ClientLogEvent::ZoneEntered {
            epoch_secs: 200,
            zone: "Limestone Hideout".into(),
            kind: ZoneKind::HideoutOrTown,
        });
        // 300s later (>90s pause window and >120s post-completion grace): drop attributes to Hideout, not Savannah!
        assert!(dt.record_copied_drop("Divine Orb", "", "", 1, 100.0, 500));
        assert_eq!(dt.completed_maps_total, 1);
        assert_eq!(dt.completed_maps.front().unwrap().loot_ex, 0.0);
        assert_eq!(dt.notable_drops.front().unwrap().zone, "Limestone Hideout");

        // R11-16b: load_from_path reconciles completed_map_secs_total from completed_maps sum
        let reconcile_path = temp_test_path("reconcile_secs");
        fs::write(
            &reconcile_path,
            r#"{
                "league": "Conquerors",
                "completed_maps": [
                    {"zone":"Savannah","started_epoch":100,"completed_epoch":280,"duration_secs":180,"deaths":0,"portal_trips":0,"loot_ex":0.0,"drops_count":0},
                    {"zone":"Crypt","started_epoch":300,"completed_epoch":420,"duration_secs":120,"deaths":0,"portal_trips":0,"loot_ex":0.0,"drops_count":0}
                ],
                "completed_maps_total": 2,
                "completed_map_secs_total": 0
            }"#,
        )
        .unwrap();
        let loaded = SessionTracker::load_from_path(&reconcile_path).unwrap();
        let snap = loaded.snapshot(500);
        assert_eq!(snap.maps_completed, 2);
        assert!((snap.avg_map_secs - 150.0).abs() < 1e-6);
        let _ = fs::remove_file(&reconcile_path);
    }
}
