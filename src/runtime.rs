//! Owned daemon runtime state, phantom-tagged generation tokens, cooperative shutdown signaling,
//! and RAII concurrency/process guards.
//!
//! Replaces all process-wide mutable runtime `static` globals with explicit owned handles created
//! once in `main()` and passed cleanly to daemon threads, workers, HTTP server, watchers, and UI.

use crate::UiEvent;
use crate::config::{AppConfig, SyncConfig};
use crate::focus_watch::FocusTracker;
use crate::pob::{BridgeKiller, PobEngine};
use crate::ui::CdnWarmState;
use std::cmp::Ordering as CmpOrdering;
use std::fmt;
use std::fs;
use std::hash::{Hash, Hasher};
use std::marker::PhantomData;
use std::path::PathBuf;
use std::process::Child;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
#[cfg(test)]
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(unix)]
use std::io::Write as _;
#[cfg(unix)]
use std::os::fd::{AsFd, BorrowedFd};
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
#[cfg(unix)]
use std::os::unix::net::UnixStream;

// =============================================================================
// Phantom-Tagged Generation Tokens
// =============================================================================

pub(crate) struct PriceTag;
pub(crate) struct CraftTag;
pub(crate) struct ProfitVerifyTag;
pub(crate) struct SummaryProfitTag;
pub(crate) struct CraftPlanTag;
pub(crate) struct BenchPobTag;
pub(crate) struct DoctorTag;
pub(crate) struct GuideFetchTag;

/// Monotonic generation token phantom-tagged by request domain so tokens from different
/// subsystems can never be accidentally compared or passed across boundaries at compile time.
pub(crate) struct Generation<Tag> {
    raw: u64,
    _tag: PhantomData<fn() -> Tag>,
}

impl<Tag> Generation<Tag> {
    pub(crate) const ZERO: Self = Self {
        raw: 0,
        _tag: PhantomData,
    };

    #[inline]
    pub(crate) const fn from_raw(raw: u64) -> Self {
        Self {
            raw,
            _tag: PhantomData,
        }
    }

    #[cfg(test)]
    #[inline]
    pub(crate) const fn get(self) -> u64 {
        self.raw
    }

    #[inline]
    pub(crate) const fn is_zero(self) -> bool {
        self.raw == 0
    }
}

impl<Tag> Copy for Generation<Tag> {}

impl<Tag> Clone for Generation<Tag> {
    #[inline]
    fn clone(&self) -> Self {
        *self
    }
}

impl<Tag> PartialEq for Generation<Tag> {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.raw == other.raw
    }
}

impl<Tag> Eq for Generation<Tag> {}

impl<Tag> PartialOrd for Generation<Tag> {
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<CmpOrdering> {
        Some(self.cmp(other))
    }
}

impl<Tag> Ord for Generation<Tag> {
    #[inline]
    fn cmp(&self, other: &Self) -> CmpOrdering {
        self.raw.cmp(&other.raw)
    }
}

impl<Tag> Hash for Generation<Tag> {
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.raw.hash(state);
    }
}

impl<Tag> Default for Generation<Tag> {
    #[inline]
    fn default() -> Self {
        Self::ZERO
    }
}

impl<Tag> fmt::Debug for Generation<Tag> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Generation({})", self.raw)
    }
}

impl<Tag> fmt::Display for Generation<Tag> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.raw)
    }
}

/// Thread-safe, strictly monotonic counter producing [`Generation<Tag>`] tokens (`>= 1`).
pub(crate) struct GenerationCounter<Tag> {
    inner: Arc<AtomicU64>,
    _tag: PhantomData<fn() -> Tag>,
}

impl<Tag> GenerationCounter<Tag> {
    pub(crate) fn new() -> Self {
        Self {
            inner: Arc::new(AtomicU64::new(0)),
            _tag: PhantomData,
        }
    }

    /// Advances the counter and returns a strictly monotonic generation token (`>= 1`).
    #[inline]
    pub(crate) fn next(&self) -> Generation<Tag> {
        let next = self.inner.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
        Generation::from_raw(next)
    }

