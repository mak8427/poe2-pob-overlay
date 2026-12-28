use super::filters::build_default_filters;
use super::listings::parse_trade_fetch_body_into_in_league;
use super::query::{
    build_step2_filters, build_trade_query, build_trade_query_web_url_from_json, is_stat_filter_id,
    is_valid_trade_listing_id, is_valid_trade_query_id, relaxed_filter_specs_with_mult,
};
use super::rate_limit::TradeRateLimiter;
use super::stats_index::{
    TradeStatsIndex, load_cached_trade_stats, trade_stats_cache_path, validate_live_trade_target,
};
use super::{TRADE_API_BASE, TRADE_UA, TradeApiError};
use crate::economy::percent_encode_component;
use crate::estimator::{ItemFeatures, MarketListing};
use poe2_core::platform::{AtomicWriteOptions, atomic_write_file_with};
use poe2_core::types::{ItemHeader, PriceFilterSpec, PriceQueryOptions};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::fmt;
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MAX_CURL_STDOUT_BYTES: usize = 10 * 1024 * 1024;
const MAX_CURL_STDERR_BYTES: usize = 64 * 1024;

pub(super) struct HttpResponse {
    pub(super) status: u16,
    pub(super) headers: Vec<(String, String)>,
    pub(super) body: String,
}

pub(super) struct InFlightGuard<'a> {
    pub(super) limiter: &'a Mutex<TradeRateLimiter>,
    pub(super) bucket: &'a str,
    pub(super) active: bool,
}

impl<'a> InFlightGuard<'a> {
    fn disarm(&mut self) {
        self.active = false;
    }
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        if self.active {
            let mut lim = self.limiter.lock().unwrap_or_else(|e| e.into_inner());
            lim.finish_in_flight(self.bucket);
        }
    }
}

fn trade_http_request(
    limiter: &Mutex<TradeRateLimiter>,
    bucket: &str,
    method: &str,
    url: &str,
    json_body: Option<&str>,
) -> Result<HttpResponse, TradeApiError> {
    trade_http_request_cancellable(limiter, bucket, method, url, json_body, None)
}

