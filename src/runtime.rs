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
use std::collections::VecDeque;
use std::fmt;
use std::fs;
use std::hash::{Hash, Hasher};
use std::marker::PhantomData;
use std::ops::{Deref, DerefMut};
use std::path::PathBuf;
use std::process::Child;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
#[cfg(test)]
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(unix)]
use std::io::Write as _;
#[cfg(unix)]
use std::os::fd::{AsFd, BorrowedFd};
#[cfg(unix)]
use std::os::unix::fs::{FileTypeExt, MetadataExt};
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
        self.inner.requested.store(true, Ordering::Release);
        let mut signaled = self.inner.lock.lock().unwrap_or_else(|e| e.into_inner());
        if !*signaled {
            *signaled = true;
            #[cfg(unix)]
            if let Some((_, ref write_end)) = self.inner.wake_pair {
                let mut writer = write_end;
                loop {
                    match writer.write(&[1u8]) {
                        Ok(_) => break,
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    }
                }
            }
            self.inner.cv.notify_all();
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
/// be cleanly killed and reaped on restart or permanently closed on daemon shutdown.
#[derive(Debug, Clone, Default)]
pub(crate) struct ChildProcessSlot {
    slot: Arc<Mutex<(Option<Child>, bool)>>,
}

impl ChildProcessSlot {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Replaces any tracked child, killing and reaping the previous child if one existed.
    /// If this slot has already been closed via [`Self::close_and_kill_and_reap`], immediately
    /// kills and reaps `child` and returns `false`.
    pub(crate) fn replace(&self, mut child: Child) -> bool {
        let prev = {
            let mut guard = self.slot.lock().unwrap_or_else(|e| e.into_inner());
            if guard.1 {
                drop(guard);
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
            guard.0.replace(child)
        };
        if let Some(mut old) = prev {
            let _ = old.kill();
            let _ = old.wait();
        }
        true
    }

    /// Kills and reaps any currently tracked child process without closing the slot.
    pub(crate) fn kill_and_reap(&self) {
        let child = self.slot.lock().unwrap_or_else(|e| e.into_inner()).0.take();
        if let Some(mut c) = child {
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    /// Permanently closes the slot so any concurrent/future [`Self::replace`] immediately kills
    /// and reaps its child, and kills & reaps any currently tracked child process.
    pub(crate) fn close_and_kill_and_reap(&self) {
        let child = {
            let mut guard = self.slot.lock().unwrap_or_else(|e| e.into_inner());
            guard.1 = true;
            guard.0.take()
        };
        if let Some(mut c) = child {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

/// RAII Unix socket unlink guard that removes `path` on drop ONLY when the filesystem entry still
/// matches the original `(dev, ino)` Unix domain socket bound by this daemon (never following
/// symlinks and never unlinking a newer daemon's socket).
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
        let meta = fs::symlink_metadata(&path).ok()?;
        if !meta.file_type().is_socket() {
            return None;
        }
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
            if let Ok(meta) = fs::symlink_metadata(&self.path)
                && meta.file_type().is_socket()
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
    inner: Arc<(Mutex<LiveSyncSettings>, AtomicU64, Condvar)>,
}

impl Default for LiveSyncBus {
    fn default() -> Self {
        Self::new()
    }
}

impl LiveSyncBus {
    pub(crate) fn new() -> Self {
        Self {
            inner: Arc::new((
                Mutex::new(LiveSyncSettings::default()),
                AtomicU64::new(0),
                Condvar::new(),
            )),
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
            self.inner.2.notify_all();
        }
    }

    pub(crate) fn publish_config(&self, cfg: &AppConfig) {
        self.publish_from_parts(&cfg.sync, cfg.resolve_client_log());
    }

    pub(crate) fn revision(&self) -> u64 {
        self.inner.1.load(Ordering::Acquire)
    }

    pub(crate) fn snapshot(&self) -> LiveSyncSettings {
        self.inner
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Blocks with zero wakeups until the revision advances past `seen_rev` or `shutdown` fires.
    /// Returns `true` if `shutdown` was requested.
    pub(crate) fn wait_for_change(&self, seen_rev: u64, shutdown: &ShutdownSignal) -> bool {
        let mut guard = self.inner.0.lock().unwrap_or_else(|e| e.into_inner());
        while self.inner.1.load(Ordering::Acquire) == seen_rev && !shutdown.is_requested() {
            guard = self.inner.2.wait(guard).unwrap_or_else(|e| e.into_inner());
        }
        shutdown.is_requested()
    }

    /// Wakes any waiters blocked in [`Self::wait_for_change`] (used on daemon shutdown).
    pub(crate) fn notify_all(&self) {
        let _guard = self.inner.0.lock().unwrap_or_else(|e| e.into_inner());
        self.inner.2.notify_all();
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

    #[inline]
    pub(crate) fn generation(&self) -> Generation<GuideFetchTag> {
        self.generation
    }
}

impl Drop for GuideFetchLease {
    fn drop(&mut self) {
        let mut st = self.coord.state.lock().unwrap_or_else(|e| e.into_inner());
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

    /// Supersedes any in-flight guide fetch, clears the active in-flight marker, and returns the
    /// newly bumped generation token so callers can stamp their clearing `UiEvent::GuideUpdate`.
    pub(crate) fn invalidate(&self) -> Generation<GuideFetchTag> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let next = self.gen_counter.invalidate();
        st.in_flight = None;
        next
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
// Lazy Stdlib Worker Pool & Throttled Heap Trim
// =============================================================================

struct LazyPoolState {
    queue: VecDeque<Box<dyn FnOnce() + Send + 'static>>,
    live_workers: usize,
    idle_workers: usize,
}

struct LazyPoolInner {
    state: Mutex<LazyPoolState>,
    cv: Condvar,
    shutdown: ShutdownSignal,
    name: &'static str,
    stack_size: usize,
    max_workers: usize,
    idle_timeout: Duration,
}

/// Lightweight, zero-dependency lazy thread pool that spawns workers on demand up to
/// `max_workers` and retires idle threads automatically after `idle_timeout` (e.g. 30 s).
#[derive(Clone)]
pub(crate) struct LazyWorkerPool {
    inner: Arc<LazyPoolInner>,
}

impl LazyWorkerPool {
    pub(crate) fn new(
        name: &'static str,
        stack_size: usize,
        max_workers: usize,
        idle_timeout: Duration,
        shutdown: ShutdownSignal,
    ) -> Self {
        Self {
            inner: Arc::new(LazyPoolInner {
                state: Mutex::new(LazyPoolState {
                    queue: VecDeque::new(),
                    live_workers: 0,
                    idle_workers: 0,
                }),
                cv: Condvar::new(),
                shutdown,
                name,
                stack_size,
                max_workers: max_workers.max(1),
                idle_timeout,
            }),
        }
    }

    pub(crate) fn execute<F>(&self, job: F) -> std::io::Result<()>
    where
        F: FnOnce() + Send + 'static,
    {
        let should_spawn = {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.queue.push_back(Box::new(job));
            if st.idle_workers >= st.queue.len() {
                self.inner.cv.notify_one();
                false
            } else if st.live_workers < self.inner.max_workers {
                st.live_workers += 1;
                true
            } else {
                self.inner.cv.notify_one();
                false
            }
        };
        if should_spawn {
            let inner = Arc::clone(&self.inner);
            if let Err(err) = thread::Builder::new()
                .name(self.inner.name.to_string())
                .stack_size(self.inner.stack_size)
                .spawn(move || Self::worker_loop(inner))
            {
                let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                st.live_workers = st.live_workers.saturating_sub(1);
                if st.live_workers == 0 {
                    let _ = st.queue.pop_back();
                    return Err(err);
                }
                self.inner.cv.notify_one();
            }
        }
        Ok(())
    }

    fn worker_loop(inner: Arc<LazyPoolInner>) {
        loop {
            let job = {
                let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
                loop {
                    if let Some(j) = st.queue.pop_front() {
                        break Some(j);
                    }
                    if inner.shutdown.is_requested() {
                        st.live_workers = st.live_workers.saturating_sub(1);
                        break None;
                    }
                    st.idle_workers += 1;
                    let (guard, timeout_res) = inner
                        .cv
                        .wait_timeout(st, inner.idle_timeout)
                        .unwrap_or_else(|e| e.into_inner());
                    st = guard;
                    st.idle_workers = st.idle_workers.saturating_sub(1);
                    if let Some(j) = st.queue.pop_front() {
                        break Some(j);
                    }
                    if timeout_res.timed_out() || inner.shutdown.is_requested() {
                        st.live_workers = st.live_workers.saturating_sub(1);
                        break None;
                    }
                }
            };
            let Some(job) = job else {
                return;
            };
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
        }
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

/// Foreground-priority RAII lock guard over `Mutex<PobEngine>` that holds a foreground waiter
/// count until the engine lock is released, ensuring background Trade Ranker chunks yield cleanly
/// to interactive `Ctrl+C`, `/inspect`, and UI actions.
pub(crate) struct FgEngineGuard<'a, 'b> {
    guard: Option<MutexGuard<'a, PobEngine>>,
    rt: &'b DaemonRuntime,
}

impl Deref for FgEngineGuard<'_, '_> {
    type Target = PobEngine;

    #[inline]
    fn deref(&self) -> &Self::Target {
        self.guard.as_ref().expect("FgEngineGuard live")
    }
}

impl DerefMut for FgEngineGuard<'_, '_> {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.guard.as_mut().expect("FgEngineGuard live")
    }
}

impl Drop for FgEngineGuard<'_, '_> {
    fn drop(&mut self) {
        // Release the `PobEngine` mutex strictly BEFORE decrementing & notifying background chunks.
        let _ = self.guard.take();
        self.rt.release_fg_engine_waiter();
    }
}

pub(crate) struct DaemonRuntimeInner {
    pub(crate) shutdown: ShutdownSignal,
    pub(crate) gens: DaemonGenerations,
    pub(crate) ui: UiDispatcher,
    pub(crate) focus: FocusTracker,
    pub(crate) live_sync: LiveSyncBus,
    pub(crate) guide_fetch: GuideFetchCoordinator,
    pub(crate) sync_in_flight: InFlightFlag,
    pub(crate) sync_lock: Mutex<()>,
    pub(crate) craft_pool_load_lock: Mutex<()>,
    pub(crate) socket_permits: PermitCounter,
    pub(crate) clipboard_child: ChildProcessSlot,
    pub(crate) sway_child: ChildProcessSlot,
    pub(crate) cdn_warm: CdnWarmState,
    pub(crate) engine: Mutex<Option<Arc<Mutex<PobEngine>>>>,
    pub(crate) bridge_killer: Mutex<Option<BridgeKiller>>,
    pub(crate) socket_guard: Mutex<Option<SocketGuard>>,
    last_heap_trim: Mutex<Option<Instant>>,
    config_rev: AtomicU64,
    fg_engine_waiters: AtomicUsize,
    fg_engine_lock: Mutex<()>,
    fg_engine_cv: Condvar,
}

/// Single owner of all daemon runtime coordination primitives, instantiated once in `main()`.
/// Cloning `DaemonRuntime` performs a single atomic increment on `Arc<DaemonRuntimeInner>`.
#[derive(Clone)]
pub(crate) struct DaemonRuntime {
    inner: Arc<DaemonRuntimeInner>,
}

impl Deref for DaemonRuntime {
    type Target = DaemonRuntimeInner;

    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl DaemonRuntime {
    pub(crate) fn new(shutdown: ShutdownSignal, gens: DaemonGenerations, ui: UiDispatcher) -> Self {
        let guide_fetch = GuideFetchCoordinator::new(gens.guide_fetch.clone());
        Self {
            inner: Arc::new(DaemonRuntimeInner {
                shutdown,
                gens,
                ui,
                focus: FocusTracker::new(),
                live_sync: LiveSyncBus::new(),
                guide_fetch,
                sync_in_flight: InFlightFlag::new(),
                sync_lock: Mutex::new(()),
                craft_pool_load_lock: Mutex::new(()),
                socket_permits: PermitCounter::new(),
                clipboard_child: ChildProcessSlot::new(),
                sway_child: ChildProcessSlot::new(),
                cdn_warm: CdnWarmState::new(),
                engine: Mutex::new(None),
                bridge_killer: Mutex::new(None),
                socket_guard: Mutex::new(None),
                last_heap_trim: Mutex::new(None),
                config_rev: AtomicU64::new(0),
                fg_engine_waiters: AtomicUsize::new(0),
                fg_engine_lock: Mutex::new(()),
                fg_engine_cv: Condvar::new(),
            }),
        }
    }

    #[inline]
    pub(crate) fn bump_config_revision(&self) {
        self.config_rev.fetch_add(1, Ordering::AcqRel);
    }

    #[inline]
    pub(crate) fn config_revision(&self) -> u64 {
        self.config_rev.load(Ordering::Acquire)
    }

    /// Throttles steady-state `malloc_trim(0)` calls to at most once every 30 seconds so rapid
    /// bursts of background worker completions do not stall on repeated glibc arena scans.
    pub(crate) fn maybe_trim_process_heap(&self) {
        const MIN_TRIM_INTERVAL: Duration = Duration::from_secs(30);
        let should_trim = {
            let mut guard = self
                .last_heap_trim
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            match *guard {
                Some(prev) if prev.elapsed() < MIN_TRIM_INTERVAL => false,
                _ => {
                    *guard = Some(Instant::now());
                    true
                }
            }
        };
        if should_trim {
            crate::platform::trim_process_heap();
        }
    }

    /// Acquires `engine` with foreground priority so background batch chunks yield until this
    /// interactive operation completes.
    pub(crate) fn lock_engine_foreground<'a, 'b>(
        &'b self,
        engine: &'a Arc<Mutex<PobEngine>>,
    ) -> FgEngineGuard<'a, 'b> {
        struct PendingWaiter<'b>(&'b DaemonRuntime, bool);
        impl Drop for PendingWaiter<'_> {
            fn drop(&mut self) {
                if self.1 {
                    self.0.release_fg_engine_waiter();
                }
            }
        }
        self.fg_engine_waiters.fetch_add(1, Ordering::AcqRel);
        let mut pending = PendingWaiter(self, true);
        let guard = crate::lock_engine(engine);
        pending.1 = false;
        FgEngineGuard {
            guard: Some(guard),
            rt: self,
        }
    }

    fn release_fg_engine_waiter(&self) {
        if self.fg_engine_waiters.fetch_sub(1, Ordering::AcqRel) == 1 {
            let _guard = self
                .fg_engine_lock
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            self.fg_engine_cv.notify_all();
        }
    }

    /// Called by background multi-chunk workers (e.g. Trade Ranker `/rank`) between chunks so any
    /// waiting foreground `Ctrl+C` / UI action acquires `PobEngine` without starving.
    pub(crate) fn wait_for_foreground_engine_waiters(&self) {
        if self.fg_engine_waiters.load(Ordering::Acquire) == 0 {
            return;
        }
        let mut guard = self
            .fg_engine_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let deadline = Instant::now() + Duration::from_millis(500);
        while self.fg_engine_waiters.load(Ordering::Acquire) > 0 && !self.shutdown.is_requested() {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let (next_guard, _) = self
                .fg_engine_cv
                .wait_timeout(guard, remaining)
                .unwrap_or_else(|e| e.into_inner());
            guard = next_guard;
        }
    }

    pub(crate) fn register_bridge_killer(&self, killer: BridgeKiller) {
        *self.bridge_killer.lock().unwrap_or_else(|e| e.into_inner()) = Some(killer);
    }

    pub(crate) fn register_engine(&self, engine: Arc<Mutex<PobEngine>>, killer: BridgeKiller) {
        *self.bridge_killer.lock().unwrap_or_else(|e| e.into_inner()) = Some(killer);
        *self.engine.lock().unwrap_or_else(|e| e.into_inner()) = Some(engine);
    }

    /// Registers `guard` unless shutdown was already requested (in which case `guard` is dropped
    /// immediately after releasing the lock so the newly bound socket is unlinked cleanly).
    pub(crate) fn register_socket_guard_unless_shutdown(&self, guard: SocketGuard) -> bool {
        let mut slot = self.socket_guard.lock().unwrap_or_else(|e| e.into_inner());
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
    /// 1. Request cooperative shutdown (waking condvars + Unix `poll(2)` wake fd + live sync bus).
    /// 2. Close, kill & reap auxiliary child processes (`swaymsg`, `wl-paste`) so late spawns cannot escape.
    /// 3. Try locking `PobEngine` for up to 750 ms to call `kill_bridge()`; if contended, fall
    ///    back to PID-reuse-proof [`BridgeKiller::kill_emergency`].
    /// 4. Drop [`SocketGuard`] to unlink the Unix control socket iff `(dev, ino)` still matches.
    pub(crate) fn cleanup(&self) {
        self.shutdown.request();
        self.live_sync.notify_all();
        {
            let _g = self
                .fg_engine_lock
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            self.fg_engine_cv.notify_all();
        }
        self.sway_child.close_and_kill_and_reap();
        self.clipboard_child.close_and_kill_and_reap();

        let killer_opt = self
            .bridge_killer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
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
                        if let Some(ref killer) = killer_opt {
                            killer.shutdown_and_kill();
                        }
                        break;
                    }
                    Err(std::sync::TryLockError::Poisoned(e)) => {
                        e.into_inner().kill_bridge();
                        if let Some(ref killer) = killer_opt {
                            killer.shutdown_and_kill();
                        }
                        break;
                    }
                    Err(std::sync::TryLockError::WouldBlock) => {
                        if Instant::now() >= deadline {
                            if let Some(ref killer) = killer_opt {
                                killer.shutdown_and_kill();
                            }
                            break;
                        }
                        thread::sleep(Duration::from_millis(25));
                    }
                }
            }
        } else if let Some(killer) = killer_opt {
            killer.shutdown_and_kill();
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
        assert!(
            p1.get() >= 1 && p2 > p1 && gens.price.is_current(p2) && !gens.price.is_current(p1)
        );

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

    #[cfg(unix)]
    #[test]
    fn child_process_slot_close_kills_active_and_rejects_late_replace() {
        use std::process::{Command, Stdio};

        let slot = ChildProcessSlot::new();
        let first = Command::new("sleep")
            .arg("30")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn first sleep child");
        assert!(slot.replace(first), "open slot accepts initial child");

        slot.close_and_kill_and_reap();

        let late = Command::new("sleep")
            .arg("30")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn late sleep child");
        let late_pid = late.id();
        assert!(
            !slot.replace(late),
            "closed slot must immediately kill+reap late child and return false"
        );
        // Reaped child must no longer exist in /proc on Linux
        #[cfg(target_os = "linux")]
        assert!(
            !std::path::Path::new(&format!("/proc/{late_pid}")).exists(),
            "late child {late_pid} must be reaped immediately"
        );
    }

    #[cfg(unix)]
    #[test]
    fn concurrent_shutdown_request_writes_wake_fd_before_any_caller_returns() {
        use std::io::Read as _;
        use std::sync::Barrier;

        for _ in 0..8 {
            let sig = ShutdownSignal::new();
            let barrier = Arc::new(Barrier::new(4));
            let mut handles = Vec::new();
            for _ in 0..4 {
                let s = sig.clone();
                let b = Arc::clone(&barrier);
                handles.push(thread::spawn(move || {
                    b.wait();
                    s.request();
                    assert!(s.is_requested());
                }));
            }
            for h in handles {
                h.join().expect("shutdown requester thread joined");
            }
            let (read_end, _) = sig
                .inner
                .wake_pair
                .as_ref()
                .expect("unix wake_pair initialized");
            let mut reader = read_end;
            let mut buf = [0u8; 4];
            let n = reader
                .read(&mut buf)
                .expect("wake_pair must already contain exactly 1 wake byte");
            assert_eq!(n, 1, "expected exactly 1 wake byte written under lock");
            assert_eq!(buf[0], 1);
            // No duplicate wake byte should have been written by concurrent callers
            assert!(
                matches!(reader.read(&mut buf), Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock),
                "concurrent request() calls must not write duplicate wake bytes"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn socket_guard_uses_symlink_metadata_and_refuses_symlinks() {
        use std::os::unix::fs::symlink;
        use std::os::unix::net::UnixListener;

        let dir = std::env::temp_dir().join(format!(
            "poe2_sockguard_test_{}_{}",
            std::process::id(),
            Instant::now().elapsed().as_nanos()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");

        let real_sock = dir.join("real.sock");
        let _listener = UnixListener::bind(&real_sock).expect("bind real socket");

        // Symlink pointing to a real Unix socket must be REJECTED by SocketGuard::from_bound_path
        let link_sock = dir.join("link.sock");
        symlink(&real_sock, &link_sock).expect("create symlink to socket");
        assert!(
            SocketGuard::from_bound_path(link_sock.clone()).is_none(),
            "SocketGuard must reject symlinks via symlink_metadata"
        );
        assert!(
            real_sock.exists(),
            "real socket must remain untouched when symlink guard is rejected"
        );

        // Regular file must also be rejected
        let reg_file = dir.join("regular.txt");
        fs::write(&reg_file, b"hello").expect("write regular file");
        assert!(
            SocketGuard::from_bound_path(reg_file.clone()).is_none(),
            "SocketGuard must reject regular files"
        );

        // Genuine socket is accepted and cleanly unlinked on drop
        let guard = SocketGuard::from_bound_path(real_sock.clone()).expect("accept real socket");
        drop(guard);
        assert!(
            !real_sock.exists(),
            "SocketGuard drop must unlink matching bound socket"
        );

        // Swapping path with a symlink to a victim file before drop must NEVER unlink the symlink or victim
        let sock2 = dir.join("sock2.sock");
        let _listener2 = UnixListener::bind(&sock2).expect("bind sock2");
        let guard2 = SocketGuard::from_bound_path(sock2.clone()).expect("accept sock2");
        fs::remove_file(&sock2).expect("remove sock2");
        symlink(&reg_file, &sock2).expect("swap path with symlink");
        drop(guard2);
        assert!(
            fs::symlink_metadata(&sock2).is_ok(),
            "SocketGuard drop must not unlink replaced symlink"
        );
        assert!(reg_file.exists(), "victim regular file must remain intact");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn lazy_worker_pool_spawns_second_worker_on_burst_with_one_idle_worker() {
        use std::sync::Barrier;

        for iter in 0..8 {
            let shutdown = ShutdownSignal::new();
            let pool = LazyWorkerPool::new(
                "test-burst",
                256 * 1024,
                2,
                Duration::from_secs(5),
                shutdown.clone(),
            );

            // Warm up 1 worker and wait deterministically until it is parked idle.
            let (warm_tx, warm_rx) = mpsc::channel();
            pool.execute(move || {
                let _ = warm_tx.send(());
            })
            .expect("submit warmup job");
            warm_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("warmup job completed");

            let idle_deadline = Instant::now() + Duration::from_secs(2);
            loop {
                {
                    let st = pool.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    if st.live_workers == 1 && st.idle_workers == 1 && st.queue.is_empty() {
                        break;
                    }
                }
                assert!(
                    Instant::now() < idle_deadline,
                    "iter {iter}: warmup worker never became idle"
                );
                thread::sleep(Duration::from_millis(1));
            }

            // Submit 2 jobs back-to-back that synchronize on a 2-thread Barrier.
            // If Job 2 fails to spawn a 2nd worker because `idle_workers` is still 1,
            // Job 1 will deadlock waiting at the barrier and this test will fail on timeout.
            let barrier = Arc::new(Barrier::new(2));
            let (done_tx, done_rx) = mpsc::channel();
            for job_id in 0..2 {
                let b = Arc::clone(&barrier);
                let tx = done_tx.clone();
                pool.execute(move || {
                    b.wait();
                    let _ = tx.send(job_id);
                })
                .expect("submit burst job");
            }

            for n in 0..2 {
                done_rx
                    .recv_timeout(Duration::from_secs(3))
                    .unwrap_or_else(|e| {
                        panic!(
                            "iter {iter}: burst job {n} starved/deadlocked with 1 idle worker ({e})"
                        )
                    });
            }

            shutdown.request();
            pool.inner.cv.notify_all();
        }
    }
}
