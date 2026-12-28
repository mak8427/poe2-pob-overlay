use super::filters::build_default_filters;
use super::listings::parse_trade_fetch_body_into_in_league;
use super::query::{
    build_step2_filters, build_trade_query, build_trade_query_web_url, is_stat_filter_id,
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
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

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
        lim.check_allowed_at(bucket, started_at)?;
        lim.begin_in_flight_at(bucket, started_at);
    }
    let mut in_flight_guard = InFlightGuard {
        limiter,
        bucket,
        active: true,
    };

    let mut cmd = Command::new("curl");
    cmd.args([
        "-sS",
        "-g",
        "-D",
        "-",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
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

    let (status_res, stdout_bytes, stderr_bytes, cancelled) = if let Some(cancel_fn) = is_cancelled {
        let mut child_out = child.stdout.take();
        let mut child_err = child.stderr.take();
        std::thread::scope(|s| {
            let t_out = s.spawn(move || {
                let mut buf = Vec::with_capacity(8192);
                if let Some(ref mut r) = child_out {
                    let _ = r.read_to_end(&mut buf);
                }
                buf
            });
            let t_err = s.spawn(move || {
                let mut buf = Vec::new();
                if let Some(ref mut r) = child_err {
                    let _ = r.read_to_end(&mut buf);
                }
                buf
            });
            let mut was_cancelled = false;
            let st_res = loop {
                match child.try_wait() {
                    Ok(Some(st)) => break Ok(st),
                    Ok(None) => {
                        if cancel_fn() {
                            was_cancelled = true;
                            let _ = child.kill();
                            let _ = child.wait();
                            break Err(TradeApiError::Cancelled);
                        }
                        std::thread::sleep(Duration::from_millis(25));
                    }
                    Err(e) => break Err(TradeApiError::Transport(e)),
                }
            };
            let out_b = t_out.join().unwrap_or_default();
            let err_b = t_err.join().unwrap_or_default();
            (st_res, out_b, err_b, was_cancelled)
        })
    } else {
        match child.wait_with_output() {
            Ok(o) => (Ok(o.status), o.stdout, o.stderr, false),
            Err(e) => (
                Err(TradeApiError::Transport(e)),
                Vec::new(),
                Vec::new(),
                false,
            ),
        }
    };

    if cancelled {
        return Err(TradeApiError::Cancelled);
    }
    let exit_status = status_res?;
    if !exit_status.success() {
        let stderr = String::from_utf8_lossy(&stderr_bytes);
        return Err(TradeApiError::CurlFailed {
            stderr: stderr.trim().to_string(),
        });
    }

    let parsed = parse_curl_http_response(&stdout_bytes)?;
    let cooldown_429_secs = {
        let now = Instant::now();
        let mut lim = limiter.lock().unwrap_or_else(|e| e.into_inner());
        lim.finish_in_flight(bucket);
        in_flight_guard.disarm();
        lim.update_from_headers_with_start(
            bucket,
            parsed.status,
            &parsed.headers,
            started_at,
            now,
        );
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

/// Parses raw `curl -sS -D -` output containing one or more HTTP header blocks followed by body.
pub(super) fn parse_curl_http_response(raw: &[u8]) -> Result<HttpResponse, TradeApiError> {
    let text = String::from_utf8_lossy(raw);
    let mut rest = text.as_ref();
    let mut final_status = 0u16;
    let mut final_headers: Vec<(String, String)> = Vec::new();

    loop {
        if !rest.starts_with("HTTP/") {
            break;
        }
        let split_pos = match (rest.find("\r\n\r\n"), rest.find("\n\n")) {
            (Some(a), Some(b)) => {
                if a <= b {
                    Some((a, 4usize))
                } else {
                    Some((b, 2usize))
                }
            }
            (Some(a), None) => Some((a, 4usize)),
            (None, Some(b)) => Some((b, 2usize)),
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
    let mut active_filters = base_filters.clone();

    let enc_league = percent_encode_component(ctx.league);
    let search_url = format!("{TRADE_API_BASE}/search/poe2/{enc_league}");

    let payload_0 = build_trade_query(hdr, target_features, &active_filters, opts, 0);
    let mut final_payload = payload_0.clone();
    let payload_0_str = serde_json::to_string(&payload_0)?;

    let resp_0 = trade_http_request_cancellable(
        ctx.limiter,
        "search",
        "POST",
        &search_url,
        Some(&payload_0_str),
        ctx.is_cancelled,
    )?;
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
        let initial_count = ids.len();
        let enabled_stat_flex_count = base_filters
            .iter()
            .filter(|f| f.enabled && !f.is_anchor && is_stat_filter_id(&f.id))
            .count();

        let (step_filters, step_code, note_prefix) = if initial_count >= 1 {
            (
                relaxed_filter_specs_with_mult(&base_filters, 0.82),
                1u8,
                "Auto-relaxed roll floors".to_string(),
            )
        } else if enabled_stat_flex_count >= 2 {
            (
                relaxed_filter_specs_with_mult(&base_filters, 0.78),
                2u8,
                format!(
                    "Auto-relaxed to match {}/{} flex mods",
                    enabled_stat_flex_count - 1,
                    enabled_stat_flex_count
                ),
            )
        } else {
            let (s3_filters, s3_label) = build_step2_filters(&base_filters, target_features);
            (s3_filters, 3u8, s3_label)
        };

        let query_filters = if step_code == 3 {
            &step_filters
        } else {
            &base_filters
        };
        let payload_rel = build_trade_query(hdr, target_features, query_filters, opts, step_code);
        if let Ok(payload_rel_str) = serde_json::to_string(&payload_rel)
            && !ctx.is_cancelled.is_some_and(|f| f())
            && let Ok(resp_rel) = trade_http_request_cancellable(
                ctx.limiter,
                "search",
                "POST",
                &search_url,
                Some(&payload_rel_str),
                ctx.is_cancelled,
            )
            && resp_rel.status == 200
            && let Ok((qid_r, ids_r, total_r)) = parse_trade_search_body(&resp_rel.body)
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
            final_payload = payload_rel;
        }
    }

    validate_trade_search_query_id(total_matches, &query_id)?;
    let trade_url = build_trade_query_web_url(ctx.league, &final_payload, Some(&query_id));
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
    // Dispatch Batch 1 & Batch 2 concurrently in `std::thread::scope` whenever rate-limit
    // headroom allows (`>= 2` tokens), halving `/fetch` latency without risking 429s!
    let batches = select_stratified_batches(&ids);
    let now_epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);

    let fetch_urls: Vec<String> = batches
        .iter()
        .filter(|b| !b.is_empty())
        .map(|b| format!("{TRADE_API_BASE}/fetch/{}?query={query_id}&realm=poe2", b.join(",")))
        .collect();

    let can_parallel_fetch = fetch_urls.len() == 2 && {
        let mut lim = ctx.limiter.lock().unwrap_or_else(|e| e.into_inner());
        lim.has_burst_headroom_at("fetch", 2, Instant::now())
    };

    if ctx.is_cancelled.is_some_and(|f| f()) {
        return Err(TradeApiError::Cancelled);
    }

    let responses: Vec<Result<HttpResponse, TradeApiError>> = if can_parallel_fetch {
        let lim = ctx.limiter;
        let cancel_opt = ctx.is_cancelled;
        let url0 = fetch_urls[0].as_str();
        let url1 = fetch_urls[1].as_str();
        std::thread::scope(|scope| {
            let h1 = scope.spawn(move || {
                trade_http_request_cancellable(lim, "fetch", "GET", url1, None, cancel_opt)
            });
            let r0 = trade_http_request_cancellable(lim, "fetch", "GET", url0, None, cancel_opt);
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
            let res = trade_http_request_cancellable(
                ctx.limiter,
                "fetch",
                "GET",
                url,
                None,
                ctx.is_cancelled,
            );
            let stop = !matches!(&res, Ok(r) if r.status == 200);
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

    let mut listings: Vec<MarketListing> = Vec::with_capacity(20);
    let mut any_ok = false;
    let mut first_err: Option<TradeApiError> = None;
    for res in responses {
        match res {
            Ok(resp) if resp.status == 200 => {
                any_ok = true;
                parse_trade_fetch_body_into_in_league(
                    &resp.body,
                    &target_features.category,
                    ctx.rates_in_ex,
                    ctx.divine_ex,
                    now_epoch,
                    Some(ctx.league),
                    &mut listings,
                );
            }
            Ok(resp) => {
                if first_err.is_none() {
                    first_err = Some(TradeApiError::HttpStatus {
                        status: resp.status,
                        message: None,
                    });
                }
            }
            Err(e) => {
                if first_err.is_none() {
                    first_err = Some(e);
                }
            }
        }
    }
    if !any_ok
        && let Some(err) = first_err
    {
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