fn trade_http_request_cancellable(
    limiter: &Mutex<TradeRateLimiter>,
    bucket: &str,
    method: &str,
    url: &str,
    json_body: Option<&str>,
    is_cancelled: Option<&(dyn Fn() -> bool + Sync)>,
) -> Result<HttpResponse, TradeApiError> {
    if is_cancelled.is_some_and(|f| f()) {
        return Err(TradeApiError::Cancelled);
    }
    let started_at = Instant::now();
    {
        let mut lim = limiter.lock().unwrap_or_else(|e| e.into_inner());
        lim.try_begin_in_flight_at(bucket, started_at)?;
    }
    let mut in_flight_guard = InFlightGuard {
        limiter,
        bucket,
        active: true,
    };

    let mut cmd = Command::new("curl");
    cmd.args([
        "-q",
        "-sS",
        "-g",
        "-D",
        "-",
        "--compressed",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--max-redirs",
        "0",
        "--max-time",
        "10",
        "--max-filesize",
        "10485760",
        "-A",
        TRADE_UA,
        "-H",
        "Accept: application/json",
    ]);

    if method == "POST" {
        cmd.args([
            "-X",
            "POST",
            "-H",
            "Content-Type: application/json",
            "--data-binary",
            "@-",
        ])
        .stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }
    cmd.stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .arg("--")
        .arg(url);

    let mut child = cmd.spawn().map_err(TradeApiError::Transport)?;
    if let Some(payload) = json_body
        && let Some(mut stdin) = child.stdin.take()
    {
        let _ = stdin.write_all(payload.as_bytes());
    }

    #[derive(Default)]
    struct PipeDoneState {
        out_done: bool,
        overflow: bool,
    }

    let mut child_out = child.stdout.take();
    let mut child_err = child.stderr.take();
    let done_pair = (Mutex::new(PipeDoneState::default()), Condvar::new());
    let (status_res, stdout_bytes, stderr_bytes) = std::thread::scope(|s| {
        let pair_out = &done_pair;
        let t_out = s.spawn(move || {
            let mut buf = Vec::with_capacity(8192);
            if let Some(r) = child_out.take() {
                let _ = r
                    .take((MAX_CURL_STDOUT_BYTES + 1) as u64)
                    .read_to_end(&mut buf);
                // Close read end immediately if capped so curl gets SIGPIPE/EPIPE if still writing.
            }
            let overflowed = buf.len() > MAX_CURL_STDOUT_BYTES;
            let mut st = pair_out.0.lock().unwrap_or_else(|e| e.into_inner());
            st.out_done = true;
            if overflowed {
                st.overflow = true;
            }
            pair_out.1.notify_all();
            buf
        });
        let pair_err = &done_pair;
        let t_err = s.spawn(move || {
            let mut buf = Vec::new();
            if let Some(r) = child_err.take() {
                let _ = r
                    .take((MAX_CURL_STDERR_BYTES + 1) as u64)
                    .read_to_end(&mut buf);
            }
            if buf.len() > MAX_STDERR_LIMIT {
                let mut st = pair_err.0.lock().unwrap_or_else(|e| e.into_inner());
                st.overflow = true;
                pair_err.1.notify_all();
            }
            buf
        });

        const MAX_STDERR_LIMIT: usize = MAX_CURL_STDERR_BYTES;

        let st_res = loop {
            match child.try_wait() {
                Ok(Some(st)) => break Ok(st),
                Ok(None) => {
                    if is_cancelled.is_some_and(|f| f()) {
                        let _ = child.kill();
                        let _ = child.wait();
                        break Err(TradeApiError::Cancelled);
                    }
                    let guard = done_pair.0.lock().unwrap_or_else(|e| e.into_inner());
                    if guard.overflow {
                        drop(guard);
                        let _ = child.kill();
                        let _ = child.wait();
                        break Err(TradeApiError::MalformedHttpResponse(
                            "GGG Trade API response exceeded size limit",
                        ));
                    }
                    if guard.out_done {
                        drop(guard);
                        if is_cancelled.is_none() {
                            break child.wait().map_err(TradeApiError::Transport);
                        }
                        let guard2 = done_pair.0.lock().unwrap_or_else(|e| e.into_inner());
                        drop(done_pair.1.wait_timeout(guard2, Duration::from_millis(1)));
                    } else if is_cancelled.is_some() {
                        drop(done_pair.1.wait_timeout(guard, Duration::from_millis(25)));
                    } else {
                        drop(done_pair.1.wait(guard));
                    }
                }
                Err(e) => break Err(TradeApiError::Transport(e)),
            }
        };
        let out_b = t_out.join().unwrap_or_default();
        let err_b = t_err.join().unwrap_or_default();
        (st_res, out_b, err_b)
    });

    let exit_status = status_res?;
    if stdout_bytes.len() > MAX_CURL_STDOUT_BYTES || stderr_bytes.len() > MAX_CURL_STDERR_BYTES {
        return Err(TradeApiError::MalformedHttpResponse(
            "GGG Trade API response exceeded size limit",
        ));
    }
    if !exit_status.success() {
        let stderr = String::from_utf8_lossy(&stderr_bytes);
        return Err(TradeApiError::CurlFailed {
            stderr: stderr.trim().to_string(),
        });
    }

    let parsed = parse_curl_http_response_owned(stdout_bytes)?;
    let cooldown_429_secs = {
        let now = Instant::now();
        let mut lim = limiter.lock().unwrap_or_else(|e| e.into_inner());
        lim.finish_in_flight(bucket);
        in_flight_guard.disarm();
        lim.update_from_headers_with_start(bucket, parsed.status, &parsed.headers, started_at, now);
        if parsed.status == 429 {
            Some(lim.remaining_cooldown_secs_at(bucket, now).unwrap_or(15))
        } else {
            None
        }
    };

    if let Some(retry) = cooldown_429_secs {
        return Err(TradeApiError::RateLimited {
            retry_after_secs: retry,
        });
    }

    Ok(parsed)
}