    /// Returns the most recently issued generation (or [`Generation::ZERO`] if none yet).
    #[inline]
    pub(crate) fn current(&self) -> Generation<Tag> {
        Generation::from_raw(self.inner.load(Ordering::Acquire))
    }

    /// Returns `true` iff `token` is non-zero and still matches the latest issued generation.
    #[inline]
    pub(crate) fn is_current(&self, token: Generation<Tag>) -> bool {
        !token.is_zero() && self.current() == token
    }

    /// Bumps the generation counter so every previously issued token is superseded.
    #[inline]
    pub(crate) fn invalidate(&self) -> Generation<Tag> {
        self.next()
    }
}

impl<Tag> Clone for GenerationCounter<Tag> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
            _tag: PhantomData,
        }
    }
}

impl<Tag> Default for GenerationCounter<Tag> {
    fn default() -> Self {
        Self::new()
    }
}

impl<Tag> fmt::Debug for GenerationCounter<Tag> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("GenerationCounter")
            .field(&self.inner.load(Ordering::Relaxed))
            .finish()
    }
}

/// Bundle of all 8 daemon cancellation/supersession generation counters.
#[derive(Debug, Clone, Default)]
pub(crate) struct DaemonGenerations {
    pub(crate) price: GenerationCounter<PriceTag>,
    pub(crate) craft: GenerationCounter<CraftTag>,
    pub(crate) profit_verify: GenerationCounter<ProfitVerifyTag>,
    pub(crate) summary_profit: GenerationCounter<SummaryProfitTag>,
    pub(crate) craft_plan: GenerationCounter<CraftPlanTag>,
    pub(crate) bench_pob: GenerationCounter<BenchPobTag>,
    pub(crate) doctor: GenerationCounter<DoctorTag>,
    pub(crate) guide_fetch: GenerationCounter<GuideFetchTag>,
}

// =============================================================================
// Cooperative Shutdown Signal (Atomic + Condvar + Unix Wake Pipe)
// =============================================================================

struct ShutdownInner {
    requested: AtomicBool,
    lock: Mutex<bool>,
    cv: Condvar,
    #[cfg(unix)]
    wake_pair: Option<(UnixStream, UnixStream)>,
}

/// Cooperative daemon shutdown signal uniting an atomic fast-path flag, a condvar for sleeping
/// background watchers, and a non-blocking Unix wake pipe so `poll(2)`/`PidFd::wait_exit` wakes
/// instantaneously on shutdown.
#[derive(Clone)]
pub(crate) struct ShutdownSignal {
    inner: Arc<ShutdownInner>,
}

impl Default for ShutdownSignal {
    fn default() -> Self {
        Self::new()
    }
}

impl ShutdownSignal {
    pub(crate) fn new() -> Self {
        #[cfg(unix)]
        let wake_pair = UnixStream::pair().ok().map(|(read_end, write_end)| {
            let _ = read_end.set_nonblocking(true);
            let _ = write_end.set_nonblocking(true);
            (read_end, write_end)
        });
        Self {
            inner: Arc::new(ShutdownInner {
                requested: AtomicBool::new(false),
                lock: Mutex::new(false),
                cv: Condvar::new(),
                #[cfg(unix)]
                wake_pair,
            }),
        }
    }

    #[inline]
    pub(crate) fn is_requested(&self) -> bool {
        self.inner.requested.load(Ordering::Acquire)
    }

    /// Requests shutdown idempotently, waking every condvar waiter and Unix `poll(2)` wake fd.
    pub(crate) fn request(&self) {
        let already = self.inner.requested.swap(true, Ordering::AcqRel);
        {
            let mut signaled = self.inner.lock.lock().unwrap_or_else(|e| e.into_inner());
            *signaled = true;
            self.inner.cv.notify_all();
        }
        #[cfg(unix)]
        if !already
            && let Some((_, ref write_end)) = self.inner.wake_pair
        {
            let mut writer = write_end;
            let _ = writer.write(&[1u8]);
        }
    }

