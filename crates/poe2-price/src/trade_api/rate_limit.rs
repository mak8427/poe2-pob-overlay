use super::TradeApiError;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum RateScope {
    Ip,
    Account,
}

#[derive(Debug, Clone)]
pub(super) struct WindowState {
    scope: RateScope,
    max_hits: u32,
    period_secs: u64,
    pub(super) hits: VecDeque<Instant>,
}

impl WindowState {
    fn new(scope: RateScope, max_hits: u32, period_secs: u64) -> Self {
        Self {
            scope,
            max_hits,
            period_secs: period_secs.max(1),
            hits: VecDeque::new(),
        }
    }

    fn prune(&mut self, now: Instant) {
        let window = Duration::from_secs(self.period_secs);
        while let Some(&front) = self.hits.front() {
            if now.saturating_duration_since(front) >= window {
                self.hits.pop_front();
            } else {
                break;
            }
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct BucketState {
    pub(super) windows: BTreeMap<(RateScope, u64), WindowState>,
    cooldown_until: Option<Instant>,
    pub(super) in_flight: usize,
}

impl BucketState {
    fn new(default_rules: &[(u32, u64)]) -> Self {
        let mut windows = BTreeMap::new();
        for &(max_hits, period_secs) in default_rules {
            let p = period_secs.max(1);
            windows.insert(
                (RateScope::Ip, p),
                WindowState::new(RateScope::Ip, max_hits, p),
            );
        }
        Self {
            windows,
            cooldown_until: None,
            in_flight: 0,
        }
    }

    fn prune(&mut self, now: Instant) {
        for win in self.windows.values_mut() {
            win.prune(now);
        }
    }
}

/// Strict per-bucket, per-`(scope, period)` sliding-window rate limiter obeying GGG's
/// `X-Rate-Limit-Ip`, `X-Rate-Limit-Ip-State`, `X-Rate-Limit-Account`,
/// `X-Rate-Limit-Account-State`, and `Retry-After` headers with a `>= 2` token safety buffer.
#[derive(Debug)]
pub struct TradeRateLimiter {
    pub(super) buckets: HashMap<String, BucketState>,
}

impl Default for TradeRateLimiter {
    fn default() -> Self {
        let mut buckets = HashMap::new();
        buckets.insert("search".to_string(), BucketState::new(&[(5, 10), (15, 60)]));
        buckets.insert("fetch".to_string(), BucketState::new(&[(10, 5), (30, 60)]));
        buckets.insert("static".to_string(), BucketState::new(&[(5, 10), (15, 60)]));
        Self { buckets }
    }
}

impl TradeRateLimiter {
    fn bucket_mut(&mut self, name: &str) -> &mut BucketState {
        self.buckets
            .entry(name.to_string())
            .or_insert_with(|| BucketState::new(&[(5, 10), (15, 60)]))
    }

    /// Checks whether a request in `bucket` is permitted right now.
    /// If blocked, immediately returns a friendly user-facing error WITHOUT making a request.
    #[allow(dead_code)]
    pub fn check_allowed(&mut self, bucket: &str) -> Result<(), TradeApiError> {
        self.check_allowed_at(bucket, Instant::now())
    }

    pub fn check_allowed_at(&mut self, bucket: &str, now: Instant) -> Result<(), TradeApiError> {
        let st = self.bucket_mut(bucket);
        st.prune(now);

        if let Some(until) = st.cooldown_until {
            if until > now {
                let wait = until.saturating_duration_since(now).as_secs().max(1);
                return Err(TradeApiError::RateLimited {
                    retry_after_secs: wait,
                });
            }
            st.cooldown_until = None;
        }

        // Check every per-(scope, period) sliding window with >= 2 tokens safety buffer
        let mut max_wait: Option<Duration> = None;
        for win in st.windows.values() {
            let window = Duration::from_secs(win.period_secs);
            let safe_limit = win.max_hits.saturating_sub(2).max(1) as usize;
            if win.hits.len() >= safe_limit
                && let Some(&oldest) = win.hits.front()
            {
                let wait_dur = window
                    .saturating_sub(now.saturating_duration_since(oldest))
                    .max(Duration::from_secs(1))
                    .min(Duration::from_secs(3600));
                max_wait = Some(match max_wait {
                    Some(prev) => prev.max(wait_dur),
                    None => wait_dur,
                });
            }
        }

        if let Some(wait_dur) = max_wait {
            // Return the exact remaining sliding-window wait dynamically WITHOUT stamping a
            // sticky `cooldown_until` (which would block recovery even after server headers
            // confirm headroom or oldest hits expire).
            let wait = wait_dur.as_secs().max(1);
            return Err(TradeApiError::RateLimited {
                retry_after_secs: wait,
            });
        }

        Ok(())
    }

    #[allow(dead_code)]
    pub fn record_request(&mut self, bucket: &str) {
        self.record_request_at(bucket, Instant::now());
    }

    pub fn record_request_at(&mut self, bucket: &str, now: Instant) {
        let st = self.bucket_mut(bucket);
        for win in st.windows.values_mut() {
            win.hits.push_back(now);
            win.prune(now);
        }
    }

    pub(crate) fn begin_in_flight_at(&mut self, bucket: &str, now: Instant) {
        self.record_request_at(bucket, now);
        let st = self.bucket_mut(bucket);
        st.in_flight = st.in_flight.saturating_add(1);
    }

    pub(crate) fn finish_in_flight(&mut self, bucket: &str) {
        let st = self.bucket_mut(bucket);
        st.in_flight = st.in_flight.saturating_sub(1);
    }

    pub fn remaining_cooldown_secs_at(&self, bucket: &str, now: Instant) -> Option<u64> {
        self.buckets
            .get(bucket)
            .and_then(|st| st.cooldown_until)
            .filter(|&until| until > now)
            .map(|until| until.saturating_duration_since(now).as_secs().max(1))
    }

    pub(crate) fn has_burst_headroom_at(
        &mut self,
        bucket: &str,
        needed: usize,
        now: Instant,
    ) -> bool {
        let st = self.bucket_mut(bucket);
        st.prune(now);
        if st.cooldown_until.is_some_and(|u| u > now) {
            return false;
        }
        st.windows.values().all(|win| {
            let safe_limit = win.max_hits.saturating_sub(2).max(1) as usize;
            win.hits.len().saturating_add(needed) <= safe_limit
        })
    }

    /// Updates bucket rules, observed usage, and cooldown state from HTTP response headers.
    #[allow(dead_code)]
    pub fn update_from_headers(
        &mut self,
        bucket: &str,
        status: u16,
        headers: &[(String, String)],
    ) {
        self.update_from_headers_at(bucket, status, headers, Instant::now());
    }

    #[allow(dead_code)]
    pub fn update_from_headers_at(
        &mut self,
        bucket: &str,
        status: u16,
        headers: &[(String, String)],
        now: Instant,
    ) {
        let fallback_start = now.checked_sub(Duration::from_secs(2)).unwrap_or(now);
        self.update_from_headers_with_start(bucket, status, headers, fallback_start, now);
    }

    pub(crate) fn update_from_headers_with_start(
        &mut self,
        bucket: &str,
        status: u16,
        headers: &[(String, String)],
        started_at: Instant,
        now: Instant,
    ) {
        let find_header = |name: &str| -> Option<&str> {
            headers
                .iter()
                .rev()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.trim())
        };

        let retry_after_secs = find_header("retry-after")
            .and_then(|v| v.parse::<u64>().ok())
            .filter(|&s| s > 0)
            .map(|s| s.min(3600));

        // Inspect X-Rate-Limit-Ip and X-Rate-Limit-Account rules & state completely independently
        // so long-window usage (e.g. 10/30 over 60s) never poisons short burst windows (1/10 over 5s).
        type WindowTuple = (u32, u64, Option<u32>);
        let mut scope_updates: Vec<(RateScope, Vec<WindowTuple>)> = Vec::new();
        let mut max_cooldown = Duration::ZERO;

        if status == 429 {
            let wait = retry_after_secs.unwrap_or(15).min(3600);
            max_cooldown = max_cooldown.max(Duration::from_secs(wait.saturating_add(1)));
        } else if let Some(ra) = retry_after_secs {
            max_cooldown = max_cooldown.max(Duration::from_secs(ra.min(3600).saturating_add(1)));
        }

        for (scope, rule_hdr_name, state_hdr_name) in [
            (RateScope::Ip, "x-rate-limit-ip", "x-rate-limit-ip-state"),
            (
                RateScope::Account,
                "x-rate-limit-account",
                "x-rate-limit-account-state",
            ),
        ] {
            let rules_hdr = find_header(rule_hdr_name)
                .map(parse_rate_tuples)
                .unwrap_or_default();
            let state_hdr = find_header(state_hdr_name)
                .map(parse_rate_tuples)
                .unwrap_or_default();

            for &(_, _, active_penalty) in &state_hdr {
                if active_penalty > 0 {
                    let pen = active_penalty.min(3600).saturating_add(1);
                    max_cooldown = max_cooldown.max(Duration::from_secs(pen));
                }
            }

            if rules_hdr.is_empty() {
                continue;
            }

            let mut entries: Vec<(u32, u64, Option<u32>)> = Vec::with_capacity(rules_hdr.len());
            for (idx, &(max_hits, raw_period, _penalty_secs)) in rules_hdr.iter().enumerate() {
                let period_secs = raw_period.max(1);
                // Match `state_hdr` strictly by `period_secs` (never fall back positionally
                // across mismatched periods!).
                let matched_state = state_hdr
                    .get(idx)
                    .filter(|&&(_, sp, _)| sp.max(1) == period_secs)
                    .or_else(|| {
                        state_hdr
                            .iter()
                            .find(|&&(_, sp, _)| sp.max(1) == period_secs)
                    });

                let cur_hits_opt = matched_state.map(|&(cur_hits, _st_period, active_penalty)| {
                    if active_penalty > 0 {
                        let pen = active_penalty.min(3600).saturating_add(1);
                        max_cooldown = max_cooldown.max(Duration::from_secs(pen));
                    }
                    // On `200 OK` (`active_penalty == 0`), NEVER slam a blunt `(period / 2)`
                    // 30–45s hard cooldown! Syncing `win.hits` right below lets `check_allowed_at`
                    // pace accurately from the oldest tracked request's exact window expiry.
                    cur_hits
                });
                entries.push((max_hits, period_secs, cur_hits_opt));
            }
            scope_updates.push((scope, entries));
        }

        let st = self.bucket_mut(bucket);
        for (scope, entries) in scope_updates {
            let mut seen_periods: HashSet<u64> = HashSet::with_capacity(entries.len());
            for (max_hits, period_secs, cur_hits_opt) in entries {
                let first_in_pass = seen_periods.insert(period_secs);
                let win = st
                    .windows
                    .entry((scope, period_secs))
                    .or_insert_with(|| WindowState::new(scope, max_hits, period_secs));
                if first_in_pass {
                    win.max_hits = max_hits;
                } else {
                    win.max_hits = win.max_hits.min(max_hits);
                }
                win.prune(now);
                if let Some(cur_hits) = cur_hits_opt {
                    let hit_cap = (win.max_hits as usize).min(4096);
                    let target_hits = (cur_hits as usize).min(hit_cap);
                    // Push extra hits ONLY when the server reports strictly more hits than
                    // locally tracked (e.g. external client sharing IP). Keep `min_floor`
                    // strictly as the pop floor so out-of-order parallel responses never inject
                    // phantom hits while still preventing lagging responses from popping hits
                    // belonging to concurrent in-flight requests.
                    let min_floor = target_hits.saturating_add(st.in_flight).min(hit_cap);
                    if target_hits > win.hits.len() {
                        let missing = target_hits - win.hits.len();
                        if period_secs >= 120 && missing > 1 {
                            // Spread unknown external hits smoothly across the past half-window
                            // so long multi-minute windows decay gradually instead of freezing
                            // at `period_secs` all at once.
                            let span_ms = (period_secs.saturating_mul(500)).max(1);
                            for idx_m in 0..missing {
                                let back_ms = span_ms
                                    .saturating_mul((missing - idx_m) as u64)
                                    / (missing as u64 + 1);
                                let ts = now
                                    .checked_sub(Duration::from_millis(back_ms))
                                    .unwrap_or(now);
                                win.hits.push_back(ts);
                            }
                            win.hits.make_contiguous().sort();
                        } else {
                            for _ in 0..missing {
                                win.hits.push_back(now);
                            }
                        }
                    } else if min_floor < win.hits.len() {
                        let recent_guard = Duration::from_secs(2);
                        while win.hits.len() > min_floor {
                            if win.hits.front().is_some_and(|t| {
                                *t >= started_at
                                    || now.saturating_duration_since(*t) < recent_guard
                            }) {
                                break;
                            }
                            win.hits.pop_front();
                        }
                    }
                }
            }
            st.windows
                .retain(|_, w| w.scope != scope || seen_periods.contains(&w.period_secs));
        }
        st.prune(now);

        if !max_cooldown.is_zero()
            && let Some(new_until) = now.checked_add(max_cooldown)
        {
            st.cooldown_until = Some(match st.cooldown_until {
                Some(prev) if prev > new_until => prev,
                _ => new_until,
            });
        }
    }
}

fn parse_rate_tuples(raw: &str) -> Vec<(u32, u64, u64)> {
    let mut out = Vec::new();
    for part in raw.split(',') {
        let mut nums = part.trim().split(':');
        if let (Some(a), Some(b), Some(c)) = (nums.next(), nums.next(), nums.next())
            && let (Ok(hits), Ok(period), Ok(penalty)) = (
                a.trim().parse::<u32>(),
                b.trim().parse::<u64>(),
                c.trim().parse::<u64>(),
            )
            && period > 0
        {
            out.push((hits, period, penalty));
        }
    }
    out
}