#[inline]
fn is_rate_limit_header(name: &str) -> bool {
    name.eq_ignore_ascii_case("retry-after")
        || name.eq_ignore_ascii_case("x-rate-limit-ip")
        || name.eq_ignore_ascii_case("x-rate-limit-ip-state")
        || name.eq_ignore_ascii_case("x-rate-limit-account")
        || name.eq_ignore_ascii_case("x-rate-limit-account-state")
}

#[inline]
fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Parses raw `curl -sS -D -` output while taking ownership of `raw` so the response body is
/// converted in-place (`Vec::drain` + `String::from_utf8`) with zero body clone, and only
/// rate-limit headers are retained.
pub(super) fn parse_curl_http_response_owned(
    mut raw: Vec<u8>,
) -> Result<HttpResponse, TradeApiError> {
    let mut pos = 0usize;
    let mut final_status = 0u16;
    let mut final_headers: Vec<(String, String)> = Vec::new();

    loop {
        let rest = &raw[pos..];
        if !rest.starts_with(b"HTTP/") {
            break;
        }
        let crlf_pos = find_subslice(rest, b"\r\n\r\n");
        let lf_pos = find_subslice(&rest[..crlf_pos.unwrap_or(rest.len())], b"\n\n");
        let split_pos = match (crlf_pos, lf_pos) {
            (_, Some(b)) => Some((b, 2usize)),
            (Some(a), None) => Some((a, 4usize)),
            (None, None) => None,
        };

        let Some((hdr_end, sep_len)) = split_pos else {
            return Err(TradeApiError::MalformedHttpResponse(
                "Malformed HTTP response from GGG Trade API",
            ));
        };
        let hdr_text = String::from_utf8_lossy(&rest[..hdr_end]);
        pos += hdr_end + sep_len;

        let mut lines = hdr_text.lines();
        let status_line = lines.next().unwrap_or("");
        let code = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(0);

        let mut headers = Vec::new();
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                let k_trim = k.trim();
                if is_rate_limit_header(k_trim) {
                    headers.push((k_trim.to_string(), v.trim().to_string()));
                }
            }
        }
        final_status = code;
        final_headers = headers;

        if !(100..200).contains(&code) && !raw[pos..].starts_with(b"HTTP/") {
            break;
        }
    }

    if final_status == 0 {
        return Err(TradeApiError::MalformedHttpResponse(
            "Unable to read HTTP status from GGG Trade API",
        ));
    }

    raw.drain(..pos);
    let body = match String::from_utf8(raw) {
        Ok(s) => s,
        Err(e) => String::from_utf8_lossy(e.as_bytes()).into_owned(),
    };
    Ok(HttpResponse {
        status: final_status,
        headers: final_headers,
        body,
    })
}