    /// Sleeps up to `dur` in a single condvar wait (zero intermediate CPU wakeups), returning
    /// `true` immediately if shutdown is requested or `false` if `dur` elapsed without shutdown.
    pub(crate) fn wait_timeout(&self, dur: Duration) -> bool {
        if self.is_requested() {
            return true;
        }
        if dur.is_zero() {
            return self.is_requested();
        }
        let mut signaled = self.inner.lock.lock().unwrap_or_else(|e| e.into_inner());
        let Some(deadline) = Instant::now().checked_add(dur) else {
            while !*signaled && !self.is_requested() {
                signaled = self
                    .inner
                    .cv
                    .wait(signaled)
                    .unwrap_or_else(|e| e.into_inner());
            }
            return true;
        };
        loop {
            if *signaled || self.is_requested() {
                return true;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            let (guard, timeout_res) = self
                .inner
                .cv
                .wait_timeout(signaled, remaining)
                .unwrap_or_else(|e| e.into_inner());
            signaled = guard;
            if *signaled || self.is_requested() {
                return true;
            }
            if timeout_res.timed_out() && Instant::now() >= deadline {
                return false;
            }
        }
    }

    /// Read end of the Unix wake socketpair; becomes `POLLIN` as soon as [`Self::request`] fires.
    #[cfg(unix)]
    pub(crate) fn wake_fd(&self) -> Option<BorrowedFd<'_>> {
        self.inner
            .wake_pair
            .as_ref()
            .map(|(read_end, _)| read_end.as_fd())
    }
}

// =============================================================================
// Reusable RAII Concurrency & Process Guards
// =============================================================================

/// Bounded concurrency permit counter with RAII [`PermitGuard`] release on drop.
#[derive(Debug, Clone, Default)]
pub(crate) struct PermitCounter {
    active: Arc<AtomicUsize>,
}

#[derive(Debug)]
pub(crate) struct PermitGuard {
    active: Arc<AtomicUsize>,
}

impl PermitCounter {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn try_acquire(&self, max: usize) -> Option<PermitGuard> {
        let mut cur = self.active.load(Ordering::Acquire);
        loop {
            if cur >= max {
                return None;
            }
            match self.active.compare_exchange_weak(
                cur,
                cur + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    return Some(PermitGuard {
                        active: Arc::clone(&self.active),
                    });
                }
                Err(observed) => cur = observed,
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn active(&self) -> usize {
        self.active.load(Ordering::Acquire)
    }
}

impl Drop for PermitGuard {
    fn drop(&mut self) {
        self.active.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Single-flight in-progress flag with panic/unwind-safe RAII [`InFlightGuard`] reset on drop.
#[derive(Debug, Clone, Default)]
pub(crate) struct InFlightFlag {
    flag: Arc<AtomicBool>,
}

#[derive(Debug)]
pub(crate) struct InFlightGuard {
    flag: Arc<AtomicBool>,
}

impl InFlightFlag {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn try_enter(&self) -> Option<InFlightGuard> {
        self.flag
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| InFlightGuard {
                flag: Arc::clone(&self.flag),
            })
    }

    pub(crate) fn is_in_flight(&self) -> bool {
        self.flag.load(Ordering::Acquire)
    }
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        self.flag.store(false, Ordering::Release);
    }
}

/// Thread-safe slot owning an auxiliary long-lived child process (`wl-paste`, `swaymsg`) that can
/// be cleanly killed and reaped on restart or daemon shutdown.
#[derive(Debug, Clone, Default)]
pub(crate) struct ChildProcessSlot {
    slot: Arc<Mutex<Option<Child>>>,
}

impl ChildProcessSlot {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Replaces any tracked child, killing and reaping the previous child if one existed.
    pub(crate) fn replace(&self, child: Child) {
        let prev = {
            let mut guard = self.slot.lock().unwrap_or_else(|e| e.into_inner());
            guard.replace(child)
        };
        if let Some(mut old) = prev {
            let _ = old.kill();
            let _ = old.wait();
        }
    }

    /// Kills and reaps any currently tracked child process.
    pub(crate) fn kill_and_reap(&self) {
        let child = self.slot.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(mut c) = child {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

/// RAII Unix socket unlink guard that removes `path` on drop ONLY when the filesystem entry still
/// matches the original `(dev, ino)` bound by this daemon (preventing unlinking a newer daemon's
/// socket).
#[derive(Debug)]
pub(crate) struct SocketGuard {
    path: PathBuf,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
}

impl SocketGuard {
    #[cfg(unix)]
    pub(crate) fn from_bound_path(path: PathBuf) -> Option<Self> {
        let meta = fs::metadata(&path).ok()?;
        Some(Self {
            path,
            dev: meta.dev(),
            ino: meta.ino(),
        })
    }

    #[cfg(not(unix))]
    pub(crate) fn from_bound_path(path: PathBuf) -> Option<Self> {
        Some(Self { path })
    }
}

impl Drop for SocketGuard {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            if let Ok(meta) = fs::metadata(&self.path)
                && meta.dev() == self.dev
                && meta.ino() == self.ino
            {
                let _ = fs::remove_file(&self.path);
            }
        }
        #[cfg(not(unix))]
        {
            let _ = fs::remove_file(&self.path);
        }
    }
}

// =============================================================================
// Live Sync Settings Bus & Guide Fetch Coordinator
// =============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LiveSyncSettings {
    pub(crate) auto_sync: bool,
    pub(crate) log_path: Option<PathBuf>,
    pub(crate) cooldown_secs: u64,
    pub(crate) zone_settle_ms: u64,
}

impl Default for LiveSyncSettings {
    fn default() -> Self {
        Self {
            auto_sync: false,
            log_path: None,
            cooldown_secs: 20,
            zone_settle_ms: 2500,
        }
    }
}

/// Owned settings broadcast bus connecting config reloads to the `Client.txt` sync watcher.
#[derive(Debug, Clone)]
pub(crate) struct LiveSyncBus {
    inner: Arc<(Mutex<LiveSyncSettings>, AtomicU64)>,
}

impl Default for LiveSyncBus {
    fn default() -> Self {
        Self::new()
    }
}

impl LiveSyncBus {
    pub(crate) fn new() -> Self {
        Self {
            inner: Arc::new((Mutex::new(LiveSyncSettings::default()), AtomicU64::new(0))),
        }
    }

    pub(crate) fn publish_from_parts(&self, sync_cfg: &SyncConfig, log_path: Option<PathBuf>) {
        let next = LiveSyncSettings {
            auto_sync: sync_cfg.auto_sync,
            log_path,
            cooldown_secs: sync_cfg.cooldown_secs,
            zone_settle_ms: sync_cfg.zone_settle_ms,
        };
        let mut guard = self.inner.0.lock().unwrap_or_else(|e| e.into_inner());
        if *guard != next {
            *guard = next;
            self.inner.1.fetch_add(1, Ordering::AcqRel);
        }
    }

    pub(crate) fn publish_config(&self, cfg: &AppConfig) {
        self.publish_from_parts(&cfg.sync, cfg.resolve_client_log());
    }

    pub(crate) fn revision(&self) -> u64 {
        self.inner.1.load(Ordering::Acquire)
    }