/// Parses raw `curl -sS -D -` output containing one or more HTTP header blocks followed by body.
#[allow(dead_code)]
pub(super) fn parse_curl_http_response(raw: &[u8]) -> Result<HttpResponse, TradeApiError> {
    let text = String::from_utf8_lossy(raw);
    let mut rest = text.as_ref();
    let mut final_status = 0u16;
    let mut final_headers: Vec<(String, String)> = Vec::new();

    loop {
        if !rest.starts_with("HTTP/") {
            break;
        }
        let crlf_pos = rest.find("\r\n\r\n");
        let lf_pos = rest[..crlf_pos.unwrap_or(rest.len())].find("\n\n");
        let split_pos = match (crlf_pos, lf_pos) {
            (_, Some(b)) => Some((b, 2usize)),
            (Some(a), None) => Some((a, 4usize)),
            (None, None) => None,
        };

        let Some((hdr_end, sep_len)) = split_pos else {
            return Err(TradeApiError::MalformedHttpResponse(
                "Malformed HTTP response from GGG Trade API",
            ));
        };
        let hdr_block = &rest[..hdr_end];
        rest = &rest[hdr_end + sep_len..];

        let mut lines = hdr_block.lines();
        let status_line = lines.next().unwrap_or("");
        let code = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(0);

        let mut headers = Vec::new();
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                headers.push((k.trim().to_string(), v.trim().to_string()));
            }
        }
        final_status = code;
        final_headers = headers;

        // Continue skipping intermediate 1xx or CONNECT proxy header blocks
        if !(100..200).contains(&code) && !rest.starts_with("HTTP/") {
            break;
        }
    }

    if final_status == 0 {
        return Err(TradeApiError::MalformedHttpResponse(
            "Unable to read HTTP status from GGG Trade API",
        ));
    }
    Ok(HttpResponse {
        status: final_status,
        headers: final_headers,
        body: rest.to_string(),
    })
}

/// Loads `/api/trade2/data/stats` from cache (24h TTL) or fetches it live under rate limiting.
pub fn fetch_or_load_trade_stats(limiter: &Mutex<TradeRateLimiter>) -> TradeStatsIndex {
    let stale_fallback = if let Some((idx, fresh)) = load_cached_trade_stats() {
        if fresh {
            return idx;
        }
        Some(idx)
    } else {
        None
    };

    let url = format!("{TRADE_API_BASE}/data/stats");
    if let Ok(resp) = trade_http_request(limiter, "static", "GET", &url, None)
        && resp.status == 200
        && let Some(idx) = TradeStatsIndex::from_stats_str(&resp.body)
        && idx.has_explicit_group()
    {
        let _ = atomic_write_file_with(
            &trade_stats_cache_path(),
            resp.body.as_bytes(),
            AtomicWriteOptions::CACHE,
        );
        return idx;
    }

    stale_fallback.unwrap_or_else(TradeStatsIndex::builtin_fallback)
}

// =============================================================================
// Live Search + Auto-Relaxation + Stratified 20-Item Fetch
// =============================================================================

pub struct TradeSearchContext<'a> {
    pub league: &'a str,
    pub rates_in_ex: &'a HashMap<String, f64>,
    pub divine_ex: f64,
    pub stats_idx: &'a TradeStatsIndex,
    pub limiter: &'a Mutex<TradeRateLimiter>,
    pub is_cancelled: Option<&'a (dyn Fn() -> bool + Sync)>,
}

impl fmt::Debug for TradeSearchContext<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TradeSearchContext")
            .field("league", &self.league)
            .field("divine_ex", &self.divine_ex)
            .field("rates_count", &self.rates_in_ex.len())
            .field("has_cancel_cb", &self.is_cancelled.is_some())
            .finish()
    }
}

#[derive(Debug)]
pub struct LiveTradeComps {
    pub total_matches: u64,
    pub listings: Vec<MarketListing>,
    pub trade_url: String,
    pub relaxation_note: Option<String>,
    pub active_filters: Vec<PriceFilterSpec>,
}

#[derive(Deserialize)]
struct TradeSearchRespDto {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    result: Vec<String>,
    #[serde(default)]
    total: Option<u64>,
}

fn parse_trade_search_body(body: &str) -> Result<(String, Vec<String>, u64), serde_json::Error> {
    let dto: TradeSearchRespDto = serde_json::from_str(body)?;
    let query_id = dto
        .id
        .filter(|s| is_valid_trade_query_id(s))
        .unwrap_or_default();
    let ids: Vec<String> = dto
        .result
        .into_iter()
        .filter(|s| is_valid_trade_listing_id(s))
        .collect();
    let total_matches = dto.total.unwrap_or(ids.len() as u64);
    Ok((query_id, ids, total_matches))
}