    pub(crate) fn snapshot(&self) -> LiveSyncSettings {
        self.inner.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

#[derive(Default)]
struct GuideFetchState {
    in_flight: Option<(String, Generation<GuideFetchTag>)>,
    last_failed: Option<(String, Instant)>,
}

/// Single-flight + failure-cooldown + supersession coordinator for remote guide fetches.
#[derive(Clone)]
pub(crate) struct GuideFetchCoordinator {
    state: Arc<Mutex<GuideFetchState>>,
    gen_counter: GenerationCounter<GuideFetchTag>,
}

pub(crate) struct GuideFetchLease {
    coord: GuideFetchCoordinator,
    generation: Generation<GuideFetchTag>,
}

impl GuideFetchLease {
    #[inline]
    pub(crate) fn is_current(&self) -> bool {
        self.coord.is_current(self.generation)
    }
}

impl Drop for GuideFetchLease {
    fn drop(&mut self) {
        let mut st = self
            .coord
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if st
            .in_flight
            .as_ref()
            .is_some_and(|(_, g)| *g == self.generation)
        {
            st.in_flight = None;
        }
    }
}

impl GuideFetchCoordinator {
    pub(crate) fn new(gen_counter: GenerationCounter<GuideFetchTag>) -> Self {
        Self {
            state: Arc::new(Mutex::new(GuideFetchState::default())),
            gen_counter,
        }
    }

    /// Attempts to start a background guide fetch for `source`. Returns `None` if an identical
    /// fetch is already in flight or failed within `cooldown` (unless `force == true`).
    pub(crate) fn begin_background(
        &self,
        source: &str,
        force: bool,
        cooldown: Duration,
    ) -> Option<GuideFetchLease> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !force {
            let cur_gen = self.gen_counter.current();
            if st
                .in_flight
                .as_ref()
                .is_some_and(|(s, g)| s == source && *g == cur_gen)
            {
                return None;
            }
            if st
                .last_failed
                .as_ref()
                .is_some_and(|(s, ts)| s == source && ts.elapsed() < cooldown)
            {
                return None;
            }
        } else {
            st.last_failed = None;
        }
        let next = self.gen_counter.next();
        st.in_flight = Some((source.to_string(), next));
        Some(GuideFetchLease {
            coord: self.clone(),
            generation: next,
        })
    }

    /// Unconditionally registers an explicit RPC `reload_guide` fetch and supersedes prior fetches.
    pub(crate) fn begin_rpc_fetch(&self, source: &str, force: bool) -> GuideFetchLease {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if force {
            st.last_failed = None;
        }
        let next = self.gen_counter.next();
        st.in_flight = Some((source.to_string(), next));
        GuideFetchLease {
            coord: self.clone(),
            generation: next,
        }
    }

    /// Supersedes any in-flight guide fetch and clears the active in-flight marker.
    pub(crate) fn invalidate(&self) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let _ = self.gen_counter.invalidate();
        st.in_flight = None;
    }

    pub(crate) fn clear_failure(&self, source: &str) {
        let trimmed = source.trim();
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.last_failed.as_ref().is_some_and(|(s, _)| s == trimmed) {
            st.last_failed = None;
        }
    }

    pub(crate) fn record_failure(&self, source: &str) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.last_failed = Some((source.trim().to_string(), Instant::now()));
    }

    #[inline]
    pub(crate) fn is_current(&self, token: Generation<GuideFetchTag>) -> bool {
        self.gen_counter.is_current(token)
    }
}

// =============================================================================
// UI Event Dispatcher & DaemonRuntime
// =============================================================================

/// Owned dispatcher for posting [`UiEvent`]s to the UI shell (GLib main loop in production,
/// `mpsc::Sender` in headless/unit tests).
#[derive(Clone)]
pub(crate) struct UiDispatcher {
    sink: Arc<dyn Fn(UiEvent) + Send + Sync>,
}

impl UiDispatcher {
    pub(crate) fn new<F>(sink: F) -> Self
    where
        F: Fn(UiEvent) + Send + Sync + 'static,
    {
        Self {
            sink: Arc::new(sink),
        }
    }

    #[cfg(test)]
    pub(crate) fn from_sender(tx: mpsc::Sender<UiEvent>) -> Self {
        Self::new(move |ev| {
            let _ = tx.send(ev);
        })
    }

    #[cfg(test)]
    pub(crate) fn noop() -> Self {
        Self::new(|_| {})
    }

    #[inline]
    pub(crate) fn send(&self, ev: UiEvent) {
        (self.sink)(ev);
    }
}

/// Single owner of all daemon runtime coordination primitives, instantiated once in `main()`.
#[derive(Clone)]
pub(crate) struct DaemonRuntime {
    pub(crate) shutdown: ShutdownSignal,
    pub(crate) gens: DaemonGenerations,
    pub(crate) ui: UiDispatcher,
    pub(crate) focus: FocusTracker,
    pub(crate) live_sync: LiveSyncBus,
    pub(crate) guide_fetch: GuideFetchCoordinator,
    pub(crate) sync_in_flight: InFlightFlag,
    pub(crate) sync_lock: Arc<Mutex<()>>,
    pub(crate) craft_pool_load_lock: Arc<Mutex<()>>,
    pub(crate) socket_permits: PermitCounter,
    pub(crate) clipboard_child: ChildProcessSlot,
    pub(crate) sway_child: ChildProcessSlot,
    pub(crate) cdn_warm: CdnWarmState,
    pub(crate) engine: Arc<Mutex<Option<Arc<Mutex<PobEngine>>>>>,
    pub(crate) bridge_killer: Arc<Mutex<Option<BridgeKiller>>>,
    pub(crate) socket_guard: Arc<Mutex<Option<SocketGuard>>>,
}

impl DaemonRuntime {
    pub(crate) fn new(
        shutdown: ShutdownSignal,
        gens: DaemonGenerations,
        ui: UiDispatcher,
    ) -> Self {
        let guide_fetch = GuideFetchCoordinator::new(gens.guide_fetch.clone());
        Self {
            shutdown,
            gens,
            ui,
            focus: FocusTracker::new(),
            live_sync: LiveSyncBus::new(),
            guide_fetch,
            sync_in_flight: InFlightFlag::new(),
            sync_lock: Arc::new(Mutex::new(())),
            craft_pool_load_lock: Arc::new(Mutex::new(())),
            socket_permits: PermitCounter::new(),
            clipboard_child: ChildProcessSlot::new(),
            sway_child: ChildProcessSlot::new(),
            cdn_warm: CdnWarmState::new(),
            engine: Arc::new(Mutex::new(None)),
            bridge_killer: Arc::new(Mutex::new(None)),
            socket_guard: Arc::new(Mutex::new(None)),
        }
    }

    pub(crate) fn register_engine(
        &self,
        engine: Arc<Mutex<PobEngine>>,
        killer: BridgeKiller,
    ) {
        *self
            .bridge_killer
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(killer);
        *self.engine.lock().unwrap_or_else(|e| e.into_inner()) = Some(engine);
    }

    /// Registers `guard` unless shutdown was already requested (in which case `guard` is dropped
    /// immediately after releasing the lock so the newly bound socket is unlinked cleanly).
    pub(crate) fn register_socket_guard_unless_shutdown(&self, guard: SocketGuard) -> bool {
        let mut slot = self
            .socket_guard
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if self.shutdown.is_requested() {
            drop(slot);
            drop(guard);
            return false;
        }
        *slot = Some(guard);
        true
    }

    /// Cleanly tears down all daemon children, PoB LuaJIT bridge, and control socket in exact
    /// shutdown order:
    /// 1. Request cooperative shutdown (waking condvars + Unix `poll(2)` wake fd).
    /// 2. Kill & reap auxiliary child processes (`swaymsg`, `wl-paste`).
    /// 3. Try locking `PobEngine` for up to 750 ms to call `kill_bridge()`; if contended, fall
    ///    back to PID-reuse-proof [`BridgeKiller::kill_emergency`].
    /// 4. Drop [`SocketGuard`] to unlink the Unix control socket iff `(dev, ino)` still matches.
    pub(crate) fn cleanup(&self) {
        self.shutdown.request();
        self.sway_child.kill_and_reap();
        self.clipboard_child.kill_and_reap();

        let engine_opt = self
            .engine
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(engine) = engine_opt {
            let deadline = Instant::now() + Duration::from_millis(750);
            loop {
                match engine.try_lock() {
                    Ok(mut eng) => {
                        eng.kill_bridge();
                        break;
                    }
                    Err(std::sync::TryLockError::Poisoned(e)) => {
                        e.into_inner().kill_bridge();
                        break;
                    }
                    Err(std::sync::TryLockError::WouldBlock) => {
                        if Instant::now() >= deadline {
                            if let Some(killer) = self
                                .bridge_killer
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .clone()
                            {
                                killer.kill_emergency();
                            }
                            break;
                        }
                        thread::sleep(Duration::from_millis(25));
                    }
                }
            }
        } else if let Some(killer) = self
            .bridge_killer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            killer.kill_emergency();
        }