pub(super) fn validate_trade_search_query_id(
    total_matches: u64,
    query_id: &str,
) -> Result<(), TradeApiError> {
    if total_matches > 0 && query_id.is_empty() {
        return Err(TradeApiError::InvalidQueryId);
    }
    Ok(())
}

/// Runs a rate-limit-safe GGG Trade2 search + 2-step progressive automatic relaxation (when
/// `< 5` / `< 3` results and no strict `custom_filters`) + stratified 2-batch `/fetch` (up to 20 listings).
#[allow(dead_code)]
pub fn fetch_live_comps(
    raw_text: &str,
    hdr: &ItemHeader,
    target_features: &ItemFeatures,
    opts: &PriceQueryOptions,
    ctx: &TradeSearchContext<'_>,
) -> Result<LiveTradeComps, TradeApiError> {
    fetch_live_comps_with_prefilters(raw_text, hdr, target_features, opts, ctx, None)
}

pub(crate) fn fetch_live_comps_with_prefilters(
    raw_text: &str,
    hdr: &ItemHeader,
    target_features: &ItemFeatures,
    opts: &PriceQueryOptions,
    ctx: &TradeSearchContext<'_>,
    prebuilt_default_filters: Option<Vec<PriceFilterSpec>>,
) -> Result<LiveTradeComps, TradeApiError> {
    validate_live_trade_target(hdr, target_features)?;

    let base_filters = match &opts.custom_filters {
        Some(custom) => custom.clone(),
        None => match prebuilt_default_filters {
            Some(cached) => cached,
            None => build_default_filters(raw_text, hdr, target_features, ctx.stats_idx, opts),
        },
    };
    let active_filters = base_filters.clone();

    let enc_league = percent_encode_component(ctx.league);
    let search_url = format!("{TRADE_API_BASE}/search/poe2/{enc_league}");

    let payload_0 = build_trade_query(hdr, target_features, &active_filters, opts, 0);
    let final_payload_str = serde_json::to_string(&payload_0)?;
    drop(payload_0);

    let (query_id, ids, total_matches, relaxation_note, active_filters, final_payload_str) =
        execute_search_with_relaxation(
            hdr,
            target_features,
            &base_filters,
            active_filters,
            opts,
            ctx,
            &search_url,
            final_payload_str,
            |url, body| {
                trade_http_request_cancellable(
                    ctx.limiter,
                    "search",
                    "POST",
                    url,
                    Some(body),
                    ctx.is_cancelled,
                )
            },
        )?;

    let trade_url =
        build_trade_query_web_url_from_json(ctx.league, &final_payload_str, Some(&query_id));
    if ids.is_empty() || query_id.is_empty() {
        return Ok(LiveTradeComps {
            total_matches,
            listings: Vec::new(),
            trade_url,
            relaxation_note,
            active_filters,
        });
    }

    // Stratified fetch of up to 20 items (2 batches of 10):
    // Batch 1 = [0..min(10, n)] (floor); Batch 2 = [10..n] if n <= 20, else stratified middle of top 50!
    // Dispatch Batch 1 & Batch 2 concurrently in `std::thread::scope` (parsing each batch inside
    // its own fetch thread!) whenever rate-limit headroom allows (`>= 2` tokens).
    let batches = select_stratified_batches(&ids);
    let now_epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);

    let fetch_urls: Vec<String> = batches
        .iter()
        .filter(|b| !b.is_empty())
        .map(|b| {
            format!(
                "{TRADE_API_BASE}/fetch/{}?query={query_id}&realm=poe2",
                b.join(",")
            )
        })
        .collect();

    let can_parallel_fetch = fetch_urls.len() == 2 && {
        let mut lim = ctx.limiter.lock().unwrap_or_else(|e| e.into_inner());
        lim.has_burst_headroom_at("fetch", 2, Instant::now())
    };

    if ctx.is_cancelled.is_some_and(|f| f()) {
        return Err(TradeApiError::Cancelled);
    }

    let category = target_features.category.as_str();
    let rates_in_ex = ctx.rates_in_ex;
    let divine_ex = ctx.divine_ex;
    let league = ctx.league;
    let fetch_and_parse = |url: &str| -> Result<Vec<MarketListing>, TradeApiError> {
        let resp = trade_http_request_cancellable(
            ctx.limiter,
            "fetch",
            "GET",
            url,
            None,
            ctx.is_cancelled,
        )?;
        if resp.status != 200 {
            return Err(TradeApiError::HttpStatus {
                status: resp.status,
                message: None,
            });
        }
        let mut parsed = Vec::with_capacity(10);
        parse_trade_fetch_body_into_in_league(
            &resp.body,
            category,
            rates_in_ex,
            divine_ex,
            now_epoch,
            Some(league),
            &mut parsed,
        );
        Ok(parsed)
    };

    let batch_results: Vec<Result<Vec<MarketListing>, TradeApiError>> = if can_parallel_fetch {
        let url0 = fetch_urls[0].as_str();
        let url1 = fetch_urls[1].as_str();
        std::thread::scope(|scope| {
            let h1 = scope.spawn(|| fetch_and_parse(url1));
            let r0 = fetch_and_parse(url0);
            let r1 = h1.join().unwrap_or_else(|_| {
                Err(TradeApiError::CurlFailed {
                    stderr: "GGG Trade fetch interrupted unexpectedly".to_string(),
                })
            });
            vec![r0, r1]
        })
    } else {
        let mut out = Vec::with_capacity(fetch_urls.len());
        for url in &fetch_urls {
            if ctx.is_cancelled.is_some_and(|f| f()) {
                return Err(TradeApiError::Cancelled);
            }
            let res = fetch_and_parse(url);
            let stop = res.is_err();
            out.push(res);
            if stop {
                break;
            }
        }
        out
    };
    if ctx.is_cancelled.is_some_and(|f| f()) {
        return Err(TradeApiError::Cancelled);
    }

    let mut listings: Vec<MarketListing> = Vec::new();
    let mut any_ok = false;
    let mut first_err: Option<TradeApiError> = None;
    for res in batch_results {
        match res {
            Ok(batch_listings) => {
                any_ok = true;
                if listings.is_empty() {
                    listings = batch_listings;
                } else {
                    listings.extend(batch_listings);
                }
            }
            Err(e) => {
                if first_err.is_none() {
                    first_err = Some(e);
                }
            }
        }
    }
    if !any_ok && let Some(err) = first_err {
        return Err(err);
    }

    Ok(LiveTradeComps {
        total_matches,
        listings,
        trade_url,
        relaxation_note,
        active_filters,
    })
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(super) fn execute_search_with_relaxation<F>(
    hdr: &ItemHeader,
    target_features: &ItemFeatures,
    base_filters: &[PriceFilterSpec],
    mut active_filters: Vec<PriceFilterSpec>,
    opts: &PriceQueryOptions,
    ctx: &TradeSearchContext<'_>,
    search_url: &str,
    mut final_payload_str: String,
    mut do_post: F,
) -> Result<
    (
        String,
        Vec<String>,
        u64,
        Option<String>,
        Vec<PriceFilterSpec>,
        String,
    ),
    TradeApiError,