        let _ = self
            .socket_guard
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn shutdown_signal_waits_full_timeout_and_wakes_immediately_on_request() {
        let sig = ShutdownSignal::new();
        assert!(!sig.is_requested());

        // Zero duration returns false immediately
        let t0 = Instant::now();
        assert!(!sig.wait_timeout(Duration::ZERO));
        assert!(t0.elapsed() < Duration::from_millis(50));

        // Normal timeout elapses without shutdown -> returns false
        let t_norm = Instant::now();
        assert!(!sig.wait_timeout(Duration::from_millis(40)));
        assert!(t_norm.elapsed() >= Duration::from_millis(30));

        // Long 10s wait wakes immediately (< 500ms) when requested from another thread
        let sig_bg = sig.clone();
        let notifier = thread::spawn(move || {
            thread::sleep(Duration::from_millis(20));
            sig_bg.request();
        });
        let t1 = Instant::now();
        assert!(sig.wait_timeout(Duration::from_secs(10)));
        assert!(
            t1.elapsed() < Duration::from_millis(500),
            "ShutdownSignal::wait_timeout must wake immediately on request()"
        );
        let _ = notifier.join();

        // Idempotent second request & fast path when already requested
        sig.request();
        assert!(sig.is_requested());
        let t2 = Instant::now();
        assert!(sig.wait_timeout(Duration::from_secs(10)));
        assert!(t2.elapsed() < Duration::from_millis(50));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn shutdown_signal_wake_fd_unblocks_pidfd_wait_exit_immediately() {
        use crate::platform::process::{PidFd, PidWaitOutcome};
        use std::process::{Command, Stdio};

        let mut child = Command::new("sleep")
            .arg("30")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn sleep child");
        let pid = child.id();
        let Ok(pidfd) = PidFd::open(pid) else {
            let _ = child.kill();
            let _ = child.wait();
            return;
        };

        let sig = ShutdownSignal::new();
        let sig_bg = sig.clone();
        let trigger = thread::spawn(move || {
            thread::sleep(Duration::from_millis(25));
            sig_bg.request();
        });

        let t0 = Instant::now();
        let outcome = pidfd.wait_exit(sig.wake_fd());
        let elapsed = t0.elapsed();
        let _ = trigger.join();
        let _ = child.kill();
        let _ = child.wait();

        assert_eq!(outcome, PidWaitOutcome::Woken);
        assert!(
            elapsed < Duration::from_millis(500),
            "PidFd::wait_exit(shutdown.wake_fd()) must unblock immediately, took {elapsed:?}"
        );
    }

    #[test]
    fn permit_counter_caps_at_max_and_releases_on_drop_including_unwind() {
        let permits = PermitCounter::new();
        assert_eq!(permits.active(), 0);

        let g1 = permits.try_acquire(2).expect("permit 1");
        let g2 = permits.try_acquire(2).expect("permit 2");
        assert_eq!(permits.active(), 2);
        assert!(permits.try_acquire(2).is_none(), "must reject at cap");
        assert_eq!(permits.active(), 2);

        drop(g1);
        assert_eq!(permits.active(), 1);
        let g3 = permits.try_acquire(2).expect("permit 3 after drop");
        assert_eq!(permits.active(), 2);

        let p_unwind = permits.clone();
        let res = std::panic::catch_unwind(move || {
            let _moved = g3;
            assert_eq!(p_unwind.active(), 2);
            panic!("simulated request panic");
        });
        assert!(res.is_err());
        assert_eq!(permits.active(), 1);

        drop(g2);
        assert_eq!(permits.active(), 0);
    }

    #[test]
    fn in_flight_flag_is_single_flight_and_clears_on_drop_and_unwind() {
        let flag = InFlightFlag::new();
        assert!(!flag.is_in_flight());

        {
            let _g = flag.try_enter().expect("first entry succeeds");
            assert!(flag.is_in_flight());
            assert!(flag.try_enter().is_none(), "second entry must fail");
        }
        assert!(!flag.is_in_flight());

        let flag_u = flag.clone();
        let caught = std::panic::catch_unwind(move || {
            let _g = flag_u.try_enter().expect("entry before panic");
            assert!(flag_u.is_in_flight());
            panic!("simulated sync failure");
        });
        assert!(caught.is_err());
        assert!(
            !flag.is_in_flight(),
            "InFlightGuard must clear flag on unwind"
        );
    }

    #[test]
    fn daemon_generations_are_distinct_typed_and_strictly_monotonic_under_contention() {
        let gens = DaemonGenerations::default();

        // Verify distinct phantom-tagged types and monotonic initial increments (>= 1)
        let p1: Generation<PriceTag> = gens.price.next();
        let p2: Generation<PriceTag> = gens.price.next();
        assert!(p1.get() >= 1 && p2 > p1 && gens.price.is_current(p2) && !gens.price.is_current(p1));

        let c1: Generation<CraftTag> = gens.craft.next();
        let c2: Generation<CraftTag> = gens.craft.invalidate();
        assert!(c2 > c1 && gens.craft.is_current(c2) && !gens.craft.is_current(c1));

        let pv1: Generation<ProfitVerifyTag> = gens.profit_verify.next();
        assert!(gens.profit_verify.is_current(pv1));
        let sp1: Generation<SummaryProfitTag> = gens.summary_profit.next();
        assert!(gens.summary_profit.is_current(sp1));
        let cp1: Generation<CraftPlanTag> = gens.craft_plan.next();
        assert!(gens.craft_plan.is_current(cp1));
        let bp1: Generation<BenchPobTag> = gens.bench_pob.next();
        assert!(gens.bench_pob.is_current(bp1));
        let d1: Generation<DoctorTag> = gens.doctor.next();
        assert!(gens.doctor.is_current(d1));
        let gf1: Generation<GuideFetchTag> = gens.guide_fetch.next();
        assert!(gens.guide_fetch.is_current(gf1));

        // ZERO token is never current even on a fresh counter
        let fresh = GenerationCounter::<CraftTag>::new();
        assert!(!fresh.is_current(Generation::ZERO));

        // Multi-threaded uniqueness and thread-local monotonicity under contention
        let counter = GenerationCounter::<PriceTag>::new();
        let mut handles = Vec::new();
        for _ in 0..4 {
            let c = counter.clone();
            handles.push(thread::spawn(move || {
                let mut local = Vec::with_capacity(64);
                let mut prev = Generation::ZERO;
                for _ in 0..64 {
                    let g = c.next();
                    assert!(g > prev, "non-monotonic token {g} <= {prev}");
                    prev = g;
                    local.push(g);
                }
                local
            }));
        }
        let mut all = HashSet::with_capacity(256);
        for h in handles {
            for g in h.join().expect("thread joined") {
                assert!(all.insert(g), "duplicate generation token {g}");
            }
        }
        assert_eq!(all.len(), 256);
    }

    #[test]
    fn ui_dispatcher_from_sender_delivers_events_headlessly() {
        let (tx, rx) = mpsc::channel();
        let disp = UiDispatcher::from_sender(tx);
        disp.send(UiEvent::Hide);
        assert!(matches!(rx.try_recv(), Ok(UiEvent::Hide)));
    }
}