>
where
    F: FnMut(&str, &str) -> Result<HttpResponse, TradeApiError>,
{
    let resp_0 = do_post(search_url, &final_payload_str)?;
    if resp_0.status != 200 {
        let ggg_msg = serde_json::from_str::<Value>(&resp_0.body)
            .ok()
            .and_then(|v| {
                v.get("error")
                    .and_then(|e| e.get("message"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            });
        return Err(TradeApiError::HttpStatus {
            status: resp_0.status,
            message: ggg_msg,
        });
    }

    let (mut query_id, mut ids, mut total_matches) = parse_trade_search_body(&resp_0.body)?;
    let mut relaxation_note: Option<String> = None;

    let has_search_headroom = |min_spare: usize| {
        let mut lim = ctx.limiter.lock().unwrap_or_else(|e| e.into_inner());
        lim.has_burst_headroom_at("search", min_spare, Instant::now())
    };

    // Single-hop rate-limit-safe fallback:
    // Step 0 (Strict AND, 1 POST) succeeds for >90% of items without wasting extra search quota.
    // Only when starved (< 3 matches) AND burst headroom has >= 2 spare tokens, fire AT MOST ONE
    // smart fallback POST so rapid inventory checks never trip GGG HTTP 429 cooldowns.
    if opts.custom_filters.is_none()
        && ids.len() < 3
        && !hdr.rarity.is_unique_like()
        && (opts.same_base || base_filters.iter().any(|f| f.enabled))
        && has_search_headroom(2)
    {
        if ctx.is_cancelled.is_some_and(|f| f()) {
            return Err(TradeApiError::Cancelled);
        }
        let initial_count = ids.len();
        let enabled_stat_flex_count = base_filters
            .iter()
            .filter(|f| f.enabled && !f.is_anchor && is_stat_filter_id(&f.id))
            .count();

        let (step_filters, step_code, note_prefix) = if initial_count >= 1 {
            (
                relaxed_filter_specs_with_mult(base_filters, 0.82),
                1u8,
                "Auto-relaxed roll floors".to_string(),
            )
        } else if enabled_stat_flex_count >= 2 {
            (
                relaxed_filter_specs_with_mult(base_filters, 0.78),
                2u8,
                format!(
                    "Auto-relaxed to match {}/{} flex mods",
                    enabled_stat_flex_count - 1,
                    enabled_stat_flex_count
                ),
            )
        } else {
            let (s3_filters, s3_label) = build_step2_filters(base_filters, target_features);
            (s3_filters, 3u8, s3_label)
        };

        let query_filters = if step_code == 3 {
            &step_filters
        } else {
            base_filters
        };
        let payload_rel = build_trade_query(hdr, target_features, query_filters, opts, step_code);
        if let Ok(payload_rel_str) = serde_json::to_string(&payload_rel) {
            if ctx.is_cancelled.is_some_and(|f| f()) {
                return Err(TradeApiError::Cancelled);
            }
            match do_post(search_url, &payload_rel_str) {
                Err(TradeApiError::Cancelled) => return Err(TradeApiError::Cancelled),
                Ok(resp_rel) if resp_rel.status == 200 => {
                    if let Ok((qid_r, ids_r, total_r)) = parse_trade_search_body(&resp_rel.body)
                        && ids_r.len() > initial_count
                        && (!qid_r.is_empty() || query_id.is_empty())
                    {
                        query_id = qid_r;
                        total_matches = total_r;
                        relaxation_note = Some(format!(
                            "{note_prefix} ({initial_count} to {} matches)",
                            ids_r.len()
                        ));
                        active_filters = step_filters;
                        ids = ids_r;
                        final_payload_str = payload_rel_str;
                    }
                }
                _ => {}
            }
        }
    }

    if ctx.is_cancelled.is_some_and(|f| f()) {
        return Err(TradeApiError::Cancelled);
    }
    validate_trade_search_query_id(total_matches, &query_id)?;
    Ok((
        query_id,
        ids,
        total_matches,
        relaxation_note,
        active_filters,
        final_payload_str,
    ))
}

pub(super) fn select_stratified_batches(ids: &[String]) -> Vec<Vec<String>> {
    let n = ids.len();
    if n == 0 {
        return Vec::new();
    }
    let b1 = ids[..n.min(10)].to_vec();
    if n <= 10 {
        return vec![b1];
    }
    let b2 = if n <= 20 {
        ids[10..n].to_vec()
    } else {
        let cap = n.min(50);
        let mid = ((cap - 10) / 2).max(10);
        let end = (mid + 10).min(n);
        ids[mid..end].to_vec()
    };
    vec![b1, b2]
}
