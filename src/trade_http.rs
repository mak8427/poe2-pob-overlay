use crate::config::{AppConfig, ScoringWeights};
use crate::daemon::sync_shared_economy_into;
use crate::pob::{PobEngine, is_poe_item};
use crate::price::PriceService;
use crate::runtime::{DaemonRuntime, LazyWorkerPool, PermitCounter, PermitGuard};
use crate::types::{
    ComparisonResult, ItemRarity, SlotDecision, SlotEvaluation, SlotVerdict, WaystoneSeverity,
};
use crate::{
    PriceDispatcher, UiEvent, attach_sell_policy, default_price_options, lock_engine,
    reload_config_and_notify_ui, resolve_active_league_no_reload, resolve_league_with_hint,
    spawn_background_guide_fetch,
};
use poe2_core::text::{contains_ascii_ci, round1, round2, starts_with_ascii_ci};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap};
use std::env;
use std::fmt::Write as _;
use std::io::{BufRead, BufReader, ErrorKind, IoSlice, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[inline]
fn contains_ascii_ci_any(haystack: &str, needle: &str) -> bool {
    let nb = needle.as_bytes();
    let hb = haystack.as_bytes();
    if nb.is_empty() {
        return true;
    }
    if nb.len() > hb.len() {
        return false;
    }
    let first = nb[0].to_ascii_lowercase();
    let limit = hb.len() - nb.len();
    let mut i = 0;
    while i <= limit {
        if hb[i].to_ascii_lowercase() == first && hb[i..i + nb.len()].eq_ignore_ascii_case(nb) {
            return true;
        }
        i += 1;
    }
    false
}

pub const DEFAULT_TRADE_HTTP_PORT: u16 = 47621;
pub const DEFAULT_DIVINE_EXALT_RATE: f64 = 100.0;
pub const DEFAULT_CHAOS_EXALT_RATE: f64 = 3.0;
pub const BOOKMARKLET_VER: u32 = 9;

const MAX_RANK_BODY_BYTES: usize = 2 * 1024 * 1024;
const MAX_INSPECT_BODY_BYTES: usize = 64 * 1024;
const MAX_HEADER_LINE_BYTES: usize = 8 * 1024;
const MAX_HEADER_COUNT: usize = 64;
const MAX_CONCURRENT_CONNS: usize = 16;
const MAX_BATCH_ITEMS: usize = 100;
const ENGINE_LOCK_CHUNK_SIZE: usize = 8;
const REQUEST_DEADLINE_SECS: u64 = 10;
const MAX_RANK_CLIENTS: usize = 64;

const TRADE_RANKER_JS_TEMPLATE: &str = include_str!("../assets/trade_ranker.js");
const TRADE_SETUP_HTML_TEMPLATE: &str = include_str!("../assets/trade_setup.html");

/// Owned mutable state for the local Trade Ranker HTTP server (connection permit cap,
/// per-client-tab rank cancellation generations, and cached escaped bookmarklet href).
#[derive(Clone, Default)]
pub(crate) struct TradeHttpState {
    conn_permits: PermitCounter,
    rank_gens: Arc<Mutex<HashMap<String, (u64, Instant)>>>,
    href_cache: Arc<Mutex<Option<CachedBookmarkletHref>>>,
}

impl TradeHttpState {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn try_acquire_conn(&self) -> Option<PermitGuard> {
        self.conn_permits.try_acquire(MAX_CONCURRENT_CONNS)
    }

    pub(crate) fn next_rank_gen(&self, client_id: &str) -> u64 {
        let mut map = self.rank_gens.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        if map.len() >= MAX_RANK_CLIENTS && !map.contains_key(client_id) {
            let cutoff = now.checked_sub(Duration::from_secs(30 * 60));
            if let Some(c) = cutoff {
                map.retain(|_, (_, ts)| *ts >= c);
            }
            if map.len() >= MAX_RANK_CLIENTS
                && let Some(oldest) = map
                    .iter()
                    .min_by_key(|(_, (_, ts))| *ts)
                    .map(|(k, _)| k.clone())
            {
                map.remove(&oldest);
            }
        }
        let entry = map.entry(client_id.to_string()).or_insert((0, now));
        entry.0 = entry.0.wrapping_add(1).max(1);
        entry.1 = now;
        entry.0
    }

    pub(crate) fn is_rank_gen_current(&self, client_id: &str, expected: u64) -> bool {
        let map = self.rank_gens.lock().unwrap_or_else(|e| e.into_inner());
        map.get(client_id).is_some_and(|&(g, _)| g == expected)
    }

    pub(crate) fn cached_bookmarklet_href_escaped(&self, port: u16, div_rate: f64) -> Arc<String> {
        let div_str = format_div_rate(div_rate);
        {
            let guard = self.href_cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(ref cached) = *guard
                && cached.port == port
                && cached.div_rate == div_str
            {
                return Arc::clone(&cached.href_esc);
            }
        }
        let js = build_bookmarklet_js(port, div_rate);
        let href = percent_encode_bookmarklet(&js);
        let href_esc = Arc::new(html_escape(&href).into_owned());
        let mut guard = self.href_cache.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(CachedBookmarkletHref {
            port,
            div_rate: div_str,
            href_esc: Arc::clone(&href_esc),
        });
        href_esc
    }
}

pub fn resolve_port(cfg: &AppConfig) -> u16 {
    if let Some(p) = env::var("POE2_OVERLAY_HTTP_PORT")
        .ok()
        .and_then(|s| s.parse::<u16>().ok())
        .filter(|&p| p > 1024)
    {
        return p;
    }
    if cfg.trade.port > 1024 {
        cfg.trade.port
    } else {
        DEFAULT_TRADE_HTTP_PORT
    }
}

pub fn resolve_divine_exalt_rate(cfg: &AppConfig) -> f64 {
    if cfg.trade.divine_exalt_rate.is_finite() && cfg.trade.divine_exalt_rate > 0.0 {
        cfg.trade.divine_exalt_rate
    } else {
        DEFAULT_DIVINE_EXALT_RATE
    }
}

pub fn resolve_chaos_exalt_rate(cfg: &AppConfig) -> f64 {
    if cfg.trade.chaos_exalt_rate.is_finite() && cfg.trade.chaos_exalt_rate > 0.0 {
        cfg.trade.chaos_exalt_rate
    } else {
        DEFAULT_CHAOS_EXALT_RATE
    }
}

fn resolve_live_or_fallback_rates(
    div_fallback: f64,
    chaos_fallback: f64,
    price_svc: &PriceService,
    league: &str,
) -> (f64, f64) {
    if let Some((live_div, live_chaos)) = price_svc.try_live_rates(league) {
        let div_rate = if live_div.is_finite() && live_div > 0.0 {
            live_div
        } else {
            div_fallback
        };
        let chaos_rate = if live_chaos.is_finite() && live_chaos > 0.0 {
            live_chaos
        } else {
            chaos_fallback
        };
        return (div_rate, chaos_rate);
    }
    (div_fallback, chaos_fallback)
}

#[derive(Debug, Deserialize)]
struct RankRequest {
    #[serde(default)]
    client_id: Option<String>,
    #[serde(default)]
    focus_skill: Option<String>,
    #[serde(default)]
    sort_by: Option<String>,
    #[serde(default)]
    fresh_only: bool,
    #[serde(default)]
    normalize_q20: bool,
    #[serde(default)]
    divine_exalt_rate: Option<f64>,
    #[serde(default)]
    items: Vec<TradeItemInput>,
}

#[derive(Debug, Deserialize)]
struct TradeItemInput {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    base: String,
    #[serde(default)]
    price_text: String,
    #[serde(default)]
    seller: String,
    #[serde(default)]
    age_text: String,
    #[serde(default)]
    online_status: String,
    #[serde(default)]
    raw_text: String,
}

#[derive(Debug, Clone, Serialize)]
struct TradeSkillSnap {
    name: String,
    is_main: bool,
    dps_old: f64,
    dps_new: f64,
    dps_pct: f64,
}

#[derive(Debug, Clone, Serialize)]
struct ScoreWeightsSnap {
    dps: f64,
    ehp: f64,
    max_hit: f64,
}

#[derive(Debug, Clone, Serialize)]
struct BaseScoreParts {
    ehp_pct: f64,
    ehp_inf: bool,
    max_hit_pct: f64,
    res_bonus: f64,
    qol_bonus: f64,
    guide_bonus: f64,
    fresh_bonus: f64,
    blocker_penalty: f64,
    price_exalt: Option<f64>,
    price_raw_divines: Option<f64>,
    weights: ScoreWeightsSnap,
    unusable: bool,
    hard_equip_blocked: bool,
    freshness: String,
    age_hours: Option<f64>,
    main_label: String,
    main_dps_old: f64,
    main_dps_new: f64,
    main_dps_pct: f64,
    combo_dps_old: f64,
    combo_dps_new: f64,
    combo_dps_pct: f64,
}

/// Tier rank assigned to Trade Ranker items (`RankedTradeItem.tier`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum TradeTier {
    #[serde(rename = "GOD")]
    God,
    #[serde(rename = "S")]
    S,
    #[serde(rename = "A")]
    A,
    #[serde(rename = "B")]
    B,
    #[serde(rename = "C")]
    C,
    #[default]
    #[serde(rename = "SKIP", other)]
    Skip,
}

impl TradeTier {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::God => "GOD",
            Self::S => "S",
            Self::A => "A",
            Self::B => "B",
            Self::C => "C",
            Self::Skip => "SKIP",
        }
    }
}

impl std::fmt::Display for TradeTier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Serialize)]
struct TradeSlotOption {
    slot: String,
    decision: SlotDecision,
    verdict: SlotVerdict,
    life_diff: f64,
    res_summary: String,
    guide_pct: Option<f64>,
    highlights: Vec<String>,
    blockers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    breakage: Option<crate::types::BuildBreakageReport>,
    skills: Vec<TradeSkillSnap>,
    base_score_parts: BaseScoreParts,
}

#[derive(Debug, Serialize)]
struct RankedTradeItem {
    id: String,
    rank: usize,
    tier: TradeTier,
    score: f64,
    value_score: f64,
    name: String,
    base: String,
    rarity: ItemRarity,
    slot: String,
    price_text: String,
    price_exalt: Option<f64>,
    seller: String,
    age_text: String,
    age_hours: Option<f64>,
    freshness: String,
    online_status: String,
    decision: SlotDecision,
    verdict: SlotVerdict,
    focus_label: String,
    dps_old: f64,
    dps_new: f64,
    dps_pct: f64,
    ehp_pct: f64,
    ehp_inf: bool,
    max_hit_pct: f64,
    life_diff: f64,
    armour_item: f64,
    res_summary: String,
    guide_pct: Option<f64>,
    highlights: Vec<String>,
    blockers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    breakage: Option<crate::types::BuildBreakageReport>,
    skills: Vec<TradeSkillSnap>,
    base_score_parts: BaseScoreParts,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    slot_options: Vec<TradeSlotOption>,
    ok: bool,
    error: Option<String>,
}

#[derive(Debug, Serialize)]
struct RankSuccessResponse {
    ok: bool,
    bookmarklet_version: u32,
    build_rev: String,
    normalize_q20: bool,
    divine_exalt_rate: f64,
    live_divine_exalt_rate: f64,
    chaos_exalt_rate: f64,
    elapsed_ms: f64,
    evaluated: usize,
    total_submitted: usize,
    truncated: bool,
    build_name: String,
    character_class: String,
    level: i64,
    main_skill: String,
    active_focus: String,
    sort_by: String,
    available_skills: Vec<String>,
    items: Vec<RankedTradeItem>,
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
enum RankResponse {
    Cancelled {
        ok: bool,
        cancelled: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<&'static str>,
    },
    Success(Box<RankSuccessResponse>),
}

#[derive(Debug, Deserialize)]
struct InspectRequest {
    #[serde(default)]
    raw_text: String,
}

#[derive(Debug)]
struct HttpHeaders {
    method: String,
    path: String,
    host: Option<String>,
    origin: Option<String>,
    sec_fetch_site: Option<String>,
    sec_fetch_mode: Option<String>,
    content_type: Option<String>,
    content_len: Option<usize>,
    expect_continue: bool,
}

struct RankContext<'a> {
    focus_skill: Option<&'a str>,
    sort_by: &'a str,
    weights: &'a ScoringWeights,
    div_rate: f64,
    chaos_rate: f64,
}

pub(crate) fn spawn_trade_http_server(
    engine: Arc<Mutex<PobEngine>>,
    price_svc: Arc<PriceService>,
    price_dispatcher: PriceDispatcher,
    rt: DaemonRuntime,
    port: u16,
) {
    let addr = format!("127.0.0.1:{port}");
    let http_state = TradeHttpState::new();
    let _ = thread::Builder::new()
        .name("trade-http-accept".to_string())
        .stack_size(if cfg!(debug_assertions) {
            512 * 1024
        } else {
            256 * 1024
        })
        .spawn(move || {
            let listener = match TcpListener::bind(&addr) {
                Ok(l) => l,
                Err(e) => {
                    eprintln!("trade_http: failed to bind http://{addr}: {e}");
                    return;
                }
            };
            println!("poe2-pob-overlay trade ranker listening on http://{addr}/");
            let worker_pool = LazyWorkerPool::new(
                "trade-http-req",
                512 * 1024,
                MAX_CONCURRENT_CONNS,
                Duration::from_secs(30),
                rt.shutdown.clone(),
            );
            loop {
                if rt.shutdown.is_requested() {
                    break;
                }
                let mut stream = match listener.accept() {
                    Ok((s, _)) => s,
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    Err(e) => {
                        if rt.shutdown.is_requested() {
                            break;
                        }
                        eprintln!("trade_http: accept error ({e}); backing off briefly");
                        thread::sleep(Duration::from_millis(50));
                        continue;
                    }
                };
                if rt.shutdown.is_requested() {
                    break;
                }
                let _ = stream.set_nodelay(true);
                let Some(permit) = http_state.try_acquire_conn() else {
                    let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
                    write_http_response(
                        &mut stream,
                        503,
                        "Service Unavailable",
                        "application/json",
                        None,
                        br#"{"ok":false,"error":"too many concurrent requests"}"#,
                    );
                    continue;
                };
                let eng = engine.clone();
                let psvc = price_svc.clone();
                let pdisp = price_dispatcher.clone();
                let conn_state = http_state.clone();
                let conn_rt = rt.clone();
                if let Err(e) = worker_pool.execute(move || {
                    let _permit = permit;
                    handle_connection(stream, eng, psvc, pdisp, conn_state, conn_rt, port);
                }) {
                    eprintln!("trade_http: failed to dispatch request worker: {e}");
                }
            }
        });
}

#[inline]
fn matches_host_opt_port(h: &str, expected: &str, port: u16) -> bool {
    if h.eq_ignore_ascii_case(expected) {
        return true;
    }
    if h.len() > expected.len() + 1
        && h.get(..expected.len())
            .is_some_and(|p| p.eq_ignore_ascii_case(expected))
        && let Some(p_str) = h[expected.len()..].strip_prefix(':')
    {
        return !p_str.is_empty()
            && !p_str.starts_with('0')
            && p_str.bytes().all(|b| b.is_ascii_digit())
            && p_str.parse::<u16>() == Ok(port);
    }
    false
}

#[inline]
fn matches_prefix_port(s: &str, prefix: &str, port: u16) -> bool {
    if s.len() > prefix.len()
        && s.get(..prefix.len())
            .is_some_and(|p| p.eq_ignore_ascii_case(prefix))
    {
        let p_str = &s[prefix.len()..];
        return !p_str.is_empty()
            && !p_str.starts_with('0')
            && p_str.bytes().all(|b| b.is_ascii_digit())
            && p_str.parse::<u16>() == Ok(port);
    }
    false
}

fn is_allowed_host(host: &str, port: u16) -> bool {
    let h = host.trim();
    matches_host_opt_port(h, "127.0.0.1", port)
        || matches_host_opt_port(h, "localhost", port)
        || matches_host_opt_port(h, "[::1]", port)
}

fn is_allowed_origin(origin: &str, port: u16) -> bool {
    let o = origin.trim();
    o.eq_ignore_ascii_case("https://www.pathofexile.com")
        || o.eq_ignore_ascii_case("https://pathofexile.com")
        || matches_prefix_port(o, "http://127.0.0.1:", port)
        || matches_prefix_port(o, "http://localhost:", port)
}

fn is_sec_fetch_allowed(hdrs: &HttpHeaders) -> bool {
    if hdrs.origin.is_some() {
        return true;
    }
    if hdrs
        .sec_fetch_site
        .as_deref()
        .is_some_and(|s| s.eq_ignore_ascii_case("cross-site"))
    {
        return hdrs
            .sec_fetch_mode
            .as_deref()
            .is_some_and(|m| m.eq_ignore_ascii_case("navigate"));
    }
    true
}

fn handle_connection(
    stream: TcpStream,
    engine: Arc<Mutex<PobEngine>>,
    price_svc: Arc<PriceService>,
    price_dispatcher: PriceDispatcher,
    http_state: TradeHttpState,
    rt: DaemonRuntime,
    port: u16,
) {
    let deadline = Instant::now() + Duration::from_secs(REQUEST_DEADLINE_SECS);
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(REQUEST_DEADLINE_SECS)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(60)));

    let mut reader = BufReader::new(stream);
    let hdrs = match read_http_headers(&mut reader, deadline) {
        Ok(h) => h,
        Err((status, reason, msg)) => {
            if status != 0 {
                let body =
                    serde_json::to_vec(&json!({ "ok": false, "error": msg })).unwrap_or_default();
                write_http_response(
                    reader.get_mut(),
                    status,
                    reason,
                    "application/json",
                    None,
                    &body,
                );
            }
            return;
        }
    };

    // Enforce strict Host allowlist (blocks DNS rebinding attacks against localhost)
    match hdrs.host.as_deref() {
        Some(h) if is_allowed_host(h, port) => {}
        _ => {
            write_http_response(
                reader.get_mut(),
                403,
                "Forbidden",
                "application/json",
                None,
                br#"{"ok":false,"error":"host not allowed"}"#,
            );
            return;
        }
    }

    // Enforce strict Origin allowlist when Origin header is present (blocks random websites from CSRF/exfil)
    let allowed_origin = match hdrs.origin.as_deref() {
        Some(o) if is_allowed_origin(o, port) => Some(o),
        Some(_) => {
            write_http_response(
                reader.get_mut(),
                403,
                "Forbidden",
                "application/json",
                None,
                br#"{"ok":false,"error":"origin not allowed"}"#,
            );
            return;
        }
        None => None,
    };

    // Block cross-site no-Origin subresource/form/fetch requests (allow top-level browser navigations)
    if !is_sec_fetch_allowed(&hdrs) {
        write_http_response(
            reader.get_mut(),
            403,
            "Forbidden",
            "application/json",
            None,
            br#"{"ok":false,"error":"cross-site request blocked"}"#,
        );
        return;
    }

    if hdrs.method == "OPTIONS" {
        write_http_response(
            reader.get_mut(),
            204,
            "No Content",
            "text/plain",
            allowed_origin,
            b"",
        );
        return;
    }

    let clean_path = hdrs.path.split('?').next().unwrap_or(&hdrs.path);

    match (hdrs.method.as_str(), clean_path) {
        ("GET", "/") | ("GET", "/setup") => {
            let (summary, div_fb, chaos_fb, league, pending_guide) = {
                let mut eng = rt.lock_engine_foreground(&engine);
                reload_config_and_notify_ui(&mut eng, Some(price_svc.as_ref()), &rt);
                let summary = eng.build_summary_for_trade();
                let league = resolve_active_league_no_reload(&mut eng, Some(price_svc.as_ref()));
                let pending = eng.pending_remote_guide_source();
                (
                    summary,
                    resolve_divine_exalt_rate(&eng.config),
                    resolve_chaos_exalt_rate(&eng.config),
                    league,
                    pending,
                )
            };
            if let Some(src) = pending_guide {
                spawn_background_guide_fetch(engine.clone(), src, false, rt.clone());
            }
            let effective_league = price_svc.effective_league(&league);
            let (div_rate, _) =
                resolve_live_or_fallback_rates(div_fb, chaos_fb, &price_svc, &effective_league);
            let html = render_setup_html(&http_state, port, div_rate, &summary);
            write_http_response(
                reader.get_mut(),
                200,
                "OK",
                "text/html; charset=utf-8",
                allowed_origin,
                html.as_bytes(),
            );
        }
        ("GET", "/status") => {
            let (mut summary, div_fb, chaos_fb, league, pending_guide) = {
                let mut eng = rt.lock_engine_foreground(&engine);
                reload_config_and_notify_ui(&mut eng, Some(price_svc.as_ref()), &rt);
                let summary = eng.build_summary_for_trade();
                let league = resolve_active_league_no_reload(&mut eng, Some(price_svc.as_ref()));
                let pending = eng.pending_remote_guide_source();
                (
                    summary,
                    resolve_divine_exalt_rate(&eng.config),
                    resolve_chaos_exalt_rate(&eng.config),
                    league,
                    pending,
                )
            };
            if let Some(src) = pending_guide {
                spawn_background_guide_fetch(engine.clone(), src, false, rt.clone());
            }
            let effective_league = price_svc.effective_league(&league);
            let (div_rate, chaos_rate) =
                resolve_live_or_fallback_rates(div_fb, chaos_fb, &price_svc, &effective_league);
            if let Some(obj) = summary.as_object_mut() {
                obj.insert("league".to_string(), json!(effective_league));
                obj.insert("divine_exalt_rate".to_string(), json!(div_rate));
                obj.insert("chaos_exalt_rate".to_string(), json!(chaos_rate));
            }
            let bytes = serde_json::to_vec(&summary).unwrap_or_default();
            write_http_response(
                reader.get_mut(),
                200,
                "OK",
                "application/json",
                allowed_origin,
                &bytes,
            );
        }
        ("POST", "/rank") => {
            if !is_json_content_type(hdrs.content_type.as_deref()) {
                write_http_response(
                    reader.get_mut(),
                    415,
                    "Unsupported Media Type",
                    "application/json",
                    allowed_origin,
                    br#"{"ok":false,"error":"Content-Type must be application/json"}"#,
                );
                return;
            }
            let body = match read_http_body(&mut reader, &hdrs, MAX_RANK_BODY_BYTES, deadline) {
                Ok(b) => b,
                Err((status, reason, msg)) => {
                    let err = serde_json::to_vec(&json!({ "ok": false, "error": msg }))
                        .unwrap_or_default();
                    write_http_response(
                        reader.get_mut(),
                        status,
                        reason,
                        "application/json",
                        allowed_origin,
                        &err,
                    );
                    return;
                }
            };
            let parsed: RankRequest = match serde_json::from_slice(&body) {
                Ok(r) => r,
                Err(e) => {
                    let err = serde_json::to_vec(&json!({
                        "ok": false,
                        "error": format!("Invalid JSON body: {e}")
                    }))
                    .unwrap_or_default();
                    write_http_response(
                        reader.get_mut(),
                        400,
                        "Bad Request",
                        "application/json",
                        allowed_origin,
                        &err,
                    );
                    return;
                }
            };
            let resp = handle_rank_batch(&engine, &price_svc, &http_state, &rt, parsed);
            let est_cap = match &resp {
                RankResponse::Success(s) => 1024 + s.evaluated * 2048,
                RankResponse::Cancelled { .. } => 128,
            };
            let mut bytes = Vec::with_capacity(est_cap);
            let _ = serde_json::to_writer(&mut bytes, &resp);
            write_http_response(
                reader.get_mut(),
                200,
                "OK",
                "application/json",
                allowed_origin,
                &bytes,
            );
        }
        ("POST", "/inspect") => {
            if !is_json_content_type(hdrs.content_type.as_deref()) {
                write_http_response(
                    reader.get_mut(),
                    415,
                    "Unsupported Media Type",
                    "application/json",
                    allowed_origin,
                    br#"{"ok":false,"error":"Content-Type must be application/json"}"#,
                );
                return;
            }
            let body = match read_http_body(&mut reader, &hdrs, MAX_INSPECT_BODY_BYTES, deadline) {
                Ok(b) => b,
                Err((status, reason, msg)) => {
                    let err = serde_json::to_vec(&json!({ "ok": false, "error": msg }))
                        .unwrap_or_default();
                    write_http_response(
                        reader.get_mut(),
                        status,
                        reason,
                        "application/json",
                        allowed_origin,
                        &err,
                    );
                    return;
                }
            };
            let parsed: InspectRequest = match serde_json::from_slice(&body) {
                Ok(r) => r,
                Err(e) => {
                    let err = serde_json::to_vec(&json!({
                        "ok": false,
                        "error": format!("Invalid JSON body: {e}")
                    }))
                    .unwrap_or_default();
                    write_http_response(
                        reader.get_mut(),
                        400,
                        "Bad Request",
                        "application/json",
                        allowed_origin,
                        &err,
                    );
                    return;
                }
            };
            if parsed.raw_text.trim().is_empty() || !is_poe_item(&parsed.raw_text) {
                write_http_response(
                    reader.get_mut(),
                    400,
                    "Bad Request",
                    "application/json",
                    allowed_origin,
                    br#"{"ok":false,"error":"not a valid equippable PoE 2 item"}"#,
                );
                return;
            }
            let (mut res, price_cfg, league, pending_guide) = {
                let mut eng = rt.lock_engine_foreground(&engine);
                reload_config_and_notify_ui(&mut eng, Some(price_svc.as_ref()), &rt);
                let pre_league =
                    resolve_league_with_hint(&eng.config.price, eng.cached_character_league());
                sync_shared_economy_into(&mut eng, price_svc.as_ref(), &pre_league);
                let res = eng.compare(&parsed.raw_text);
                let price_cfg = eng.config.price.clone();
                let league = if !res.character.last_league.trim().is_empty() {
                    let lg = resolve_league_with_hint(&price_cfg, &res.character.last_league);
                    if !lg.eq_ignore_ascii_case(&pre_league) {
                        sync_shared_economy_into(&mut eng, price_svc.as_ref(), &lg);
                    }
                    lg
                } else {
                    let lg = resolve_active_league_no_reload(&mut eng, None);
                    if !lg.eq_ignore_ascii_case(&pre_league) {
                        sync_shared_economy_into(&mut eng, price_svc.as_ref(), &lg);
                    }
                    lg
                };
                let pending = eng.pending_remote_guide_source();
                (res, price_cfg, league, pending)
            };
            if let Some(src) = pending_guide {
                spawn_background_guide_fetch(engine.clone(), src, false, rt.clone());
            }
            if price_cfg.enabled {
                attach_sell_policy(&mut res, &price_svc, &price_cfg, &league);

                if let Some(est) = price_svc.try_instant_economy_price(&parsed.raw_text, &league) {
                    res.price = Some(est);
                } else if res.waystone.is_none() {
                    let opts = default_price_options(&price_cfg);
                    if let Some(cached) =
                        price_svc.try_cached_live_price(&parsed.raw_text, &league, &opts)
                    {
                        res.price = Some(cached);
                    } else {
                        let mut placeholder =
                            price_svc.build_loading_placeholder(&parsed.raw_text, &league, &opts);
                        placeholder.loading = false;
                        res.price = Some(placeholder);
                    }
                }
            }
            price_dispatcher.cancel_pending();
            let ok = res.ok;
            let err = res.error.clone();
            rt.ui.send(UiEvent::Show {
                result: Box::new(res),
                price_gen: None,
            });
            let bytes = serde_json::to_vec(&json!({ "ok": ok, "error": err })).unwrap_or_default();
            write_http_response(
                reader.get_mut(),
                200,
                "OK",
                "application/json",
                allowed_origin,
                &bytes,
            );
        }
        _ => {
            write_http_response(
                reader.get_mut(),
                404,
                "Not Found",
                "application/json",
                allowed_origin,
                br#"{"ok":false,"error":"not found"}"#,
            );
        }
    }
}

fn is_json_content_type(ct: Option<&str>) -> bool {
    ct.is_some_and(|v| {
        v.split(';')
            .next()
            .unwrap_or("")
            .trim()
            .eq_ignore_ascii_case("application/json")
    })
}

fn read_bounded_line_into<R: BufRead>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    max_bytes: usize,
    deadline: Instant,
    mut set_timeout: impl FnMut(&mut R, Duration),
) -> Result<bool, (u16, &'static str, &'static str)> {
    buf.clear();
    let mut total = 0usize;
    loop {
        let now = Instant::now();
        if now >= deadline {
            return Err((408, "Request Timeout", "request timed out"));
        }
        set_timeout(reader, deadline.saturating_duration_since(now));
        let avail = match reader.fill_buf() {
            Ok(b) => b,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                return Err((408, "Request Timeout", "request timed out"));
            }
            Err(_) => return Err((400, "Bad Request", "malformed request headers")),
        };
        if avail.is_empty() {
            if buf.is_empty() {
                return Ok(false);
            }
            return Err((400, "Bad Request", "premature EOF in headers"));
        }
        if let Some(pos) = avail.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            if total + take > max_bytes {
                return Err((
                    431,
                    "Request Header Fields Too Large",
                    "header line too long",
                ));
            }
            buf.extend_from_slice(&avail[..take]);
            reader.consume(take);
            return Ok(true);
        }
        let len = avail.len();
        if total + len > max_bytes {
            return Err((
                431,
                "Request Header Fields Too Large",
                "header line too long",
            ));
        }
        buf.extend_from_slice(avail);
        total += len;
        reader.consume(len);
    }
}

fn read_http_headers(
    reader: &mut BufReader<TcpStream>,
    deadline: Instant,
) -> Result<HttpHeaders, (u16, &'static str, &'static str)> {
    read_http_headers_from(reader, deadline, |r, d| {
        if r.buffer().is_empty() {
            let _ = r.get_mut().set_read_timeout(Some(d));
        }
    })
}

fn read_http_headers_from<R: BufRead>(
    reader: &mut R,
    deadline: Instant,
    mut set_timeout: impl FnMut(&mut R, Duration),
) -> Result<HttpHeaders, (u16, &'static str, &'static str)> {
    let mut line_buf: Vec<u8> = Vec::with_capacity(256);
    if !read_bounded_line_into(
        reader,
        &mut line_buf,
        MAX_HEADER_LINE_BYTES,
        deadline,
        &mut set_timeout,
    )? {
        return Err((0, "", ""));
    }
    let (method, path) = {
        let request_line = String::from_utf8_lossy(&line_buf);
        let mut parts = request_line.split_whitespace();
        let Some(method) = parts.next().map(str::to_string) else {
            return Err((400, "Bad Request", "missing method"));
        };
        let Some(path) = parts.next().map(str::to_string) else {
            return Err((400, "Bad Request", "missing path"));
        };
        let Some(version) = parts.next() else {
            return Err((400, "Bad Request", "missing HTTP version"));
        };
        if !version.starts_with("HTTP/1.") || parts.next().is_some() {
            return Err((400, "Bad Request", "malformed request line"));
        }
        (method, path)
    };

    let mut content_len: Option<usize> = None;
    let mut host: Option<String> = None;
    let mut origin: Option<String> = None;
    let mut sec_fetch_site: Option<String> = None;
    let mut sec_fetch_mode: Option<String> = None;
    let mut content_type: Option<String> = None;
    let mut has_transfer_encoding = false;
    let mut expect_continue = false;

    for _ in 0..MAX_HEADER_COUNT {
        if !read_bounded_line_into(
            reader,
            &mut line_buf,
            MAX_HEADER_LINE_BYTES,
            deadline,
            &mut set_timeout,
        )? {
            return Err((400, "Bad Request", "truncated headers"));
        }
        if line_buf == b"\r\n" || line_buf == b"\n" {
            if has_transfer_encoding {
                return Err((501, "Not Implemented", "transfer-encoding not supported"));
            }
            return Ok(HttpHeaders {
                method,
                path,
                host,
                origin,
                sec_fetch_site,
                sec_fetch_mode,
                content_type,
                content_len,
                expect_continue,
            });
        }
        let line = String::from_utf8_lossy(&line_buf);
        let Some((k, v)) = line.split_once(':') else {
            return Err((400, "Bad Request", "malformed header line"));
        };
        if k.is_empty() || k.bytes().any(|b| b.is_ascii_whitespace()) {
            return Err((400, "Bad Request", "malformed header name"));
        }
        let key = k;
        let val = v.trim();
        if key.eq_ignore_ascii_case("content-length") {
            if val.is_empty() || !val.bytes().all(|b| b.is_ascii_digit()) {
                return Err((400, "Bad Request", "invalid Content-Length"));
            }
            let parsed = val
                .parse::<usize>()
                .map_err(|_| (400, "Bad Request", "invalid Content-Length"))?;
            if let Some(prev) = content_len
                && prev != parsed
            {
                return Err((400, "Bad Request", "conflicting Content-Length"));
            }
            content_len = Some(parsed);
        } else if key.eq_ignore_ascii_case("host") {
            if host.is_some() {
                return Err((400, "Bad Request", "duplicate Host header"));
            }
            host = Some(val.to_string());
        } else if key.eq_ignore_ascii_case("origin") {
            if origin.is_some() {
                return Err((400, "Bad Request", "duplicate Origin header"));
            }
            origin = Some(val.to_string());
        } else if key.eq_ignore_ascii_case("content-type") {
            if content_type.is_some() {
                return Err((400, "Bad Request", "duplicate Content-Type header"));
            }
            content_type = Some(val.to_string());
        } else if key.eq_ignore_ascii_case("sec-fetch-site") {
            if sec_fetch_site.is_some() {
                return Err((400, "Bad Request", "duplicate Sec-Fetch-Site header"));
            }
            sec_fetch_site = Some(val.to_string());
        } else if key.eq_ignore_ascii_case("sec-fetch-mode") {
            if sec_fetch_mode.is_some() {
                return Err((400, "Bad Request", "duplicate Sec-Fetch-Mode header"));
            }
            sec_fetch_mode = Some(val.to_string());
        } else if key.eq_ignore_ascii_case("transfer-encoding") {
            has_transfer_encoding = true;
        } else if key.eq_ignore_ascii_case("expect") && val.eq_ignore_ascii_case("100-continue") {
            expect_continue = true;
        }
    }
    Err((431, "Request Header Fields Too Large", "too many headers"))
}

fn read_http_body(
    reader: &mut BufReader<TcpStream>,
    hdrs: &HttpHeaders,
    max_body_bytes: usize,
    deadline: Instant,
) -> Result<Vec<u8>, (u16, &'static str, &'static str)> {
    read_http_body_from(
        reader,
        hdrs,
        max_body_bytes,
        deadline,
        |r| {
            let _ = r.get_mut().write_all(b"HTTP/1.1 100 Continue\r\n\r\n");
            let _ = r.get_mut().flush();
        },
        |r, d| {
            if r.buffer().is_empty() {
                let _ = r.get_mut().set_read_timeout(Some(d));
            }
        },
    )
}

fn read_http_body_from<R: BufRead>(
    reader: &mut R,
    hdrs: &HttpHeaders,
    max_body_bytes: usize,
    deadline: Instant,
    mut on_continue: impl FnMut(&mut R),
    mut set_timeout: impl FnMut(&mut R, Duration),
) -> Result<Vec<u8>, (u16, &'static str, &'static str)> {
    let len = hdrs.content_len.unwrap_or(0);
    if len > max_body_bytes {
        return Err((413, "Payload Too Large", "request body exceeds size limit"));
    }
    if hdrs.expect_continue && len > 0 {
        on_continue(reader);
    }
    let mut body = Vec::with_capacity(len.min(512 * 1024));
    let mut remaining = len;
    while remaining > 0 {
        let now = Instant::now();
        if now >= deadline {
            return Err((408, "Request Timeout", "request body timed out"));
        }
        set_timeout(reader, deadline.saturating_duration_since(now));
        let avail = match reader.fill_buf() {
            Ok(b) => b,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                return Err((408, "Request Timeout", "request body timed out"));
            }
            Err(_) => return Err((400, "Bad Request", "incomplete request body")),
        };
        if avail.is_empty() {
            return Err((400, "Bad Request", "incomplete request body"));
        }
        let take = avail.len().min(remaining);
        body.extend_from_slice(&avail[..take]);
        reader.consume(take);
        remaining -= take;
    }
    Ok(body)
}

fn write_http_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    content_type: &str,
    allowed_origin: Option<&str>,
    body: &[u8],
) {
    write_http_response_to(stream, status, reason, content_type, allowed_origin, body);
}

fn write_all_vectored_pair<W: Write>(w: &mut W, mut head: &[u8], mut tail: &[u8]) {
    while !head.is_empty() || !tail.is_empty() {
        let res = if !head.is_empty() && !tail.is_empty() {
            let bufs = [IoSlice::new(head), IoSlice::new(tail)];
            w.write_vectored(&bufs)
        } else if !head.is_empty() {
            let bufs = [IoSlice::new(head)];
            w.write_vectored(&bufs)
        } else {
            let bufs = [IoSlice::new(tail)];
            w.write_vectored(&bufs)
        };
        match res {
            Ok(0) => break,
            Ok(n) => {
                if n >= head.len() {
                    let rem = n - head.len();
                    head = &[];
                    tail = &tail[rem.min(tail.len())..];
                } else {
                    head = &head[n..];
                }
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
}

fn write_http_response_to<W: Write>(
    stream: &mut W,
    status: u16,
    reason: &str,
    content_type: &str,
    allowed_origin: Option<&str>,
    body: &[u8],
) {
    use std::io::Write as _;
    let include_body = status != 204 && !body.is_empty();
    let mut hdr = Vec::with_capacity(384);
    let _ = write!(hdr, "HTTP/1.1 {status} {reason}\r\n");
    if status != 204 {
        let _ = write!(
            hdr,
            "Content-Type: {content_type}\r\nContent-Length: {}\r\n",
            body.len()
        );
    }
    if let Some(o) = allowed_origin {
        let _ = write!(
            hdr,
            "Access-Control-Allow-Origin: {o}\r\n\
             Vary: Origin\r\n\
             Access-Control-Allow-Methods: GET, POST, OPTIONS\r\n\
             Access-Control-Allow-Headers: Content-Type\r\n\
             Access-Control-Allow-Private-Network: true\r\n"
        );
        if status == 204 {
            hdr.extend_from_slice(b"Access-Control-Max-Age: 600\r\n");
        }
    }
    hdr.extend_from_slice(
        b"X-Content-Type-Options: nosniff\r\n\
         X-Frame-Options: DENY\r\n\
         Content-Security-Policy: frame-ancestors 'none'\r\n",
    );
    if !(status == 204 && allowed_origin.is_some()) {
        hdr.extend_from_slice(b"Cache-Control: no-store\r\n");
    }
    hdr.extend_from_slice(b"Connection: close\r\n\r\n");
    // Send headers + body via zero-copy `write_vectored` (`writev(2)`) in a single syscall.
    write_all_vectored_pair(stream, &hdr, if include_body { body } else { &[] });
    let _ = stream.flush();
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct BatchBuildSnap {
    loaded_path: Option<PathBuf>,
    loaded_mtime: Option<SystemTime>,
    preset_name: String,
    weight_bits: (u64, u64, u64),
    guide_source: Option<String>,
    guide_stage: Option<usize>,
}

fn capture_batch_build_snap(eng: &PobEngine) -> BatchBuildSnap {
    let weights = eng.active_profile_weights();
    let profile = eng.active_profile();
    let guide_stage = eng.current_guide_stage_index().or(profile.guide_stage);
    BatchBuildSnap {
        loaded_path: eng.loaded_path().map(Path::to_path_buf),
        loaded_mtime: eng.loaded_mtime(),
        preset_name: profile.preset,
        weight_bits: (
            weights.dps.max(0.1).to_bits(),
            weights.ehp.max(0.1).to_bits(),
            weights.max_hit.max(0.1).to_bits(),
        ),
        guide_source: eng
            .loaded_guide_source()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        guide_stage,
    }
}

fn compute_build_rev(
    loaded_path: Option<&Path>,
    loaded_mtime: Option<SystemTime>,
    preset_name: &str,
    weights: &ScoringWeights,
    guide_source: Option<&str>,
    guide_stage: Option<usize>,
) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    let mut mix = |bytes: &[u8]| {
        for &b in bytes {
            hash ^= b as u64;
            hash = hash.wrapping_mul(0x100000001b3);
        }
        hash ^= 0xff;
        hash = hash.wrapping_mul(0x100000001b3);
    };
    if let Some(p) = loaded_path {
        mix(p.to_string_lossy().as_bytes());
    } else {
        mix(b"");
    }
    let (secs, nanos) = loaded_mtime
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or((0u64, 0u32), |d| (d.as_secs(), d.subsec_nanos()));
    mix(&secs.to_le_bytes());
    mix(&nanos.to_le_bytes());
    mix(preset_name.trim().to_ascii_lowercase().as_bytes());
    mix(&weights.dps.max(0.1).to_bits().to_le_bytes());
    mix(&weights.ehp.max(0.1).to_bits().to_le_bytes());
    mix(&weights.max_hit.max(0.1).to_bits().to_le_bytes());
    mix(guide_source.map(str::trim).unwrap_or("").as_bytes());
    let stage_encoded: u64 = guide_stage.map_or(u64::MAX, |s| s as u64);
    mix(&stage_encoded.to_le_bytes());
    format!("{hash:016x}")
}

fn latch_build_meta_from_comparison(
    build_name: &mut String,
    char_class: &mut String,
    char_level: &mut i64,
    cmp: &ComparisonResult,
) {
    if !cmp.ok {
        return;
    }
    if build_name.is_empty() && !cmp.build_name.is_empty() {
        *build_name = cmp.build_name.clone();
        *char_class = cmp
            .character
            .ascend_class_name
            .clone()
            .filter(|s| !s.is_empty() && s != "None")
            .unwrap_or_else(|| cmp.character.class_name.clone());
        *char_level = cmp.character.level;
    }
}

fn extract_char_meta_from_ping(ping: &Value) -> (String, i64) {
    let ch = ping.get("character");
    let cls = ch
        .and_then(|c| c.get("ascendClassName"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty() && *s != "None")
        .or_else(|| ch.and_then(|c| c.get("className")).and_then(|v| v.as_str()))
        .unwrap_or("")
        .to_string();
    let lvl = ch
        .and_then(|c| c.get("level"))
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    (cls, lvl)
}

fn handle_rank_batch(
    engine: &Arc<Mutex<PobEngine>>,
    price_svc: &PriceService,
    http_state: &TradeHttpState,
    rt: &DaemonRuntime,
    req: RankRequest,
) -> RankResponse {
    let t0 = Instant::now();
    // Per-tab single-flight cancellation generation so Tab 2 never cancels/freezes Tab 1.
    let client_key = req
        .client_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(64).collect::<String>())
        .unwrap_or_else(|| "__default__".to_string());
    let my_gen = http_state.next_rank_gen(&client_key);

    let focus_skill = req
        .focus_skill
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"))
        .map(str::to_string);
    let sort_by = req.sort_by.as_deref().unwrap_or("overall").to_lowercase();
    let normalize_q20 = req.normalize_q20;

    let mut total_submitted = 0usize;
    let mut valid_items: Vec<TradeItemInput> =
        Vec::with_capacity(req.items.len().min(MAX_BATCH_ITEMS));
    let mut raw_texts: Vec<String> = Vec::with_capacity(req.items.len().min(MAX_BATCH_ITEMS));
    for mut it in req.items {
        if it.raw_text.trim().is_empty() {
            continue;
        }
        total_submitted += 1;
        if valid_items.len() < MAX_BATCH_ITEMS {
            raw_texts.push(std::mem::take(&mut it.raw_text));
            valid_items.push(it);
        }
    }
    let truncated = total_submitted > MAX_BATCH_ITEMS;

    // Release engine lock between small chunks so in-game Ctrl+C hotkeys and /status never
    // starve behind a large batch. Capture weights, config, league, rates, and build_rev AFTER
    // `ensure_build_fresh()` on chunk 0 so chunk 0 is never scored with the old build's weights!
    let mut batch_build_snap: Option<BatchBuildSnap> = None;
    let mut comparisons: Vec<ComparisonResult> = Vec::with_capacity(raw_texts.len());
    struct CapturedBatchMeta {
        weights: ScoringWeights,
        div_fallback: f64,
        chaos_fallback: f64,
        league: String,
        pending_guide: Option<String>,
        build_rev: String,
        fallback_build_name: String,
        fallback_char_class: String,
        fallback_char_level: i64,
    }
    let mut captured_meta: Option<CapturedBatchMeta> = None;

    if raw_texts.is_empty() {
        let mut eng = lock_engine(engine);
        if !http_state.is_rank_gen_current(&client_key, my_gen) {
            return RankResponse::Cancelled {
                ok: false,
                cancelled: true,
                reason: None,
            };
        }
        reload_config_and_notify_ui(&mut eng, Some(price_svc), rt);
        let _ = eng.ensure_build_fresh();
        let league = resolve_active_league_no_reload(&mut eng, Some(price_svc));
        let pending = eng.pending_remote_guide_source();
        let weights = eng.active_profile_weights();
        let snap = capture_batch_build_snap(&eng);
        let build_rev = compute_build_rev(
            snap.loaded_path.as_deref(),
            snap.loaded_mtime,
            &snap.preset_name,
            &weights,
            snap.guide_source.as_deref(),
            snap.guide_stage,
        );
        let (fallback_char_class, fallback_char_level) = extract_char_meta_from_ping(&eng.ping());
        captured_meta = Some(CapturedBatchMeta {
            weights,
            div_fallback: resolve_divine_exalt_rate(&eng.config),
            chaos_fallback: resolve_chaos_exalt_rate(&eng.config),
            league,
            pending_guide: pending,
            build_rev,
            fallback_build_name: eng.active_build_name(),
            fallback_char_class,
            fallback_char_level,
        });
    } else {
        for (chunk_idx, chunk) in raw_texts.chunks(ENGINE_LOCK_CHUNK_SIZE).enumerate() {
            if chunk_idx > 0 {
                rt.wait_for_foreground_engine_waiters();
            }
            if !http_state.is_rank_gen_current(&client_key, my_gen) {
                return RankResponse::Cancelled {
                    ok: false,
                    cancelled: true,
                    reason: None,
                };
            }
            let (chunk_comps, build_changed, chunk0_pending) = {
                let mut eng = lock_engine(engine);
                if !http_state.is_rank_gen_current(&client_key, my_gen) {
                    return RankResponse::Cancelled {
                        ok: false,
                        cancelled: true,
                        reason: None,
                    };
                }
                let mut pre_league = String::new();
                if chunk_idx == 0 {
                    reload_config_and_notify_ui(&mut eng, Some(price_svc), rt);
                    let _ = eng.ensure_build_fresh();
                    pre_league =
                        resolve_league_with_hint(&eng.config.price, eng.cached_character_league());
                    sync_shared_economy_into(&mut eng, price_svc, &pre_league);
                }
                let pre_snap = capture_batch_build_snap(&eng);
                if let Some(ref expected) = batch_build_snap
                    && *expected != pre_snap
                {
                    return RankResponse::Cancelled {
                        ok: false,
                        cancelled: true,
                        reason: Some("build_changed"),
                    };
                }
                let comps = eng.compare_batch_items(chunk, normalize_q20, || {
                    !http_state.is_rank_gen_current(&client_key, my_gen)
                });
                let cur_snap = capture_batch_build_snap(&eng);
                let changed = match &batch_build_snap {
                    None => {
                        batch_build_snap = Some(cur_snap.clone());
                        false
                    }
                    Some(expected) => {
                        *expected != cur_snap || comps.iter().any(|c| c.reloaded_build)
                    }
                };
                let pending = if chunk_idx == 0 {
                    let char_league = comps.iter().find_map(|c| {
                        let l = c.character.last_league.trim();
                        (!l.is_empty()).then_some(l)
                    });
                    let league = if let Some(cl) = char_league {
                        let lg = resolve_league_with_hint(&eng.config.price, cl);
                        if !lg.eq_ignore_ascii_case(&pre_league) {
                            sync_shared_economy_into(&mut eng, price_svc, &lg);
                        }
                        lg
                    } else {
                        let lg = resolve_active_league_no_reload(&mut eng, None);
                        if !lg.eq_ignore_ascii_case(&pre_league) {
                            sync_shared_economy_into(&mut eng, price_svc, &lg);
                        }
                        lg
                    };
                    let pending_g = eng.pending_remote_guide_source();
                    let weights = eng.active_profile_weights();
                    let build_rev = compute_build_rev(
                        cur_snap.loaded_path.as_deref(),
                        cur_snap.loaded_mtime,
                        &cur_snap.preset_name,
                        &weights,
                        cur_snap.guide_source.as_deref(),
                        cur_snap.guide_stage,
                    );
                    let (fallback_char_class, fallback_char_level) = if comps.iter().any(|c| c.ok) {
                        (String::new(), 0)
                    } else {
                        extract_char_meta_from_ping(&eng.ping())
                    };
                    captured_meta = Some(CapturedBatchMeta {
                        weights,
                        div_fallback: resolve_divine_exalt_rate(&eng.config),
                        chaos_fallback: resolve_chaos_exalt_rate(&eng.config),
                        league,
                        pending_guide: None,
                        build_rev,
                        fallback_build_name: eng.active_build_name(),
                        fallback_char_class,
                        fallback_char_level,
                    });
                    pending_g
                } else {
                    None
                };
                (comps, changed, pending)
            };
            if let Some(src) = chunk0_pending {
                spawn_background_guide_fetch(engine.clone(), src, false, rt.clone());
            }
            if build_changed {
                return RankResponse::Cancelled {
                    ok: false,
                    cancelled: true,
                    reason: Some("build_changed"),
                };
            }
            comparisons.extend(chunk_comps);
        }
    }

    if !http_state.is_rank_gen_current(&client_key, my_gen) {
        return RankResponse::Cancelled {
            ok: false,
            cancelled: true,
            reason: None,
        };
    }

    let CapturedBatchMeta {
        weights,
        div_fallback,
        chaos_fallback,
        league,
        pending_guide: empty_pending,
        build_rev,
        fallback_build_name,
        fallback_char_class,
        fallback_char_level,
    } = captured_meta.expect("batch metadata captured on chunk 0 or empty path");
    if let Some(src) = empty_pending {
        spawn_background_guide_fetch(engine.clone(), src, false, rt.clone());
    }
    let (default_div_rate, chaos_rate) =
        resolve_live_or_fallback_rates(div_fallback, chaos_fallback, price_svc, &league);

    let div_rate = req
        .divine_exalt_rate
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(default_div_rate);

    let weights_snap = ScoreWeightsSnap {
        dps: weights.dps.max(0.1),
        ehp: weights.ehp.max(0.1),
        max_hit: weights.max_hit.max(0.1),
    };
    let rank_ctx = RankContext {
        focus_skill: focus_skill.as_deref(),
        sort_by: &sort_by,
        weights: &weights,
        div_rate,
        chaos_rate,
    };

    let mut available_skills: BTreeSet<String> = BTreeSet::new();
    let mut ranked: Vec<RankedTradeItem> = Vec::with_capacity(valid_items.len());
    let mut build_name = String::new();
    let mut char_class = String::new();
    let mut char_level = 0i64;
    let mut main_skill_name = String::new();

    for ((item, raw_text), cmp) in valid_items
        .into_iter()
        .zip(raw_texts.iter())
        .zip(comparisons)
    {
        latch_build_meta_from_comparison(&mut build_name, &mut char_class, &mut char_level, &cmp);

        if cmp.ok
            && cmp.slots.is_empty()
            && let Some(ref ws) = cmp.waystone
        {
            ranked.push(score_waystone_trade_item(
                item,
                &cmp,
                ws,
                &weights_snap,
                &rank_ctx,
            ));
            continue;
        }

        if !cmp.ok || cmp.slots.is_empty() {
            let (age_hours, freshness_str) =
                parse_age_hours_static(&item.age_text, &item.online_status);
            let freshness = freshness_str.to_string();
            let fresh_bonus = freshness_bonus(freshness_str);
            let (price_exalt, price_raw_divines) =
                parse_price_exalt_with_rates(&item.price_text, div_rate, chaos_rate);
            let focus_label = focus_skill.clone().unwrap_or_else(|| "Main".to_string());
            ranked.push(RankedTradeItem {
                id: item.id,
                rank: 0,
                tier: TradeTier::Skip,
                score: -1000.0,
                value_score: -1000.0,
                name: item.name,
                base: item.base,
                rarity: ItemRarity::Unknown,
                slot: String::new(),
                price_exalt,
                price_text: item.price_text,
                seller: item.seller,
                age_text: item.age_text,
                age_hours,
                freshness: freshness.clone(),
                online_status: item.online_status,
                decision: SlotDecision::Unusable,
                verdict: SlotVerdict::ParseError,
                focus_label: focus_label.clone(),
                dps_old: 0.0,
                dps_new: 0.0,
                dps_pct: 0.0,
                ehp_pct: 0.0,
                ehp_inf: false,
                max_hit_pct: 0.0,
                life_diff: 0.0,
                armour_item: 0.0,
                res_summary: String::new(),
                guide_pct: None,
                highlights: Vec::new(),
                blockers: cmp.error.clone().into_iter().collect(),
                breakage: None,
                skills: Vec::new(),
                base_score_parts: BaseScoreParts {
                    ehp_pct: 0.0,
                    ehp_inf: false,
                    max_hit_pct: 0.0,
                    res_bonus: 0.0,
                    qol_bonus: 0.0,
                    guide_bonus: 0.0,
                    fresh_bonus,
                    blocker_penalty: 0.0,
                    price_exalt,
                    price_raw_divines,
                    weights: weights_snap.clone(),
                    unusable: true,
                    hard_equip_blocked: true,
                    freshness,
                    age_hours,
                    main_label: focus_label,
                    main_dps_old: 0.0,
                    main_dps_new: 0.0,
                    main_dps_pct: 0.0,
                    combo_dps_old: 0.0,
                    combo_dps_new: 0.0,
                    combo_dps_pct: 0.0,
                },
                slot_options: Vec::new(),
                ok: false,
                error: cmp.error,
            });
            continue;
        }

        for ev in &cmp.slots {
            for sk in &ev.skills {
                if !sk.name.is_empty() {
                    if !available_skills.contains(sk.name.as_str()) {
                        available_skills.insert(sk.name.clone());
                    }
                    if sk.is_main && main_skill_name.is_empty() {
                        main_skill_name = sk.name.clone();
                    }
                }
            }
        }

        ranked.push(score_trade_item(item, raw_text, &cmp, &rank_ctx));
    }

    if req.fresh_only {
        ranked.retain(|it| {
            let fresh_age = it.age_hours.is_none_or(|h| h <= 24.5);
            !matches!(it.freshness.as_str(), "AFK" | "DND" | "OFFLINE")
                && (fresh_age || it.freshness == "INSTANT")
        });
    }

    // Display order uses pure power score + gentle freshness tiebreaker
    ranked.sort_by(|a, b| {
        let a_ok = a.ok && a.decision != SlotDecision::Unusable;
        let b_ok = b.ok && b.decision != SlotDecision::Unusable;
        b_ok.cmp(&a_ok).then_with(|| {
            let key_a = sort_key(a, &sort_by);
            let key_b = sort_key(b, &sort_by);
            key_b
                .total_cmp(&key_a)
                .then_with(|| b.score.total_cmp(&a.score))
        })
    });

    assign_tiers(&mut ranked, &sort_by);

    if build_name.is_empty() {
        build_name = fallback_build_name;
        char_class = fallback_char_class;
        char_level = fallback_char_level;
    }

    let elapsed_ms = (t0.elapsed().as_secs_f64() * 1000.0).round();
    let skills_vec: Vec<String> = available_skills.into_iter().collect();

    RankResponse::Success(Box::new(RankSuccessResponse {
        ok: true,
        bookmarklet_version: BOOKMARKLET_VER,
        build_rev,
        normalize_q20,
        divine_exalt_rate: div_rate,
        live_divine_exalt_rate: default_div_rate,
        chaos_exalt_rate: chaos_rate,
        elapsed_ms,
        evaluated: ranked.len(),
        total_submitted,
        truncated,
        build_name,
        character_class: char_class,
        level: char_level,
        main_skill: main_skill_name,
        active_focus: focus_skill.unwrap_or_else(|| "auto".to_string()),
        sort_by,
        available_skills: skills_vec,
        items: ranked,
    }))
}

fn freshness_bonus(freshness: &str) -> f64 {
    match freshness {
        "INSTANT" => 5.0,
        "HOT" => 4.0,
        "FRESH" => 2.0,
        "RECENT" => 0.0,
        "AFK" | "DND" | "OFFLINE" => -5.0,
        _ => -2.5,
    }
}

/// Pure power tier key (excludes freshness tiebreaker so an AFK BiS item keeps its S/GOD tier).
fn tier_key(it: &RankedTradeItem, sort_by: &str) -> f64 {
    tier_key_parts(
        sort_by,
        it.score,
        it.value_score,
        it.dps_pct,
        it.ehp_pct,
        it.ehp_inf,
        it.max_hit_pct,
        it.life_diff,
    )
}

#[allow(clippy::too_many_arguments)]
fn tier_key_parts(
    sort_by: &str,
    score: f64,
    value_score: f64,
    dps_pct: f64,
    ehp_pct: f64,
    ehp_inf: bool,
    max_hit_pct: f64,
    life_diff: f64,
) -> f64 {
    match sort_by {
        "dps" => dps_pct * 10.0 + score * 0.05,
        "value" => value_score,
        "ehp" => {
            let ehp = if ehp_inf { 500.0 } else { ehp_pct };
            ehp * 2.0 + max_hit_pct + life_diff * 0.15
        }
        _ => score,
    }
}

/// Sort key = pure power tier key + gentle freshness tiebreaker.
fn sort_key(it: &RankedTradeItem, sort_by: &str) -> f64 {
    let base = tier_key(it, sort_by);
    let fb = it.base_score_parts.fresh_bonus;
    match sort_by {
        "dps" | "value" => base + fb * 0.05,
        "ehp" => base + fb * 0.1,
        _ => base + fb * 0.2,
    }
}

fn is_hard_equip_blocker(b: &str) -> bool {
    b.starts_with("!Needs Lv") || b.starts_with("!Can't equip") || b.contains("Spirit")
}

fn slot_usable_for_focus(ev: &SlotEvaluation, focus_skill: Option<&str>) -> bool {
    if ev.decision != SlotDecision::Unusable {
        return true;
    }
    if let Some(focus) = focus_skill
        && !focus.eq_ignore_ascii_case("ehp")
    {
        let (_, _, dps_pct, dps_new) = extract_focus_dps(ev, Some(focus));
        if dps_new > 0.0 && dps_pct >= 0.0 && !ev.blockers.iter().any(|b| is_hard_equip_blocker(b))
        {
            return true;
        }
    }
    false
}

fn main_skill_label(ev: &SlotEvaluation) -> &str {
    ev.skills
        .iter()
        .find(|s| s.is_main)
        .map(|s| s.name.as_str())
        .unwrap_or("Main")
}

fn extract_focus_dps_with_main<'a>(
    ev: &'a SlotEvaluation,
    focus_skill: Option<&str>,
    main_name: &'a str,
) -> (&'a str, f64, f64, f64) {
    if let Some(focus) = focus_skill {
        if focus.eq_ignore_ascii_case("combo") {
            return (
                "Combo",
                ev.deltas.rotation_old_dps,
                ev.deltas.rotation_dps_pct,
                ev.deltas.rotation_new_dps,
            );
        }
        if focus.eq_ignore_ascii_case("ehp") {
            return (
                main_name,
                ev.deltas.old_dps,
                ev.deltas.dps_pct,
                ev.deltas.new_dps,
            );
        }
        if let Some(sk) = ev
            .skills
            .iter()
            .find(|s| s.name.eq_ignore_ascii_case(focus))
            .or_else(|| {
                ev.skills
                    .iter()
                    .find(|s| contains_ascii_ci_any(&s.name, focus))
            })
        {
            return (sk.name.as_str(), sk.base_dps, sk.dps_pct, sk.new_dps);
        }
    }
    (
        main_name,
        ev.deltas.old_dps,
        ev.deltas.dps_pct,
        ev.deltas.new_dps,
    )
}

fn extract_focus_dps(ev: &SlotEvaluation, focus_skill: Option<&str>) -> (String, f64, f64, f64) {
    let main_name = main_skill_label(ev);
    let (label, old_d, pct, new_d) = extract_focus_dps_with_main(ev, focus_skill, main_name);
    (label.to_string(), old_d, pct, new_d)
}

struct ItemParsedSignals {
    has_mana_on_kill: bool,
    has_mana_leech: bool,
    has_life_sustain: bool,
    has_armour_to_ele: bool,
    age_hours: Option<f64>,
    freshness: &'static str,
    fresh_bonus: f64,
    price_exalt: Option<f64>,
    price_raw_divines: Option<f64>,
}

struct ScoredSlotCandidate {
    option: TradeSlotOption,
    effective_decision: SlotDecision,
    focus_label: String,
    dps_old: f64,
    dps_new: f64,
    dps_pct: f64,
    ehp_pct: f64,
    ehp_inf: bool,
    max_hit_pct: f64,
    score: f64,
    value_score: f64,
    usable: bool,
    tier_key: f64,
}

fn score_slot_candidate(
    signals: &ItemParsedSignals,
    cmp: &ComparisonResult,
    ev: &SlotEvaluation,
    ctx: &RankContext<'_>,
) -> ScoredSlotCandidate {
    let main_name = main_skill_label(ev);
    let (focus_lbl_ref, dps_old, dps_pct, dps_new) =
        extract_focus_dps_with_main(ev, ctx.focus_skill, main_name);
    let focus_label = focus_lbl_ref.to_string();
    let main_label = main_name.to_string();
    let d = &ev.deltas;
    let ehp_gained_inf = d.new_ehp_inf && !d.old_ehp_inf;
    let ehp_pct = if ehp_gained_inf {
        150.0
    } else if d.old_ehp_inf && !d.new_ehp_inf {
        -100.0
    } else {
        d.ehp_pct
    };
    let max_hit_pct = if d.old_worst_max_hit > 1.0 {
        (d.new_worst_max_hit - d.old_worst_max_hit) / d.old_worst_max_hit * 100.0
    } else {
        0.0
    };

    // Resist cap progress (fixing uncapped resists is huge in PoE 2 campaign & endgame)
    let mut res_bonus = 0.0;
    let mut res_summary = String::new();
    for (label, old_r, new_r, old_cap_raw, new_cap_raw) in [
        (
            "Fire",
            d.old_fire_res,
            d.new_fire_res,
            d.fire_res_max_old,
            d.fire_res_max_new,
        ),
        (
            "Cold",
            d.old_cold_res,
            d.new_cold_res,
            d.cold_res_max_old,
            d.cold_res_max_new,
        ),
        (
            "Light",
            d.old_light_res,
            d.new_light_res,
            d.light_res_max_old,
            d.light_res_max_new,
        ),
        (
            "Chaos",
            d.old_chaos_res,
            d.new_chaos_res,
            d.chaos_res_max_old,
            d.chaos_res_max_new,
        ),
    ] {
        let old_cap = if old_cap_raw > 1.0 { old_cap_raw } else { 75.0 };
        let new_cap = if new_cap_raw > 1.0 { new_cap_raw } else { 75.0 };
        let diff = new_r - old_r;
        if diff.abs() >= 1.0 {
            if !res_summary.is_empty() {
                res_summary.push_str(" · ");
            }
            let _ = write!(res_summary, "{diff:+.0}% {label}");
            let old_eff = old_r.min(old_cap);
            let new_eff = new_r.min(new_cap);
            res_bonus += (new_eff - old_eff) * if label == "Chaos" { 0.35 } else { 0.45 };
        }
    }

    // Build-agnostic utility & QoL tiebreakers
    let mut qol_bonus = 0.0;
    let mut highlights: Vec<String> = Vec::with_capacity(4);
    if d.life >= 10.0 {
        qol_bonus += (d.life * 0.14).min(12.0);
    }
    let max_attr_delta = d.str_delta.max(d.dex_delta).max(d.int_delta);
    if max_attr_delta >= 4.0 {
        qol_bonus += (max_attr_delta * 0.25).min(5.0);
    }
    if d.move_speed_pct.abs() >= 1.0 {
        qol_bonus += d.move_speed_pct * 0.9;
    }
    if d.spirit.abs() >= 1.0 {
        qol_bonus += d.spirit * 0.5;
    }
    if signals.has_mana_on_kill || signals.has_mana_leech {
        qol_bonus += 4.0;
        highlights.push(if signals.has_mana_on_kill {
            "Mana on kill".to_string()
        } else {
            "Mana leech".to_string()
        });
    }
    if signals.has_life_sustain {
        qol_bonus += 2.0;
    }
    if d.old_armour > 500.0 && signals.has_armour_to_ele {
        qol_bonus += 6.0;
        highlights.push("Armour to Ele".to_string());
    }
    // Only credit empty sockets (filled rune sockets are already included in PoB DPS/EHP)
    if cmp.item_meta.props.empty_sockets > 0 {
        qol_bonus += (cmp.item_meta.props.empty_sockets as f64) * 3.5;
        highlights.push(format!("{} empty sock", cmp.item_meta.props.empty_sockets));
    }

    // Add top ranked affixes as concise highlights
    for a in ev.ranked_affixes.iter().take(2) {
        if a.priority >= 70 && highlights.len() < 3 {
            let short = if a.text.len() > 36 {
                format!("{}…", &a.text[..a.text.floor_char_boundary(35)])
            } else {
                a.text.clone()
            };
            highlights.push(short);
        }
    }

    let mut blockers: Vec<String> = Vec::with_capacity(ev.blockers.len());
    for b in &ev.blockers {
        blockers.push(b.trim_start_matches('!').trim().to_string());
    }
    let hard_equip_blocked = ev.blockers.iter().any(|b| is_hard_equip_blocker(b));
    let hard_unusable = !slot_usable_for_focus(ev, ctx.focus_skill);
    let blocker_penalty = if !ev.blockers.is_empty() {
        (ev.blockers.len() as f64) * 6.0
    } else {
        0.0
    };

    let guide_bonus = ev
        .guide_match
        .as_ref()
        .map(|gm| (gm.match_pct as f64 - 50.0) * 0.06)
        .unwrap_or(0.0);

    let w_dps = ctx.weights.dps.max(0.1);
    let w_ehp = ctx.weights.ehp.max(0.1);
    let w_max_hit = ctx.weights.max_hit.max(0.1);

    // Pure power score (excludes fresh_bonus so AFK BiS items keep their S/GOD tier)
    let mut score = if hard_unusable {
        -1000.0
    } else if ctx
        .focus_skill
        .is_some_and(|f| f.eq_ignore_ascii_case("ehp"))
        || ctx.sort_by == "ehp"
    {
        ehp_pct * 1.6 + max_hit_pct * 1.1 + dps_pct * 0.4 + res_bonus + qol_bonus + guide_bonus
            - blocker_penalty
    } else {
        dps_pct * w_dps
            + ehp_pct * w_ehp
            + max_hit_pct * w_max_hit
            + res_bonus
            + qol_bonus
            + guide_bonus
            - blocker_penalty
    };

    if !score.is_finite() {
        score = 0.0;
    }
    let score_r1 = round1(score);

    // Penalize/exclude unpriced items in Value/Ex (never fabricate a 1.0 Ex denominator!).
    let value_score = if hard_unusable {
        -1000.0
    } else if let Some(px) = signals.price_exalt.filter(|p| p.is_finite() && *p > 0.0) {
        let denom = px.max(0.5);
        if score_r1 > 0.0 {
            round2(score_r1 / denom.powf(0.65))
        } else {
            score_r1
        }
    } else {
        -1000.0
    };

    if blockers.is_empty() && signals.freshness == "STALE" {
        blockers.push("Stale listing".to_string());
    }

    let effective_decision = if hard_unusable {
        SlotDecision::Unusable
    } else if ev.decision == SlotDecision::Unusable {
        SlotDecision::Analyze
    } else {
        ev.decision
    };

    let mut skills: Vec<TradeSkillSnap> = Vec::with_capacity(ev.skills.len());
    for s in &ev.skills {
        if !s.name.is_empty() {
            skills.push(TradeSkillSnap {
                name: s.name.clone(),
                is_main: s.is_main,
                dps_old: round1(s.base_dps),
                dps_new: round1(s.new_dps),
                dps_pct: round1(s.dps_pct),
            });
        }
    }

    let base_score_parts = BaseScoreParts {
        ehp_pct: round1(ehp_pct),
        ehp_inf: ehp_gained_inf,
        max_hit_pct: round1(max_hit_pct),
        res_bonus: round2(res_bonus),
        qol_bonus: round2(qol_bonus),
        guide_bonus: round2(guide_bonus),
        fresh_bonus: round2(signals.fresh_bonus),
        blocker_penalty: round2(blocker_penalty),
        price_exalt: signals.price_exalt,
        price_raw_divines: signals.price_raw_divines,
        weights: ScoreWeightsSnap {
            dps: w_dps,
            ehp: w_ehp,
            max_hit: w_max_hit,
        },
        unusable: ev.decision == SlotDecision::Unusable,
        hard_equip_blocked,
        freshness: signals.freshness.to_string(),
        age_hours: signals.age_hours,
        main_label,
        main_dps_old: round1(d.old_dps),
        main_dps_new: round1(d.new_dps),
        main_dps_pct: round1(d.dps_pct),
        combo_dps_old: round1(d.rotation_old_dps),
        combo_dps_new: round1(d.rotation_new_dps),
        combo_dps_pct: round1(d.rotation_dps_pct),
    };

    let life_diff = d.life.round();
    let dps_pct_r1 = round1(dps_pct);
    let ehp_pct_r1 = round1(ehp_pct);
    let max_hit_pct_r1 = round1(max_hit_pct);
    let tk = tier_key_parts(
        ctx.sort_by,
        score_r1,
        value_score,
        dps_pct_r1,
        ehp_pct_r1,
        ehp_gained_inf,
        max_hit_pct_r1,
        life_diff,
    );

    let option = TradeSlotOption {
        slot: ev.slot.clone(),
        decision: ev.decision,
        verdict: ev.verdict,
        life_diff,
        res_summary,
        guide_pct: ev.guide_match.as_ref().map(|g| g.match_pct as f64),
        highlights,
        blockers,
        breakage: ev.breakage.clone(),
        skills,
        base_score_parts,
    };

    ScoredSlotCandidate {
        option,
        effective_decision,
        focus_label,
        dps_old: round1(dps_old),
        dps_new: round1(dps_new),
        dps_pct: dps_pct_r1,
        ehp_pct: ehp_pct_r1,
        ehp_inf: ehp_gained_inf,
        max_hit_pct: max_hit_pct_r1,
        score: score_r1,
        value_score,
        usable: !hard_unusable,
        tier_key: tk,
    }
}

fn detect_sustain_mods(raw_text: &str) -> (bool, bool, bool) {
    let mut mana_on_kill = false;
    let mut mana_leech = false;
    let mut life_sustain = false;
    for line in raw_text.lines() {
        let l = line.trim();
        if contains_ascii_ci(l, "mana per enemy killed") {
            mana_on_kill = true;
        }
        if contains_ascii_ci(l, "life per enemy killed") {
            life_sustain = true;
        }
        if contains_ascii_ci(l, "leech") && !contains_ascii_ci(l, "cannot leech") {
            if contains_ascii_ci(l, "mana") {
                mana_leech = true;
            }
            if contains_ascii_ci(l, "life") {
                life_sustain = true;
            }
        }
    }
    (mana_on_kill, mana_leech, life_sustain)
}

fn score_waystone_trade_item(
    item: TradeItemInput,
    cmp: &ComparisonResult,
    ws: &crate::types::WaystoneReport,
    weights_snap: &ScoreWeightsSnap,
    ctx: &RankContext<'_>,
) -> RankedTradeItem {
    let (age_hours, freshness_str) = parse_age_hours_static(&item.age_text, &item.online_status);
    let freshness = freshness_str.to_string();
    let fresh_bonus = freshness_bonus(freshness_str);
    let (price_exalt, price_raw_divines) =
        parse_price_exalt_with_rates(&item.price_text, ctx.div_rate, ctx.chaos_rate);

    let mut blockers: Vec<String> = Vec::new();
    let mut warn_count = 0usize;
    for m in &ws.mods {
        if m.severity == WaystoneSeverity::Brick {
            let entry = if !m.reason.is_empty() {
                format!("{} ({})", m.text, m.reason)
            } else {
                m.text.clone()
            };
            blockers.push(entry);
        } else if m.severity == WaystoneSeverity::Warn {
            warn_count += 1;
            if blockers.len() < 4 {
                blockers.push(m.text.clone());
            }
        }
    }

    let mut highlights: Vec<String> = Vec::with_capacity(4);
    if ws.tier > 0 {
        highlights.push(format!("T{} (Area Lv {})", ws.tier, ws.area_level));
    }
    if ws.item_rarity_pct > 0 {
        highlights.push(format!("+{}% IIR", ws.item_rarity_pct));
    }
    if ws.pack_size_pct > 0 {
        highlights.push(format!("+{}% Pack", ws.pack_size_pct));
    }
    if ws.waystone_drop_pct > 0 {
        highlights.push(format!("+{}% Waystones", ws.waystone_drop_pct));
    }
    if highlights.is_empty() && !ws.summary.is_empty() {
        highlights.push(ws.summary.clone());
    }

    let unusable = ws.decision == SlotDecision::Unusable;
    let blocker_penalty = if unusable {
        (blockers.len().max(1) as f64) * 10.0
    } else {
        (warn_count as f64) * 6.0
    };
    let pre_penalty_juice = (ws.item_rarity_pct as f64) * 0.20
        + (ws.pack_size_pct as f64) * 0.55
        + (ws.waystone_drop_pct as f64) * 0.08
        + (ws.tier.max(0) as f64) * 1.2
        + if ws.decision == SlotDecision::Good {
            15.0
        } else {
            0.0
        };
    let juice_score = pre_penalty_juice - blocker_penalty;
    let score = if unusable {
        -1000.0
    } else {
        round1(juice_score)
    };
    let value_score = if unusable {
        -1000.0
    } else if let Some(px) = price_exalt.filter(|p| p.is_finite() && *p > 0.0) {
        let denom = px.max(0.5);
        if score > 0.0 {
            round2(score / denom.powf(0.65))
        } else {
            score
        }
    } else {
        -1000.0
    };

    let slot = if ws.tier > 0 {
        format!("Waystone T{}", ws.tier)
    } else {
        "Waystone".to_string()
    };
    let display_name = if !item.name.is_empty() {
        item.name
    } else if !ws.name.is_empty() {
        ws.name.clone()
    } else {
        cmp.item_meta.item_name.clone()
    };
    let display_base = if !item.base.is_empty() {
        item.base
    } else {
        cmp.item_meta.base_name.clone()
    };

    RankedTradeItem {
        id: item.id,
        rank: 0,
        tier: TradeTier::Skip,
        score,
        value_score,
        name: display_name,
        base: display_base,
        rarity: cmp.item_meta.rarity,
        slot,
        price_text: item.price_text,
        price_exalt,
        seller: item.seller,
        age_text: item.age_text,
        age_hours,
        freshness: freshness.clone(),
        online_status: item.online_status,
        decision: ws.decision,
        verdict: ws.verdict.into(),
        focus_label: "Waystone".to_string(),
        dps_old: 0.0,
        dps_new: 0.0,
        dps_pct: 0.0,
        ehp_pct: 0.0,
        ehp_inf: false,
        max_hit_pct: 0.0,
        life_diff: 0.0,
        armour_item: 0.0,
        res_summary: ws.summary.clone(),
        guide_pct: None,
        highlights,
        blockers,
        breakage: None,
        skills: Vec::new(),
        base_score_parts: BaseScoreParts {
            ehp_pct: 0.0,
            ehp_inf: false,
            max_hit_pct: 0.0,
            res_bonus: 0.0,
            qol_bonus: round2(pre_penalty_juice),
            guide_bonus: 0.0,
            fresh_bonus: round2(fresh_bonus),
            blocker_penalty: round2(blocker_penalty),
            price_exalt,
            price_raw_divines,
            weights: weights_snap.clone(),
            unusable,
            hard_equip_blocked: unusable,
            freshness,
            age_hours,
            main_label: "Waystone".to_string(),
            main_dps_old: 0.0,
            main_dps_new: 0.0,
            main_dps_pct: 0.0,
            combo_dps_old: 0.0,
            combo_dps_new: 0.0,
            combo_dps_pct: 0.0,
        },
        slot_options: Vec::new(),
        ok: true,
        error: None,
    }
}

fn score_trade_item(
    item: TradeItemInput,
    raw_text: &str,
    cmp: &ComparisonResult,
    ctx: &RankContext<'_>,
) -> RankedTradeItem {
    let (has_mana_on_kill, has_mana_leech, has_life_sustain) = detect_sustain_mods(raw_text);
    let has_armour_to_ele = cmp.slots.iter().any(|ev| ev.deltas.old_armour > 500.0)
        && contains_ascii_ci(raw_text, "applies to elemental damage");
    let (age_hours, freshness_str) = parse_age_hours_static(&item.age_text, &item.online_status);
    let fresh_bonus = freshness_bonus(freshness_str);
    let (price_exalt, price_raw_divines) =
        parse_price_exalt_with_rates(&item.price_text, ctx.div_rate, ctx.chaos_rate);
    let signals = ItemParsedSignals {
        has_mana_on_kill,
        has_mana_leech,
        has_life_sustain,
        has_armour_to_ele,
        age_hours,
        freshness: freshness_str,
        fresh_bonus,
        price_exalt,
        price_raw_divines,
    };

    let mut candidates: Vec<ScoredSlotCandidate> = Vec::with_capacity(cmp.slots.len());
    for ev in &cmp.slots {
        candidates.push(score_slot_candidate(&signals, cmp, ev, ctx));
    }

    let best_idx = candidates
        .iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| {
            a.usable
                .cmp(&b.usable)
                .then_with(|| a.tier_key.total_cmp(&b.tier_key))
                .then_with(|| a.score.total_cmp(&b.score))
        })
        .map(|(i, _)| i)
        .unwrap_or(0);

    let (best, slot_options) = if candidates.len() > 1 {
        let mut opts = Vec::with_capacity(candidates.len());
        let mut best_cand: Option<ScoredSlotCandidate> = None;
        for (i, c) in candidates.into_iter().enumerate() {
            if i == best_idx {
                opts.push(c.option.clone());
                best_cand = Some(c);
            } else {
                opts.push(c.option);
            }
        }
        (best_cand.expect("non-empty candidates"), opts)
    } else {
        (candidates.swap_remove(best_idx), Vec::new())
    };

    let display_name = if !item.name.is_empty() {
        item.name
    } else if !cmp.item_meta.item_name.is_empty() {
        cmp.item_meta.item_name.clone()
    } else {
        item.base.clone()
    };
    let display_base = if !item.base.is_empty() {
        item.base
    } else {
        cmp.item_meta.base_name.clone()
    };

    let price_exalt = best.option.base_score_parts.price_exalt;
    let age_hours = best.option.base_score_parts.age_hours;
    let freshness = best.option.base_score_parts.freshness.clone();

    RankedTradeItem {
        id: item.id,
        rank: 0,
        tier: TradeTier::Skip,
        score: best.score,
        value_score: best.value_score,
        name: display_name,
        base: display_base,
        rarity: cmp.item_meta.rarity,
        slot: best.option.slot,
        price_text: item.price_text,
        price_exalt,
        seller: item.seller,
        age_text: item.age_text,
        age_hours,
        freshness,
        online_status: item.online_status,
        decision: best.effective_decision,
        verdict: best.option.verdict,
        focus_label: best.focus_label,
        dps_old: best.dps_old,
        dps_new: best.dps_new,
        dps_pct: best.dps_pct,
        ehp_pct: best.ehp_pct,
        ehp_inf: best.ehp_inf,
        max_hit_pct: best.max_hit_pct,
        life_diff: best.option.life_diff,
        armour_item: cmp.item_meta.props.armour.round(),
        res_summary: best.option.res_summary,
        guide_pct: best.option.guide_pct,
        highlights: best.option.highlights,
        blockers: best.option.blockers,
        breakage: best.option.breakage,
        skills: best.option.skills,
        base_score_parts: best.option.base_score_parts,
        slot_options,
        ok: true,
        error: None,
    }
}

fn qualifies_god_tier(
    it: &RankedTradeItem,
    power_idx: usize,
    k: f64,
    top_key: f64,
    runner_up_key: Option<f64>,
    sort_by: &str,
) -> bool {
    if power_idx > 2 || it.base_score_parts.blocker_penalty > 0.0 || it.score <= 0.0 || k <= 0.0 {
        return false;
    }
    if power_idx == 2 && k < top_key * 0.95 {
        return false;
    }
    let strong_upgrade = match sort_by {
        "dps" => it.dps_pct >= 20.0,
        "ehp" => it.ehp_inf || it.ehp_pct >= 22.0,
        _ => {
            it.score >= 35.0
                || it.dps_pct >= 20.0
                || it.ehp_pct >= 20.0
                || it.ehp_inf
                || (it.dps_pct >= 12.0 && it.ehp_pct >= 10.0)
        }
    };
    if !strong_upgrade {
        return false;
    }
    let dominant_outlier = match runner_up_key {
        Some(ru) if ru > 0.0 => k >= ru * 1.25 && (k - ru) >= 10.0,
        Some(ru) => k >= 35.0 && (k - ru) >= 15.0,
        None => false,
    };
    let massive_upgrade = match sort_by {
        "dps" => it.dps_pct >= 35.0,
        "ehp" => it.ehp_inf || it.ehp_pct >= 30.0,
        _ => {
            it.score >= 55.0
                || it.ehp_inf
                || it.dps_pct >= 35.0
                || it.ehp_pct >= 30.0
                || (it.dps_pct >= 25.0 && it.ehp_pct >= 12.0)
        }
    };
    dominant_outlier || massive_upgrade
}

fn assign_tiers(items: &mut [RankedTradeItem], sort_by: &str) {
    let min_viable_key = match sort_by {
        "dps" => -15.0,
        "ehp" => -10.0,
        _ => -5.0,
    };

    // Preserve display rank from sort_key order, defaulting all items to SKIP
    let mut viable: Vec<(usize, f64)> = Vec::new();
    for (i, it) in items.iter_mut().enumerate() {
        it.rank = i + 1;
        it.tier = TradeTier::Skip;
        let k = tier_key(it, sort_by);
        if it.ok && it.decision != SlotDecision::Unusable && k > min_viable_key {
            viable.push((i, k));
        }
    }

    // Compute top_key, runner_up_key, and GOD/S/A/B/C eligibility from pure tier_key descending
    // (excluding fresh_bonus so an AFK #1 power outlier is never demoted or compared against itself)
    viable.sort_by(|&(ia, ka), &(ib, kb)| {
        kb.total_cmp(&ka)
            .then_with(|| items[ib].score.total_cmp(&items[ia].score))
            .then_with(|| ia.cmp(&ib))
    });

    let viable_count = viable.len();
    if viable_count == 0 {
        return;
    }

    let s_cap = (((viable_count as f64) * 0.16).ceil() as usize).clamp(1, 5);
    let a_cap = s_cap + (((viable_count as f64) * 0.25).ceil() as usize).clamp(1, 10);
    let b_cap = a_cap + (((viable_count as f64) * 0.35).ceil() as usize).clamp(1, 18);

    let top_key = viable[0].1;
    // Compare #1 against #2 (or next lower item if #1 and #2 are near-tied) for outlier dominance;
    // guard top_key <= 0 so `top_key * 0.95` never flips sign above `top_key`.
    let runner_up_key = if top_key > 0.0 {
        viable
            .iter()
            .skip(1)
            .map(|&(_, k)| k)
            .find(|&v| v < top_key * 0.95)
            .or_else(|| viable.get(1).map(|&(_, k)| k))
    } else {
        viable.get(1).map(|&(_, k)| k)
    };
    let s_band = if top_key > 0.0 && top_key < 1.0 {
        (top_key * 0.25).max(0.01)
    } else {
        (top_key.abs() * 0.20).max(10.0)
    };
    let s_floor = if top_key <= 0.0 {
        f64::INFINITY
    } else if top_key < 1.0 {
        (top_key - s_band).max(top_key * 0.5)
    } else {
        (top_key - s_band).max(1.0)
    };

    for (pos, &(idx, k)) in viable.iter().enumerate() {
        let power_idx = pos + 1;
        let it = &mut items[idx];
        if qualifies_god_tier(it, power_idx, k, top_key, runner_up_key, sort_by) {
            it.tier = TradeTier::God;
        } else if power_idx <= s_cap && k >= s_floor {
            it.tier = TradeTier::S;
        } else if power_idx <= a_cap && k >= 0.0 {
            it.tier = TradeTier::A;
        } else if power_idx <= b_cap {
            it.tier = TradeTier::B;
        } else {
            it.tier = TradeTier::C;
        }
    }
}

fn parse_trade_number_bytes(bytes: &[u8], start: usize) -> Option<(f64, usize)> {
    let mut i = start;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_digit() || (b == b'.' && bytes.get(i + 1).is_some_and(u8::is_ascii_digit)) {
            break;
        }
        i += 1;
    }
    if i >= bytes.len() {
        return None;
    }
    let mut stack = [0u8; 48];
    let mut len = 0usize;
    let mut overflow: Option<String> = None;
    let mut has_dot = false;
    let mut push_byte = |b: u8| {
        if let Some(ref mut s) = overflow {
            s.push(b as char);
        } else if len < stack.len() {
            stack[len] = b;
            len += 1;
        } else {
            let mut s = String::with_capacity(64);
            s.push_str(std::str::from_utf8(&stack[..len]).unwrap_or(""));
            s.push(b as char);
            overflow = Some(s);
        }
    };
    if bytes[i] == b'.' {
        push_byte(b'0');
    }
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_digit() {
            push_byte(b);
        } else if b == b'.' {
            if has_dot {
                break;
            }
            has_dot = true;
            push_byte(b'.');
        } else if b == b',' {
            let is_thousands = i + 3 < bytes.len()
                && bytes[i + 1].is_ascii_digit()
                && bytes[i + 2].is_ascii_digit()
                && bytes[i + 3].is_ascii_digit()
                && !bytes.get(i + 4).is_some_and(u8::is_ascii_digit);
            if is_thousands {
                // strip thousands separator
            } else if bytes.get(i + 1).is_some_and(u8::is_ascii_digit) && !has_dot {
                // European decimal comma (e.g. "1,5 div")
                has_dot = true;
                push_byte(b'.');
            } else {
                break;
            }
        } else {
            break;
        }
        i += 1;
    }
    let num_str: &str = match overflow.as_deref() {
        Some(s) => s,
        None => std::str::from_utf8(&stack[..len]).ok()?,
    };
    let val = num_str.parse::<f64>().ok()?;
    if val.is_finite() && val > 0.0 {
        Some((val, i))
    } else {
        None
    }
}

pub fn parse_price_exalt_with_rates(
    price_text: &str,
    div_rate: f64,
    chaos_rate: f64,
) -> (Option<f64>, Option<f64>) {
    let bytes = price_text.as_bytes();
    let Some((mut val, i)) = parse_trade_number_bytes(bytes, 0) else {
        return (None, None);
    };
    // Support fractional prices such as "1/2 divine" or "3 / 4 div"
    let mut j = i;
    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
        j += 1;
    }
    if j < bytes.len() && bytes[j] == b'/' {
        j += 1;
        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
            j += 1;
        }
        if j < bytes.len()
            && (bytes[j].is_ascii_digit()
                || (bytes[j] == b'.' && bytes.get(j + 1).is_some_and(u8::is_ascii_digit)))
            && let Some((den, _)) = parse_trade_number_bytes(bytes, j)
            && den > 0.0
        {
            val /= den;
        }
    }
    if !val.is_finite() || val <= 0.0 {
        return (None, None);
    }

    let d_rate = if div_rate.is_finite() && div_rate > 0.0 {
        div_rate
    } else {
        DEFAULT_DIVINE_EXALT_RATE
    };
    let c_rate = if chaos_rate.is_finite() && chaos_rate > 0.0 {
        chaos_rate
    } else {
        DEFAULT_CHAOS_EXALT_RATE
    };

    const B_SHARD: u16 = 1 << 0;
    const B_DIVINE: u16 = 1 << 1;
    const B_MIRROR: u16 = 1 << 2;
    const B_ANNUL: u16 = 1 << 3;
    const B_EXALT: u16 = 1 << 4;
    const B_CHAOS: u16 = 1 << 5;
    const B_CHANCE: u16 = 1 << 6;
    const B_VAAL: u16 = 1 << 7;
    const B_REGAL: u16 = 1 << 8;
    const B_ALCH: u16 = 1 << 9;
    const B_SMALL: u16 = 1 << 10;

    let mut mask: u16 = 0;
    for w in price_text
        .split(|c: char| !c.is_ascii_alphabetic())
        .filter(|w| !w.is_empty())
    {
        if w.eq_ignore_ascii_case("shard") || w.eq_ignore_ascii_case("shards") {
            mask |= B_SHARD;
        } else if w.eq_ignore_ascii_case("divine")
            || w.eq_ignore_ascii_case("divines")
            || w.eq_ignore_ascii_case("div")
        {
            mask |= B_DIVINE;
        } else if w.eq_ignore_ascii_case("mirror") || w.eq_ignore_ascii_case("mirrors") {
            mask |= B_MIRROR;
        } else if w.eq_ignore_ascii_case("annul")
            || w.eq_ignore_ascii_case("annulment")
            || w.eq_ignore_ascii_case("annuls")
        {
            mask |= B_ANNUL;
        } else if w.eq_ignore_ascii_case("exalted")
            || w.eq_ignore_ascii_case("exalt")
            || w.eq_ignore_ascii_case("exalts")
            || w.eq_ignore_ascii_case("ex")
        {
            mask |= B_EXALT;
        } else if w.eq_ignore_ascii_case("chaos") {
            mask |= B_CHAOS;
        } else if w.eq_ignore_ascii_case("chance") {
            mask |= B_CHANCE;
        } else if w.eq_ignore_ascii_case("vaal") || w.eq_ignore_ascii_case("vaals") {
            mask |= B_VAAL;
        } else if w.eq_ignore_ascii_case("regal") || w.eq_ignore_ascii_case("regals") {
            mask |= B_REGAL;
        } else if w.eq_ignore_ascii_case("alchemy")
            || w.eq_ignore_ascii_case("alch")
            || w.eq_ignore_ascii_case("alchs")
        {
            mask |= B_ALCH;
        } else if w.eq_ignore_ascii_case("augmentation")
            || w.eq_ignore_ascii_case("transmutation")
            || w.eq_ignore_ascii_case("transmute")
            || w.eq_ignore_ascii_case("transmutes")
            || w.eq_ignore_ascii_case("aug")
            || w.eq_ignore_ascii_case("augs")
        {
            mask |= B_SMALL;
        }
    }

    let shard_div = if (mask & B_SHARD) != 0 { 20.0 } else { 1.0 };
    // Check trade currencies BEFORE rejecting "gold" so instant-buyout DOM strings like
    // "20× Exalted Orb Fee: 1,500 Gold" still parse as 20.0 Ex while pure "50000 Gold" returns None.
    if (mask & B_DIVINE) != 0 {
        let eff_div = val / shard_div;
        let raw_div = (eff_div * 10_000.0).round() / 10_000.0;
        return (
            Some((eff_div * d_rate * 100.0).round() / 100.0),
            Some(raw_div),
        );
    }
    let mult = if (mask & B_MIRROR) != 0 {
        50000.0
    } else if (mask & B_ANNUL) != 0 {
        15.0
    } else if (mask & B_EXALT) != 0 {
        1.0
    } else if (mask & B_CHAOS) != 0 {
        c_rate
    } else if (mask & B_CHANCE) != 0 {
        0.4
    } else if (mask & B_VAAL) != 0 {
        0.35
    } else if (mask & B_REGAL) != 0 {
        0.25
    } else if (mask & B_ALCH) != 0 {
        0.2
    } else if (mask & B_SMALL) != 0 {
        0.05
    } else {
        // Pure Gold prices (e.g. "50000 Gold") and unknown currencies fall through here.
        return (None, None);
    };
    (
        Some((val * (mult / shard_div) * 100.0).round() / 100.0),
        None,
    )
}

fn parse_age_hours_static(age_text: &str, online_status: &str) -> (Option<f64>, &'static str) {
    let hours = extract_hours_only(age_text);
    // Prioritize Instant Buyout (merchant) over AFK/DND/Offline since buyouts work regardless of seller status.
    if contains_ascii_ci(online_status, "instant") {
        return (hours, "INSTANT");
    }
    if contains_ascii_ci(online_status, "offline") {
        return (hours, "OFFLINE");
    }
    if contains_ascii_ci(online_status, "do not disturb")
        || online_status
            .split(|c: char| !c.is_ascii_alphabetic())
            .any(|w| w.eq_ignore_ascii_case("dnd"))
    {
        return (hours, "DND");
    }
    if contains_ascii_ci(online_status, "afk") {
        return (hours, "AFK");
    }
    let tag = match hours {
        Some(h) if h <= 3.0 => "HOT",
        Some(h) if h <= 24.5 => "FRESH",
        Some(h) if h <= 72.5 => "RECENT",
        Some(_) => "STALE",
        None => "RECENT",
    };
    (hours, tag)
}

#[cfg(test)]
pub fn parse_age_hours(age_text: &str, online_status: &str) -> (Option<f64>, String) {
    let (h, tag) = parse_age_hours_static(age_text, online_status);
    (h, tag.to_string())
}

fn extract_hours_only(age_text: &str) -> Option<f64> {
    if contains_ascii_ci(age_text, "just now")
        || contains_ascii_ci(age_text, "few moments")
        || contains_ascii_ci(age_text, "a few seconds")
    {
        return Some(0.05);
    }
    let mut prev: Option<&str> = None;
    let mut saw_a_min = false;
    let mut saw_an_hour = false;
    let mut saw_a_day = false;
    let mut saw_a_week = false;
    let mut saw_a_month = false;
    let mut saw_a_year = false;

    for tok in age_text
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '.')
        .filter(|t| !t.is_empty())
    {
        if let Some(p) = prev {
            if p.as_bytes()
                .first()
                .is_some_and(|b| b.is_ascii_digit() || *b == b'.')
                && let Ok(n) = p.parse::<f64>()
                && n.is_finite()
                && n >= 0.0
            {
                if starts_with_ascii_ci(tok, "sec") {
                    return Some(n / 3600.0);
                } else if starts_with_ascii_ci(tok, "min") {
                    return Some(n / 60.0);
                } else if starts_with_ascii_ci(tok, "hour") || starts_with_ascii_ci(tok, "hr") {
                    return Some(n);
                } else if starts_with_ascii_ci(tok, "day") {
                    return Some(n * 24.0);
                } else if starts_with_ascii_ci(tok, "week") {
                    return Some(n * 168.0);
                } else if starts_with_ascii_ci(tok, "month") {
                    return Some(n * 720.0);
                } else if starts_with_ascii_ci(tok, "year")
                    || tok.eq_ignore_ascii_case("yr")
                    || tok.eq_ignore_ascii_case("yrs")
                {
                    return Some(n * 8760.0);
                }
            } else if p.eq_ignore_ascii_case("a") {
                if starts_with_ascii_ci(tok, "min") {
                    saw_a_min = true;
                } else if starts_with_ascii_ci(tok, "day") {
                    saw_a_day = true;
                } else if starts_with_ascii_ci(tok, "week") {
                    saw_a_week = true;
                } else if starts_with_ascii_ci(tok, "month") {
                    saw_a_month = true;
                } else if starts_with_ascii_ci(tok, "year") || tok.eq_ignore_ascii_case("yr") {
                    saw_a_year = true;
                }
            } else if p.eq_ignore_ascii_case("an")
                && (starts_with_ascii_ci(tok, "hour") || starts_with_ascii_ci(tok, "hr"))
            {
                saw_an_hour = true;
            }
        }
        prev = Some(tok);
    }
    if contains_ascii_ci(age_text, "second") {
        return Some(0.05);
    }
    if saw_a_min {
        return Some(1.0 / 60.0);
    }
    if saw_an_hour {
        return Some(1.0);
    }
    if saw_a_day || contains_ascii_ci(age_text, "yesterday") {
        return Some(24.0);
    }
    if saw_a_week || contains_ascii_ci(age_text, "last week") {
        return Some(168.0);
    }
    if saw_a_month || contains_ascii_ci(age_text, "last month") {
        return Some(720.0);
    }
    if saw_a_year || contains_ascii_ci(age_text, "last year") {
        return Some(8760.0);
    }
    None
}

fn format_div_rate(div_rate: f64) -> String {
    let r = if div_rate.is_finite() && div_rate > 0.0 {
        div_rate
    } else {
        DEFAULT_DIVINE_EXALT_RATE
    };
    if (r - r.round()).abs() < 1e-6 {
        format!("{}", r.round() as i64)
    } else {
        format!("{r:.2}")
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PrevTok {
    Start,
    Word,
    PrefixKeyword,
    AsiKeyword,
    CloseExpr,
    CloseBrace,
    CloseBlock,
    StringLike,
    Regex,
    NoAsiPunct,
    IncDec,
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

fn is_asi_keyword(w: &str) -> bool {
    matches!(w, "return" | "throw" | "break" | "continue" | "yield")
}

fn is_prefix_keyword(w: &str) -> bool {
    matches!(
        w,
        "case"
            | "in"
            | "instanceof"
            | "typeof"
            | "void"
            | "delete"
            | "new"
            | "of"
            | "else"
            | "do"
            | "await"
            | "const"
            | "let"
            | "var"
            | "function"
            | "async"
    )
}

fn emit_min_sep(
    out: &mut String,
    prev_kind: PrevTok,
    next_first: u8,
    next_word: &str,
    pending_space: bool,
    pending_newline: bool,
) {
    if !pending_space && !pending_newline {
        return;
    }
    let Some(&prev_last) = out.as_bytes().last() else {
        return;
    };
    if pending_newline {
        let keep_nl = match prev_kind {
            PrevTok::AsiKeyword => !matches!(next_first, b';' | b'}'),
            PrevTok::IncDec => !matches!(next_first, b';' | b',' | b')' | b']' | b'}'),
            PrevTok::Word
            | PrevTok::CloseExpr
            | PrevTok::StringLike
            | PrevTok::Regex
            | PrevTok::CloseBrace => {
                !matches!(
                    next_first,
                    b';' | b','
                        | b')'
                        | b']'
                        | b'}'
                        | b'.'
                        | b'?'
                        | b':'
                        | b'&'
                        | b'|'
                        | b'='
                        | b'<'
                        | b'>'
                        | b'+'
                        | b'-'
                        | b'*'
                        | b'/'
                        | b'%'
                ) && !matches!(
                    next_word,
                    "else" | "catch" | "finally" | "in" | "of" | "instanceof"
                )
            }
            _ => false,
        };
        if keep_nl {
            out.push('\n');
            return;
        }
    }
    let need_space = (is_word_byte(prev_last) && is_word_byte(next_first))
        || (prev_last == b'+' && next_first == b'+')
        || (prev_last == b'-' && next_first == b'-')
        || (prev_last == b'/' && (next_first == b'/' || next_first == b'*'))
        || (prev_kind == PrevTok::Regex && next_first == b'/');
    if need_space {
        out.push(' ');
    }
}

/// Deterministic, syntax-safe JS compactor for bookmarklet URLs.
/// Preserves string literals, regex literals, template literal interpolations,
/// and ASI-sensitive line breaks while stripping comments, indentation,
/// redundant spaces/newlines, and multiline CSS/HTML whitespace inside templates.
fn minify_bookmarklet_js(src: &str) -> String {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut i = 0usize;
    let mut prev_kind = PrevTok::Start;
    let mut pending_space = false;
    let mut pending_newline = false;
    let mut tpl_braces: Vec<usize> = Vec::new();
    let mut brace_is_expr: Vec<bool> = Vec::new();
    let mut in_tpl_text = false;

    while i < len {
        if in_tpl_text {
            let b = bytes[i];
            if b == b'\\' && i + 1 < len {
                out.push('\\');
                i += 1;
                let ch_len = src[i..].chars().next().map_or(1, char::len_utf8);
                out.push_str(&src[i..i + ch_len]);
                i += ch_len;
                continue;
            }
            if b == b'`' {
                out.push('`');
                i += 1;
                in_tpl_text = false;
                prev_kind = PrevTok::StringLike;
                continue;
            }
            if b == b'$' && i + 1 < len && bytes[i + 1] == b'{' {
                out.push_str("${");
                i += 2;
                in_tpl_text = false;
                tpl_braces.push(0);
                prev_kind = PrevTok::Start;
                pending_space = false;
                pending_newline = false;
                continue;
            }
            if b == b'\r' || b == b'\n' {
                let prev_ch = out.as_bytes().last().copied().unwrap_or(b'`');
                while i < len && matches!(bytes[i], b'\r' | b'\n' | b' ' | b'\t') {
                    i += 1;
                }
                let next_ch = bytes.get(i).copied().unwrap_or(b'`');
                if prev_ch != b'`'
                    && next_ch != b'`'
                    && !matches!(prev_ch, b'>' | b'}' | b';' | b'{')
                    && !matches!(next_ch, b'<' | b'.' | b'#')
                {
                    out.push(' ');
                }
                continue;
            }
            let ch_len = src[i..].chars().next().map_or(1, char::len_utf8);
            out.push_str(&src[i..i + ch_len]);
            i += ch_len;
            continue;
        }

        let b = bytes[i];

        // Whitespace
        if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
            if b == b'\n' || b == b'\r' {
                pending_newline = true;
            } else {
                pending_space = true;
            }
            i += 1;
            continue;
        }

        // Line comments: // ...
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            pending_newline = true;
            continue;
        }

        // Block comments: /* ... */
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            i += 2;
            let mut saw_nl = false;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                if bytes[i] == b'\n' {
                    saw_nl = true;
                }
                i += 1;
            }
            i = (i + 2).min(len);
            if saw_nl {
                pending_newline = true;
            } else {
                pending_space = true;
            }
            continue;
        }

        // Quoted strings: '...' or "..."
        if b == b'\'' || b == b'"' {
            emit_min_sep(&mut out, prev_kind, b, "", pending_space, pending_newline);
            pending_space = false;
            pending_newline = false;
            let quote = b;
            let start = i;
            i += 1;
            while i < len {
                let c = bytes[i];
                if c == b'\\' && i + 1 < len {
                    i += 2;
                    continue;
                }
                i += 1;
                if c == quote {
                    break;
                }
            }
            out.push_str(&src[start..i]);
            prev_kind = PrevTok::StringLike;
            continue;
        }

        // Template literal start: `...`
        if b == b'`' {
            emit_min_sep(
                &mut out,
                prev_kind,
                b'`',
                "",
                pending_space,
                pending_newline,
            );
            pending_space = false;
            pending_newline = false;
            out.push('`');
            i += 1;
            in_tpl_text = true;
            continue;
        }

        // Regex literal vs division operator
        if b == b'/'
            && matches!(
                prev_kind,
                PrevTok::Start
                    | PrevTok::PrefixKeyword
                    | PrevTok::AsiKeyword
                    | PrevTok::NoAsiPunct
                    | PrevTok::CloseBrace
                    | PrevTok::CloseBlock
            )
        {
            emit_min_sep(
                &mut out,
                prev_kind,
                b'/',
                "",
                pending_space,
                pending_newline,
            );
            pending_space = false;
            pending_newline = false;
            let start = i;
            i += 1;
            let mut in_class = false;
            while i < len {
                let c = bytes[i];
                if c == b'\\' && i + 1 < len {
                    i += 2;
                    continue;
                }
                if c == b'[' {
                    in_class = true;
                } else if c == b']' {
                    in_class = false;
                } else if c == b'/' && !in_class {
                    i += 1;
                    break;
                }
                i += 1;
            }
            while i < len && bytes[i].is_ascii_alphabetic() {
                i += 1;
            }
            out.push_str(&src[start..i]);
            prev_kind = PrevTok::Regex;
            continue;
        }

        // Identifiers, keywords, and numbers
        if is_word_byte(b) {
            let start = i;
            let is_num = b.is_ascii_digit();
            while i < len && is_word_byte(bytes[i]) {
                i += 1;
            }
            if is_num && i + 1 < len && bytes[i] == b'.' && bytes[i + 1].is_ascii_digit() {
                i += 1;
                while i < len && bytes[i].is_ascii_digit() {
                    i += 1;
                }
            }
            let tok = &src[start..i];
            emit_min_sep(&mut out, prev_kind, b, tok, pending_space, pending_newline);
            pending_space = false;
            pending_newline = false;
            out.push_str(tok);
            prev_kind = if is_asi_keyword(tok) {
                PrevTok::AsiKeyword
            } else if is_prefix_keyword(tok) {
                PrevTok::PrefixKeyword
            } else {
                PrevTok::Word
            };
            continue;
        }

        // Closing brace of a template literal ${...} expression
        if b == b'}'
            && let Some(depth) = tpl_braces.last_mut()
        {
            if *depth == 0 {
                tpl_braces.pop();
                out.push('}');
                i += 1;
                in_tpl_text = true;
                pending_space = false;
                pending_newline = false;
                continue;
            }
            *depth -= 1;
        } else if b == b'{'
            && let Some(depth) = tpl_braces.last_mut()
        {
            *depth += 1;
        }

        // Multi-character operators (++, --, ===, !==, =>, &&, ||, ??, ?., etc.)
        if (b == b'+' || b == b'-') && i + 1 < len && bytes[i + 1] == b {
            emit_min_sep(&mut out, prev_kind, b, "", pending_space, pending_newline);
            pending_space = false;
            pending_newline = false;
            out.push_str(&src[i..i + 2]);
            i += 2;
            prev_kind = PrevTok::IncDec;
            continue;
        }

        emit_min_sep(&mut out, prev_kind, b, "", pending_space, pending_newline);
        pending_space = false;
        pending_newline = false;

        if b == b'{' {
            let is_expr = match prev_kind {
                PrevTok::AsiKeyword => true,
                PrevTok::NoAsiPunct => out.as_bytes().last().is_some_and(|&c| {
                    matches!(
                        c,
                        b'=' | b'('
                            | b'['
                            | b','
                            | b':'
                            | b'?'
                            | b'&'
                            | b'|'
                            | b'!'
                            | b'+'
                            | b'-'
                            | b'*'
                            | b'/'
                            | b'<'
                            | b'>'
                    )
                }),
                _ => false,
            };
            brace_is_expr.push(is_expr);
            out.push('{');
            i += 1;
            prev_kind = PrevTok::NoAsiPunct;
            continue;
        }

        if b == b'}' {
            let is_expr = brace_is_expr.pop().unwrap_or(true);
            if !is_expr && out.ends_with(';') {
                let bytes_out = out.as_bytes();
                let before_semi = bytes_out.len().checked_sub(2).map(|k| bytes_out[k]);
                if !matches!(before_semi, None | Some(b')' | b';' | b'{')) {
                    out.pop();
                }
            }
            out.push('}');
            i += 1;
            prev_kind = if is_expr {
                PrevTok::CloseBrace
            } else {
                PrevTok::CloseBlock
            };
            continue;
        }

        let ch_len = src[i..].chars().next().map_or(1, char::len_utf8);
        out.push_str(&src[i..i + ch_len]);
        i += ch_len;
        prev_kind = match b {
            b')' | b']' => PrevTok::CloseExpr,
            b'}' => PrevTok::CloseBrace,
            _ => PrevTok::NoAsiPunct,
        };
    }

    out
}

fn enhance_trade_ranker_js_v9(src: &str) -> String {
    let mut js = src.to_string();

    // 1. Inject compact amber (soft) and red (hard) breakage badge CSS rules
    const CSS_ANCHOR: &str = ".p2r-pulse{";
    const CSS_PATCH: &str = ".p2r-brk{display:inline-block;vertical-align:middle;padding:1px 5px;border-radius:2px;font:700 10.5px/1.3 inherit;cursor:help;max-width:240px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}\n.p2r-brk.soft{background:#451a03;color:#fde68a;border:1px solid #d97706}\n.p2r-brk.hard{background:#450a0a;color:#fecaca;border:1px solid #ef4444}\n.p2r-pulse{";
    if !js.contains(".p2r-brk{") && js.contains(CSS_ANCHOR) {
        js = js.replacen(CSS_ANCHOR, CSS_PATCH, 1);
    }

    // 2. Propagate slot-specific `breakage` across multi-slot client-side re-ranking
    const OPT_ANCHOR: &str = "blockers: opt.blockers || raw.blockers || [],";
    const OPT_PATCH: &str = "blockers: opt.blockers || raw.blockers || [],\n    breakage: (opt === raw ? raw.breakage : opt.breakage) ?? null,";
    if !js.contains("opt.breakage") && js.contains(OPT_ANCHOR) {
        js = js.replacen(OPT_ANCHOR, OPT_PATCH, 1);
    }

    // 3. Add compact breakage badge + tooltip helpers right before `stampInlineBadges`
    const STAMP_FN_ANCHOR: &str = "function stampInlineBadges(items) {";
    const STAMP_FN_PATCH: &str = r#"function breakageTooltip(b){return !b?'':[...(b.issues||[]).map(i=>(i.severity==='hard'?'✕ ':'⚠ ')+(i.detail||i.label||'')),...(b.fixes||[]).map(f=>'Fix: '+(f.label||'')+(+(f.estimated_ex||0)>0?' (~'+r1(+f.estimated_ex)+' Ex)':' (0 Ex)'))].join('\n')||b.summary||''}
function breakageBadgeHtml(b){if(!b||(!b.summary&&!(b.issues&&b.issues.length)))return'';const s=b.summary||(b.issues||[]).map(i=>i.label).filter(Boolean).join(', ');return`<span class="p2r-brk ${b.has_hard_break?'hard':'soft'}" title="${esc(breakageTooltip(b))}">⚠ ${esc(s)}</span>`}
function stampInlineBadges(items) {"#;
    if !js.contains("function breakageBadgeHtml(") && js.contains(STAMP_FN_ANCHOR) {
        js = js.replacen(STAMP_FN_ANCHOR, STAMP_FN_PATCH, 1);
    }

    // 4. Render breakage badge inline on every ranked Trade2 listing card beside KPIs
    const INLINE_ANCHOR: &str = "${it.res_summary ? '<span class=\"p2r-res\">' + esc(it.res_summary) + '</span>' : ''}<span class=\"p2r-fresh ${fresh}\">${esc(fresh)}</span>";
    const INLINE_PATCH: &str = "${it.res_summary ? '<span class=\"p2r-res\">' + esc(it.res_summary) + '</span>' : ''}${breakageBadgeHtml(it.breakage)}<span class=\"p2r-fresh ${fresh}\">${esc(fresh)}</span>";
    if js.contains(INLINE_ANCHOR) {
        js = js.replacen(INLINE_ANCHOR, INLINE_PATCH, 1);
    }

    // 5. Render breakage badge inside the floating Tier List drawer cards as well
    const DRAWER_BLK_ANCHOR: &str = "const blkHtml = it.blockers?.length ? '<div class=\"p2r-blk\">⚠ ' + it.blockers.map(esc).join(' · ') + '</div>' : '';";
    const DRAWER_BLK_PATCH: &str = "const brkBadge=breakageBadgeHtml(it.breakage),brkHtml=brkBadge?'<div class=\"p2r-hi\">'+brkBadge+'</div>':'';\n    const blkHtml = it.blockers?.length ? '<div class=\"p2r-blk\">⚠ ' + it.blockers.map(esc).join(' · ') + '</div>' : '';";
    if !js.contains("brkBadge=breakageBadgeHtml") && js.contains(DRAWER_BLK_ANCHOR) {
        js = js.replacen(DRAWER_BLK_ANCHOR, DRAWER_BLK_PATCH, 1);
    }
    const DRAWER_CARD_ANCHOR: &str = "${it.res_summary ? '<div class=\"p2r-hi p2r-res\">' + esc(it.res_summary) + '</div>' : ''}${hiHtml}${blkHtml}";
    const DRAWER_CARD_PATCH: &str = "${it.res_summary ? '<div class=\"p2r-hi p2r-res\">' + esc(it.res_summary) + '</div>' : ''}${brkHtml}${hiHtml}${blkHtml}";
    if js.contains(DRAWER_CARD_ANCHOR) {
        js = js.replacen(DRAWER_CARD_ANCHOR, DRAWER_CARD_PATCH, 1);
    }

    js
}

fn minified_bookmarklet_template() -> &'static str {
    static CACHE: OnceLock<String> = OnceLock::new();
    CACHE.get_or_init(|| {
        let enhanced = enhance_trade_ranker_js_v9(TRADE_RANKER_JS_TEMPLATE);
        minify_bookmarklet_js(&enhanced)
    })
}

fn replace_placeholders(template: &str, pairs: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len() + 64);
    let mut rest = template;
    while let Some(pos) = rest.find("__") {
        out.push_str(&rest[..pos]);
        rest = &rest[pos..];
        let mut matched = false;
        for &(key, val) in pairs {
            if let Some(after) = rest.strip_prefix(key) {
                out.push_str(val);
                rest = after;
                matched = true;
                break;
            }
        }
        if !matched {
            out.push_str("__");
            rest = &rest[2..];
        }
    }
    out.push_str(rest);
    out
}

fn build_bookmarklet_js(port: u16, div_rate: f64) -> String {
    let port_str = port.to_string();
    let ver_str = BOOKMARKLET_VER.to_string();
    let div_str = format_div_rate(div_rate);
    replace_placeholders(
        minified_bookmarklet_template(),
        &[
            ("__PORT__", &port_str),
            ("__BOOKMARKLET_VER__", &ver_str),
            ("__DIV_RATE__", &div_str),
        ],
    )
}

fn percent_encode_bookmarklet(js: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = Vec::with_capacity(11 + js.len() + js.len() / 2);
    out.extend_from_slice(b"javascript:");
    for &b in js.as_bytes() {
        // RFC 3986 sub-delim `'` is valid unencoded in javascript: URLs (and HTML-escaped via
        // `html_escape` when embedded in setup HTML), keeping the v9 bookmarklet well under 55 KiB.
        if !(0x20..0x7F).contains(&b)
            || matches!(b, b' ' | b'"' | b'<' | b'>' | b'#' | b'%' | b'&' | b'\\')
        {
            out.push(b'%');
            out.push(HEX[(b >> 4) as usize]);
            out.push(HEX[(b & 0x0F) as usize]);
        } else {
            out.push(b);
        }
    }
    String::from_utf8(out).unwrap_or_default()
}

fn html_escape(s: &str) -> Cow<'_, str> {
    if !s
        .as_bytes()
        .iter()
        .any(|&b| matches!(b, b'&' | b'<' | b'>' | b'"' | b'\''))
    {
        return Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len() + 16);
    let mut last = 0usize;
    for (i, &b) in s.as_bytes().iter().enumerate() {
        let esc = match b {
            b'&' => "&amp;",
            b'<' => "&lt;",
            b'>' => "&gt;",
            b'"' => "&quot;",
            b'\'' => "&#39;",
            _ => continue,
        };
        out.push_str(&s[last..i]);
        out.push_str(esc);
        last = i + 1;
    }
    out.push_str(&s[last..]);
    Cow::Owned(out)
}

struct CachedBookmarkletHref {
    port: u16,
    div_rate: String,
    href_esc: Arc<String>,
}

fn render_setup_html(
    http_state: &TradeHttpState,
    port: u16,
    div_rate: f64,
    summary: &Value,
) -> String {
    let href_esc = http_state.cached_bookmarklet_href_escaped(port, div_rate);
    let build_name = summary
        .get("build_name")
        .and_then(|v| v.as_str())
        .unwrap_or("No build loaded");
    let class_name = summary
        .get("ascend_class_name")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty() && *s != "None")
        .or_else(|| summary.get("class_name").and_then(|v| v.as_str()))
        .unwrap_or("Exile");
    let level = summary.get("level").and_then(|v| v.as_i64()).unwrap_or(0);
    let sync_status = summary
        .get("sync_status")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let port_str = port.to_string();
    let build_esc = html_escape(build_name);
    let level_str = level.to_string();
    let class_esc = html_escape(class_name);
    let sync_esc = html_escape(sync_status);
    let ver_str = BOOKMARKLET_VER.to_string();
    let div_str = format_div_rate(div_rate);

    replace_placeholders(
        TRADE_SETUP_HTML_TEMPLATE,
        &[
            ("__PORT__", &port_str),
            ("__BUILD__", &build_esc),
            ("__LEVEL__", &level_str),
            ("__CLASS__", &class_esc),
            ("__HREF__", href_esc.as_str()),
            ("__SYNC__", &sync_esc),
            ("__BOOKMARKLET_VER__", &ver_str),
            ("__DIV_RATE__", &div_str),
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    fn parse_price_exalt(price_text: &str) -> Option<f64> {
        parse_price_exalt_with_rates(
            price_text,
            DEFAULT_DIVINE_EXALT_RATE,
            DEFAULT_CHAOS_EXALT_RATE,
        )
        .0
    }

    #[test]
    fn parses_poe2_trade_prices_to_exalts() {
        assert_eq!(parse_price_exalt("1× Exalted Orb"), Some(1.0));
        assert_eq!(parse_price_exalt("1,200 Exalted Orb"), Some(1200.0));
        assert_eq!(parse_price_exalt("~b/o 2 exalted"), Some(2.0));
        assert_eq!(parse_price_exalt("4× Regal Orb"), Some(1.0));
        assert_eq!(parse_price_exalt("1× Divine Orb"), Some(100.0));
        assert_eq!(parse_price_exalt("2× Chaos Orb"), Some(6.0));
        assert_eq!(parse_price_exalt("1× Mirror of Kalandra"), Some(50000.0));
        assert_eq!(parse_price_exalt("no price"), None);
    }

    #[test]
    fn parses_poe2_trade_prices_with_custom_divine_and_chaos_rates_and_fractions() {
        assert_eq!(
            parse_price_exalt_with_rates("2× Divine Orb", 175.0, 3.0),
            (Some(350.0), Some(2.0))
        );
        assert_eq!(
            parse_price_exalt_with_rates("1.5 div", 120.0, 3.0),
            (Some(180.0), Some(1.5))
        );
        assert_eq!(
            parse_price_exalt_with_rates("1/2 divine", 120.0, 3.0),
            (Some(60.0), Some(0.5))
        );
        assert_eq!(
            parse_price_exalt_with_rates("~b/o 3/4 Divine Orb", 100.0, 3.0),
            (Some(75.0), Some(0.75))
        );
        assert_eq!(
            parse_price_exalt_with_rates("1 / 2 Chaos Orb", 100.0, 4.0),
            (Some(2.0), None)
        );
        assert_eq!(
            parse_price_exalt_with_rates("2× Chaos Orb", 100.0, 4.5),
            (Some(9.0), None)
        );
        assert_eq!(
            parse_price_exalt_with_rates("15× Exalted Orb", 175.0, 3.0),
            (Some(15.0), None)
        );
        assert_eq!(
            parse_price_exalt_with_rates("no price", 175.0, 3.0),
            (None, None)
        );
    }

    #[test]
    fn parses_listing_ages_and_freshness() {
        let (h1, t1) = parse_age_hours("listed 43 minutes ago", "Online");
        assert!(h1.unwrap() < 1.0);
        assert_eq!(t1, "HOT");

        let (h2, t2) = parse_age_hours("listed 12 hours ago", "Online");
        assert_eq!(h2, Some(12.0));
        assert_eq!(t2, "FRESH");

        let (h3, t3) = parse_age_hours("listed last week", "Online");
        assert_eq!(h3, Some(168.0));
        assert_eq!(t3, "STALE");

        let (_, t4) = parse_age_hours("listed 5 hours ago", "Online (AFK)");
        assert_eq!(t4, "AFK");

        let (_, t5) = parse_age_hours("listed 3 days ago", "Instant Buyout");
        assert_eq!(t5, "INSTANT");
    }

    #[test]
    fn bookmarklet_is_pure_ascii_utf8_encoded_and_xss_escaped() {
        let js = build_bookmarklet_js(47621, 125.0);
        assert!(js.contains("http://127.0.0.1:47621"));
        assert!(js.contains(&format!("const BOOKMARKLET_VER={BOOKMARKLET_VER};")));
        assert!(js.contains("const DEFAULT_DIV_RATE=125;"));
        assert!(js.contains("const esc="));
        assert!(
            !js.contains("cloneNode"),
            "must use zero-clone childNodes walker"
        );
        assert!(
            js.contains("MutationObserver"),
            "must support Auto scroll-watch"
        );
        assert!(
            js.contains("normalize_q20"),
            "must support Q20+R normalization"
        );
        assert!(!js.lines().any(|l| l.trim_start().starts_with("//")));
        assert!(!js.contains("__PORT__"));
        assert!(!js.contains("__BOOKMARKLET_VER__"));
        assert!(!js.contains("__DIV_RATE__"));
        let href = percent_encode_bookmarklet(&js);
        assert!(href.starts_with("javascript:"));
        assert!(
            href.is_ascii(),
            "bookmarklet href must be pure ASCII to avoid UTF-8 mojibake"
        );
        assert!(
            href.contains("%E2%9A%A1"),
            "lightning glyph must be UTF-8 percent-encoded"
        );
        assert!(!href.contains('"'));
        assert!(!href.contains('\n'));
        assert!(
            href.len() < 55_000,
            "Bookmarklet href too close to Firefox 64KiB limit: {} bytes",
            href.len()
        );
    }

    #[test]
    fn setup_html_replaces_all_placeholders_and_escapes_xss() {
        let summary = json!({
            "build_name": "Titan <script>alert(1)</script>",
            "ascend_class_name": "Titan",
            "level": 82,
            "sync_status": "ok & fresh"
        });
        let http_state = TradeHttpState::new();
        let html = render_setup_html(&http_state, 47621, 140.0, &summary);
        assert!(!html.contains("__PORT__"));
        assert!(!html.contains("__BUILD__"));
        assert!(!html.contains("__LEVEL__"));
        assert!(!html.contains("__CLASS__"));
        assert!(!html.contains("__HREF__"));
        assert!(!html.contains("__SYNC__"));
        assert!(!html.contains("__BOOKMARKLET_VER__"));
        assert!(!html.contains("__DIV_RATE__"));
        assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
        assert!(html.contains("1 Div = 140 Ex"));
        assert!(html.contains(&format!(">v{BOOKMARKLET_VER}<")));
    }

    #[test]
    fn origin_allowlist_blocks_third_party_sites() {
        assert!(is_allowed_origin("https://www.pathofexile.com", 47621));
        assert!(is_allowed_origin("https://pathofexile.com", 47621));
        assert!(is_allowed_origin("http://127.0.0.1:47621", 47621));
        assert!(is_allowed_origin("http://localhost:47621", 47621));
        assert!(!is_allowed_origin("http://127.0.0.1:9999", 47621));
        assert!(!is_allowed_origin("https://evil.example.com", 47621));
        assert!(!is_allowed_origin(
            "https://www.pathofexile.com.evil.com",
            47621
        ));
    }

    #[test]
    fn host_allowlist_blocks_dns_rebinding() {
        assert!(is_allowed_host("127.0.0.1", 47621));
        assert!(is_allowed_host("127.0.0.1:47621", 47621));
        assert!(is_allowed_host("localhost", 47621));
        assert!(is_allowed_host("LOCALHOST:47621", 47621));
        assert!(is_allowed_host("[::1]", 47621));
        assert!(is_allowed_host("[::1]:47621", 47621));
        assert!(!is_allowed_host("evil.example.com", 47621));
        assert!(!is_allowed_host("evil.example.com:47621", 47621));
        assert!(!is_allowed_host("127.0.0.1.evil.com:47621", 47621));
        assert!(!is_allowed_host("localhost.evil.com:47621", 47621));
        assert!(!is_allowed_host("127.0.0.1:9999", 47621));
        assert!(!is_allowed_host("[::1]:9999", 47621));
        assert!(!is_allowed_host("", 47621));
    }

    #[test]
    fn afk_bis_item_keeps_god_and_s_tier_regardless_of_freshness_ordering() {
        let make_item = |id: &str, score: f64, freshness: &str| RankedTradeItem {
            id: id.to_string(),
            rank: 0,
            tier: TradeTier::Skip,
            score,
            value_score: score,
            name: id.to_string(),
            base: "Ring".to_string(),
            rarity: ItemRarity::Rare,
            slot: "Ring 1".to_string(),
            price_text: "1 Exalted Orb".to_string(),
            price_exalt: Some(1.0),
            seller: "s".to_string(),
            age_text: String::new(),
            age_hours: Some(1.0),
            freshness: freshness.to_string(),
            online_status: "Online".to_string(),
            decision: SlotDecision::Good,
            verdict: SlotVerdict::Upgrade,
            focus_label: "Main".to_string(),
            dps_old: 100.0,
            dps_new: 150.0,
            dps_pct: score,
            ehp_pct: 5.0,
            ehp_inf: false,
            max_hit_pct: 2.0,
            life_diff: 30.0,
            armour_item: 0.0,
            res_summary: String::new(),
            guide_pct: None,
            highlights: Vec::new(),
            blockers: Vec::new(),
            breakage: None,
            skills: Vec::new(),
            base_score_parts: BaseScoreParts {
                ehp_pct: 5.0,
                ehp_inf: false,
                max_hit_pct: 2.0,
                res_bonus: 0.0,
                qol_bonus: 0.0,
                guide_bonus: 0.0,
                fresh_bonus: freshness_bonus(freshness),
                blocker_penalty: 0.0,
                price_exalt: Some(1.0),
                price_raw_divines: None,
                weights: ScoreWeightsSnap {
                    dps: 1.2,
                    ehp: 0.95,
                    max_hit: 0.65,
                },
                unusable: false,
                hard_equip_blocked: false,
                freshness: freshness.to_string(),
                age_hours: Some(1.0),
                main_label: "Main".to_string(),
                main_dps_old: 100.0,
                main_dps_new: 150.0,
                main_dps_pct: score,
                combo_dps_old: 100.0,
                combo_dps_new: 150.0,
                combo_dps_pct: score,
            },
            slot_options: Vec::new(),
            ok: true,
            error: None,
        };
        let mut items = vec![
            make_item("afk_bis", 80.0, "AFK"),
            make_item("hot_mid", 45.0, "HOT"),
            make_item("fresh_low", 10.0, "FRESH"),
        ];
        items.sort_by(|a, b| sort_key(b, "overall").total_cmp(&sort_key(a, "overall")));
        assign_tiers(&mut items, "overall");
        assert_eq!(items[0].id, "afk_bis");
        assert_eq!(
            items[0].tier,
            TradeTier::God,
            "dominant 80-score BiS outlier earns GOD tier"
        );

        // AFK #1 pure-power item pushed past display index 3 by INSTANT fresh_bonus must
        // STILL evaluate at power_idx = 1 and earn GOD tier without comparing against itself!
        let mut pushed_afk = vec![
            make_item("inst_1", 58.0, "INSTANT"),
            make_item("inst_2", 57.5, "INSTANT"),
            make_item("inst_3", 57.2, "INSTANT"),
            make_item("afk_top", 58.5, "AFK"),
            make_item("mid", 20.0, "FRESH"),
        ];
        pushed_afk.sort_by(|a, b| sort_key(b, "overall").total_cmp(&sort_key(a, "overall")));
        assign_tiers(&mut pushed_afk, "overall");
        let afk_entry = pushed_afk.iter().find(|it| it.id == "afk_top").unwrap();
        assert!(
            afk_entry.rank > 3,
            "freshness tiebreak puts AFK item after slightly lower INSTANT items in display order"
        );
        assert_eq!(
            afk_entry.tier,
            TradeTier::God,
            "AFK #1 pure-power item must keep GOD tier even when display rank > 2"
        );

        // Flat / modest upgrade list should top out at S, never spam GOD
        let mut modest = vec![
            make_item("m1", 18.0, "HOT"),
            make_item("m2", 16.0, "FRESH"),
            make_item("m3", 12.0, "RECENT"),
        ];
        modest.sort_by(|a, b| sort_key(b, "overall").total_cmp(&sort_key(a, "overall")));
        assign_tiers(&mut modest, "overall");
        assert_eq!(modest[0].tier, TradeTier::S);
        assert!(modest.iter().all(|it| it.tier != TradeTier::God));
    }

    #[test]
    fn price_parser_handles_leading_dot_eu_comma_shards_transmutes_and_unknowns() {
        assert_eq!(
            parse_price_exalt_with_rates(".5 div", 120.0, 3.0),
            (Some(60.0), Some(0.5))
        );
        assert_eq!(
            parse_price_exalt_with_rates("1,5 div", 100.0, 3.0),
            (Some(150.0), Some(1.5))
        );
        assert_eq!(
            parse_price_exalt_with_rates("1,200 Exalted Orb", 100.0, 3.0),
            (Some(1200.0), None)
        );
        assert_eq!(
            parse_price_exalt_with_rates("1× Mirror Shard", 100.0, 3.0),
            (Some(2500.0), None)
        );
        assert_eq!(
            parse_price_exalt_with_rates("2× Mirror Shards", 100.0, 3.0),
            (Some(5000.0), None)
        );
        assert_eq!(
            parse_price_exalt_with_rates("10 transmutes", 100.0, 3.0),
            (Some(0.5), None)
        );
        assert_eq!(
            parse_price_exalt_with_rates("20 transmute", 100.0, 3.0),
            (Some(1.0), None)
        );
        assert_eq!(
            parse_price_exalt_with_rates("50000 Gold", 100.0, 3.0),
            (None, None)
        );
        assert_eq!(
            parse_price_exalt_with_rates("5 Scroll of Wisdom", 100.0, 3.0),
            (None, None)
        );
        assert_eq!(
            parse_price_exalt_with_rates("100", 100.0, 3.0),
            (None, None)
        );
    }

    #[test]
    fn age_parser_avoids_11_21_31_substring_bug_and_handles_year_offline_instant() {
        let (h11, t11) = parse_age_hours("listed 11 hours ago", "Online");
        assert_eq!(h11, Some(11.0));
        assert_eq!(t11, "FRESH");

        let (h21, _) = parse_age_hours("listed 21 minutes ago", "Online");
        assert!((h21.unwrap() - 21.0 / 60.0).abs() < 1e-6);

        let (h31, t31) = parse_age_hours("listed 31 hours ago", "Online");
        assert_eq!(h31, Some(31.0));
        assert_eq!(t31, "RECENT");

        let (hy, ty) = parse_age_hours("listed 2 years ago", "Online");
        assert_eq!(hy, Some(17520.0));
        assert_eq!(ty, "STALE");

        let (h1y, _) = parse_age_hours("listed a year ago", "Online");
        assert_eq!(h1y, Some(8760.0));

        // Instant Buyout wins over AFK / Offline
        let (_, t_inst_afk) = parse_age_hours("listed 2 days ago", "Instant Buyout (AFK)");
        assert_eq!(t_inst_afk, "INSTANT");

        let (_, t_off) = parse_age_hours("listed 1 hour ago", "Offline");
        assert_eq!(t_off, "OFFLINE");
    }

    #[test]
    fn http_header_validation_and_response_security_hardening() {
        let dl = Instant::now() + Duration::from_secs(5);
        let parse = |raw: &[u8]| {
            let mut r = BufReader::new(raw);
            read_http_headers_from(&mut r, dl, |_, _| {})
        };

        // Duplicate Origin / Content-Type rejected with 400
        let dup_origin =
            b"POST /rank HTTP/1.1\r\nHost: 127.0.0.1:47621\r\nOrigin: https://www.pathofexile.com\r\nOrigin: https://evil.example\r\n\r\n";
        assert_eq!(parse(dup_origin).unwrap_err().0, 400);

        let dup_ct =
            b"POST /rank HTTP/1.1\r\nHost: 127.0.0.1:47621\r\nContent-Type: application/json\r\nContent-Type: text/plain\r\n\r\n";
        assert_eq!(parse(dup_ct).unwrap_err().0, 400);

        // Non-digit Content-Length (+10) rejected with 400
        let plus_cl =
            b"POST /rank HTTP/1.1\r\nHost: 127.0.0.1:47621\r\nContent-Length: +10\r\n\r\n";
        assert_eq!(parse(plus_cl).unwrap_err().0, 400);

        // Colonless header line rejected with 400
        let colonless = b"GET /status HTTP/1.1\r\nHost: 127.0.0.1:47621\r\nBadHeader\r\n\r\n";
        assert_eq!(parse(colonless).unwrap_err().0, 400);

        // Any Transfer-Encoding rejected with 501
        let te_gzip =
            b"POST /rank HTTP/1.1\r\nHost: 127.0.0.1:47621\r\nTransfer-Encoding: gzip\r\n\r\n";
        assert_eq!(parse(te_gzip).unwrap_err().0, 501);

        // Sec-Fetch-Site: cross-site without Origin blocked unless navigate
        let xsite_fetch =
            b"GET /status HTTP/1.1\r\nHost: 127.0.0.1:47621\r\nSec-Fetch-Site: cross-site\r\nSec-Fetch-Mode: no-cors\r\n\r\n";
        assert!(!is_sec_fetch_allowed(&parse(xsite_fetch).unwrap()));

        let xsite_nav =
            b"GET / HTTP/1.1\r\nHost: 127.0.0.1:47621\r\nSec-Fetch-Site: cross-site\r\nSec-Fetch-Mode: navigate\r\n\r\n";
        assert!(is_sec_fetch_allowed(&parse(xsite_nav).unwrap()));

        // 204 omits Content-Length, sets Access-Control-Max-Age: 600, omits Cache-Control: no-store
        // so browsers cache CORS preflight, and keeps all other security headers.
        let mut resp_204 = Vec::new();
        write_http_response_to(
            &mut resp_204,
            204,
            "No Content",
            "text/plain",
            Some("https://www.pathofexile.com"),
            b"",
        );
        let s204 = String::from_utf8(resp_204).unwrap();
        assert!(!s204.contains("Content-Length:"));
        assert!(s204.contains("Access-Control-Max-Age: 600"));
        assert!(!s204.contains("Cache-Control: no-store"));
        assert!(s204.contains("X-Content-Type-Options: nosniff"));
        assert!(s204.contains("X-Frame-Options: DENY"));
        assert!(s204.contains("Content-Security-Policy: frame-ancestors 'none'"));

        // Oversized /inspect body (> 64 KiB) returns 413 BEFORE sending 100 Continue
        let big_req = b"POST /inspect HTTP/1.1\r\nHost: 127.0.0.1:47621\r\nContent-Type: application/json\r\nExpect: 100-continue\r\nContent-Length: 70000\r\n\r\n";
        let mut r_big = BufReader::new(&big_req[..]);
        let h_big = read_http_headers_from(&mut r_big, dl, |_, _| {}).unwrap();
        let mut sent_continue = false;
        let err = read_http_body_from(
            &mut r_big,
            &h_big,
            MAX_INSPECT_BODY_BYTES,
            dl,
            |_| sent_continue = true,
            |_, _| {},
        )
        .unwrap_err();
        assert_eq!(err.0, 413);
        assert!(
            !sent_continue,
            "must not send 100 Continue on oversized body"
        );

        // Valid Expect: 100-continue body sends continue and reads body cleanly
        let ok_req = b"POST /inspect HTTP/1.1\r\nHost: 127.0.0.1:47621\r\nContent-Type: application/json\r\nExpect: 100-continue\r\nContent-Length: 11\r\n\r\n{\"a\":\"bcd\"}";
        let mut r_ok = BufReader::new(&ok_req[..]);
        let h_ok = read_http_headers_from(&mut r_ok, dl, |_, _| {}).unwrap();
        let mut sent_ok_continue = false;
        let body = read_http_body_from(
            &mut r_ok,
            &h_ok,
            MAX_INSPECT_BODY_BYTES,
            dl,
            |_| sent_ok_continue = true,
            |_, _| {},
        )
        .unwrap();
        assert!(sent_ok_continue);
        assert_eq!(body, br#"{"a":"bcd"}"#);

        // EINTR retry in read_bounded_line
        struct EintrOnce<'a> {
            inner: std::io::Cursor<&'a [u8]>,
            fired: bool,
        }
        impl Read for EintrOnce<'_> {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                self.inner.read(buf)
            }
        }
        impl BufRead for EintrOnce<'_> {
            fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
                if !self.fired {
                    self.fired = true;
                    return Err(std::io::Error::new(ErrorKind::Interrupted, "EINTR"));
                }
                self.inner.fill_buf()
            }
            fn consume(&mut self, amt: usize) {
                self.inner.consume(amt);
            }
        }
        let mut eintr = EintrOnce {
            inner: std::io::Cursor::new(b"GET /status HTTP/1.1\r\nHost: 127.0.0.1:47621\r\n\r\n"),
            fired: false,
        };
        let hdr = read_http_headers_from(&mut eintr, dl, |_, _| {}).unwrap();
        assert_eq!(hdr.method, "GET");
        assert_eq!(hdr.path, "/status");
    }

    #[test]
    fn setup_html_single_pass_prevents_placeholder_injection_and_escapes_apostrophe() {
        let summary = json!({
            "build_name": "O'Malley __HREF__ Build",
            "ascend_class_name": "Titan",
            "level": 90,
            "sync_status": "it's synced"
        });
        let http_state = TradeHttpState::new();
        let html = render_setup_html(&http_state, 47621, 140.0, &summary);
        assert!(html.contains("O&#39;Malley __HREF__ Build"));
        assert!(html.contains("it&#39;s synced"));
        // Single-pass ensures `__HREF__` inside build_name was NOT replaced with javascript:...
        assert_eq!(html.matches("javascript:").count(), 1);
    }

    #[test]
    fn scoring_and_tiering_edge_cases() {
        // Line-by-line leech detection excludes "cannot leech" and cross-line false positives
        let (mk, ml, ls) = detect_sustain_mods("+50 to maximum mana\ncannot leech life\n");
        assert!(!mk && !ml && !ls);
        let (mk2, ml2, ls2) = detect_sustain_mods(
            "leech 4% of physical attack damage as mana\n+20 life per enemy killed\n",
        );
        assert!(!mk2 && ml2 && ls2);

        // slot_usable_for_focus excludes "ehp"
        let mut un_ev = SlotEvaluation {
            decision: SlotDecision::Unusable,
            ..Default::default()
        };
        un_ev.deltas.old_dps = 100.0;
        un_ev.deltas.new_dps = 120.0;
        un_ev.deltas.dps_pct = 20.0;
        assert!(!slot_usable_for_focus(&un_ev, Some("ehp")));
        assert!(slot_usable_for_focus(&un_ev, Some("Earthshatter")));

        // Per-client_id generation isolation
        let http_state = TradeHttpState::new();
        let g1 = http_state.next_rank_gen("tab-alpha");
        let g2 = http_state.next_rank_gen("tab-beta");
        assert!(http_state.is_rank_gen_current("tab-alpha", g1));
        assert!(http_state.is_rank_gen_current("tab-beta", g2));
        let g1_next = http_state.next_rank_gen("tab-alpha");
        assert!(!http_state.is_rank_gen_current("tab-alpha", g1));
        assert!(http_state.is_rank_gen_current("tab-alpha", g1_next));
        assert!(http_state.is_rank_gen_current("tab-beta", g2));

        // Tiering: 5+ Div Value/Ex (top_key < 1.0) earns S tier; negative score never earns GOD;
        // all-negative top_key earns neither S nor A.
        let mk_val = |id: &str, score: f64, val: f64, dps_pct: f64| RankedTradeItem {
            id: id.into(),
            rank: 0,
            tier: TradeTier::Skip,
            score,
            value_score: val,
            name: id.into(),
            base: "Ring".into(),
            rarity: ItemRarity::Rare,
            slot: "Ring 1".into(),
            price_text: "5 Divine Orb".into(),
            price_exalt: Some(500.0),
            seller: "s".into(),
            age_text: String::new(),
            age_hours: Some(1.0),
            freshness: "HOT".into(),
            online_status: "Online".into(),
            decision: SlotDecision::Good,
            verdict: SlotVerdict::Upgrade,
            focus_label: "Main".into(),
            dps_old: 100.0,
            dps_new: 100.0 + dps_pct,
            dps_pct,
            ehp_pct: 0.0,
            ehp_inf: false,
            max_hit_pct: 0.0,
            life_diff: 0.0,
            armour_item: 0.0,
            res_summary: String::new(),
            guide_pct: None,
            highlights: Vec::new(),
            blockers: Vec::new(),
            breakage: None,
            skills: Vec::new(),
            base_score_parts: BaseScoreParts {
                ehp_pct: 0.0,
                ehp_inf: false,
                max_hit_pct: 0.0,
                res_bonus: 0.0,
                qol_bonus: 0.0,
                guide_bonus: 0.0,
                fresh_bonus: 4.0,
                blocker_penalty: 0.0,
                price_exalt: Some(500.0),
                price_raw_divines: Some(5.0),
                weights: ScoreWeightsSnap {
                    dps: 1.2,
                    ehp: 0.95,
                    max_hit: 0.65,
                },
                unusable: false,
                hard_equip_blocked: false,
                freshness: "HOT".into(),
                age_hours: Some(1.0),
                main_label: "Main".into(),
                main_dps_old: 100.0,
                main_dps_new: 100.0 + dps_pct,
                main_dps_pct: dps_pct,
                combo_dps_old: 100.0,
                combo_dps_new: 100.0 + dps_pct,
                combo_dps_pct: dps_pct,
            },
            slot_options: Vec::new(),
            ok: true,
            error: None,
        };

        let mut high_div = vec![
            mk_val("d1", 25.0, 0.44, 15.0),
            mk_val("d2", 20.0, 0.35, 12.0),
            mk_val("d3", 8.0, 0.14, 5.0),
            mk_val("unpriced", 40.0, -1000.0, 20.0),
        ];
        assign_tiers(&mut high_div, "value");
        assert_eq!(
            high_div[0].tier,
            TradeTier::S,
            "5+ Div top_key < 1.0 must earn S tier"
        );
        assert_eq!(
            high_div[3].tier,
            TradeTier::Skip,
            "unpriced item excluded in Value/Ex"
        );

        // Negative overall score with huge dps_pct must NEVER earn GOD on dps sort
        let mut neg_score_dps = vec![mk_val("glass", -10.0, -10.0, 45.0)];
        assign_tiers(&mut neg_score_dps, "dps");
        assert_ne!(neg_score_dps[0].tier, TradeTier::God);

        // All negative items must never earn S or A tier
        let mut all_neg = vec![
            mk_val("n1", -1.0, -1.0, -1.0),
            mk_val("n2", -3.0, -3.0, -3.0),
        ];
        assign_tiers(&mut all_neg, "overall");
        assert!(
            all_neg
                .iter()
                .all(|it| !matches!(it.tier, TradeTier::God | TradeTier::S | TradeTier::A))
        );
    }

    #[test]
    fn price_parser_handles_instant_buyout_gold_fee_and_dnd_status() {
        // Gold fee suffix on instant-buyout DOM text must NOT discard the trade currency price!
        assert_eq!(
            parse_price_exalt_with_rates("20× Exalted Orb Fee: 1,500 Gold", 120.0, 3.0),
            (Some(20.0), None)
        );
        assert_eq!(
            parse_price_exalt_with_rates("2× Divine Orb Fee: 4,200 Gold", 120.0, 3.0),
            (Some(240.0), Some(2.0))
        );
        assert_eq!(
            parse_price_exalt_with_rates("5× Chaos Orb Fee: 800 Gold", 120.0, 4.0),
            (Some(20.0), None)
        );
        // Pure Gold prices still return None.
        assert_eq!(
            parse_price_exalt_with_rates("1,500 Gold", 120.0, 3.0),
            (None, None)
        );

        // DND / Do Not Disturb status recognition + Instant Buyout precedence
        let (_, t_dnd) = parse_age_hours("listed 2 hours ago", "DND");
        assert_eq!(t_dnd, "DND");
        let (_, t_dnd_full) = parse_age_hours("listed 2 hours ago", "Online (Do Not Disturb)");
        assert_eq!(t_dnd_full, "DND");
        assert_eq!(freshness_bonus("DND"), -5.0);
        let (_, t_inst_dnd) = parse_age_hours("listed 2 hours ago", "Instant Buyout (DND)");
        assert_eq!(t_inst_dnd, "INSTANT");
    }

    #[test]
    fn bookmarklet_contains_wave3_trade_ranker_parity_fixes() {
        let js = build_bookmarklet_js(47621, 125.0);
        assert!(
            js.contains("isRuneSocket"),
            "must filter jewel sockets out of rune socket count"
        );
        assert!(js.contains("Sanctified"), "must propagate Sanctified state");
        assert!(
            js.contains("Twice Corrupted"),
            "must propagate doubleCorrupted state"
        );
        assert!(
            js.contains("displayMode===3"),
            "must interpolate displayMode===3 properties"
        );
        assert!(
            js.contains("instant_buyout"),
            "must check listing.instant_buyout"
        );
        assert!(js.contains("'DND'"), "must map dnd status to DND");
        assert!(
            js.contains("vueOnline===null||vueOnline===false"),
            "must distinguish explicit vueOnline===false from undefined"
        );
        assert!(
            js.contains("stopAutoWatch()"),
            "must stop Auto observer on network error"
        );
        assert_eq!(BOOKMARKLET_VER, 9);
        assert!(
            js.contains("buildRev"),
            "must track build_rev across batches and Auto deltas"
        );
        assert!(
            js.contains("serverDivRate"),
            "must restore server live rate when clearing 1 Div input"
        );
        assert!(
            js.contains("live_divine_exalt_rate"),
            "must read live_divine_exalt_rate from /rank"
        );
        assert!(
            !js.contains("jewel|abyss"),
            "countDomRuneSockets must include Abyssal sockets to match Vue JSON and Rust"
        );
        // Wave 2 v9 breakage badge parity & hardening checks
        assert!(
            js.contains(".p2r-brk{display:inline-block;vertical-align:middle;"),
            "v9 CSS must use inline-block so text-overflow:ellipsis works"
        );
        assert!(
            js.contains(".p2r-brk.soft"),
            "v9 JS must include soft amber breakage badge CSS"
        );
        assert!(
            js.contains(".p2r-brk.hard"),
            "v9 JS must include hard red breakage badge CSS"
        );
        assert!(
            js.contains("breakageBadgeHtml"),
            "v9 JS must render breakage badges on Trade2 cards"
        );
        assert!(
            js.contains("breakageTooltip"),
            "v9 JS must render breakage fix tooltip"
        );
        assert!(
            js.contains("has_hard_break"),
            "v9 JS must distinguish hard vs soft breakages"
        );
        assert!(
            js.contains("(opt===raw?raw.breakage:opt.breakage)??null"),
            "v9 JS must not leak raw.breakage onto clean alternate slot options"
        );
        assert!(
            !js.contains("opt.breakage??raw.breakage"),
            "legacy multi-slot breakage leak must be removed"
        );
        assert!(
            js.contains("brkBadge=breakageBadgeHtml(it.breakage),brkHtml=brkBadge?"),
            "drawer card must only emit .p2r-hi wrapper when breakageBadgeHtml is non-empty"
        );
        assert!(
            js.contains("Object.assign(Object.create(null)"),
            "EXACT_CLASS_MAP and EXT_CAT_MAP must use null-prototype maps"
        );
        assert!(
            js.contains("Object.hasOwn(FRAME_TYPE_MAP,item.frameType)"),
            "frameType lookup must be guarded with Object.hasOwn"
        );
    }

    #[test]
    fn ranked_trade_item_serializes_breakage_when_present_and_omits_when_none() {
        use crate::types::{
            AutoFixOption, BreakageIssue, BreakageKind, BreakageSeverity, BuildBreakageReport,
        };

        let mut ev = SlotEvaluation {
            slot: "Ring 1".into(),
            decision: SlotDecision::Analyze,
            verdict: SlotVerdict::MixedUp,
            ..Default::default()
        };
        ev.deltas.old_dps = 10_000.0;
        ev.deltas.new_dps = 11_500.0;
        ev.deltas.dps_pct = 15.0;
        ev.breakage = Some(BuildBreakageReport {
            has_hard_break: true,
            summary: "-24 Int, -18% Cold Res · Fix: 2× Glacial Rune (~2 Ex)".into(),
            issues: vec![BreakageIssue {
                kind: BreakageKind::Attr,
                severity: BreakageSeverity::Hard,
                label: "-24 Int".into(),
                detail: "Drops Int to 76/100".into(),
            }],
            fixes: vec![AutoFixOption {
                label: "2× Glacial Rune (+24% Cold Res)".into(),
                estimated_ex: 2.0,
                solves_all: true,
                detail: "Socket 2 resist runes (~2 Ex)".into(),
            }],
        });

        let cmp = ComparisonResult {
            ok: true,
            slots: vec![ev],
            ..Default::default()
        };
        let input = TradeItemInput {
            id: "trade_brk_1".into(),
            name: "Gloom Band".into(),
            base: "Ruby Ring".into(),
            price_text: "10 Exalted Orb".into(),
            seller: "Exile".into(),
            age_text: "listed 5 minutes ago".into(),
            online_status: "Instant Buyout".into(),
            raw_text: String::new(),
        };
        let weights = ScoringWeights::default();
        let ctx = RankContext {
            focus_skill: None,
            sort_by: "overall",
            weights: &weights,
            div_rate: 100.0,
            chaos_rate: 3.0,
        };
        let ranked = score_trade_item(input, "", &cmp, &ctx);
        let serialized = serde_json::to_value(&ranked).unwrap();
        assert_eq!(serialized["breakage"]["has_hard_break"], true);
        assert!(
            serialized["breakage"]["summary"]
                .as_str()
                .unwrap()
                .contains("-24 Int")
        );
        assert_eq!(
            serialized["breakage"]["issues"].as_array().unwrap().len(),
            1
        );
        assert_eq!(serialized["breakage"]["fixes"].as_array().unwrap().len(), 1);

        // Clean item without breakage omits `"breakage"` cleanly
        let clean_cmp = ComparisonResult {
            ok: true,
            slots: vec![SlotEvaluation {
                slot: "Ring 1".into(),
                decision: SlotDecision::Good,
                verdict: SlotVerdict::Upgrade,
                ..Default::default()
            }],
            ..Default::default()
        };
        let clean_in = TradeItemInput {
            id: "trade_clean_1".into(),
            name: "Clean Band".into(),
            base: "Ruby Ring".into(),
            price_text: "5 Exalted Orb".into(),
            seller: "Exile".into(),
            age_text: "listed 5 minutes ago".into(),
            online_status: "Online".into(),
            raw_text: String::new(),
        };
        let clean_ranked = score_trade_item(clean_in, "", &clean_cmp, &ctx);
        let clean_json = serde_json::to_value(&clean_ranked).unwrap();
        assert!(clean_json.get("breakage").is_none());
    }

    #[test]
    fn batch_build_meta_skips_failed_item0_and_build_rev_is_deterministic() {
        let mut build_name = String::new();
        let mut char_class = String::new();
        let mut char_level = 0i64;

        // Item #0 is a parse/unidentified error with ok=false and default level=0.
        let err_item0 = ComparisonResult {
            ok: false,
            build_name: "Titan Shield Wall".to_string(),
            error: Some("Unidentified item".to_string()),
            ..Default::default()
        };
        latch_build_meta_from_comparison(
            &mut build_name,
            &mut char_class,
            &mut char_level,
            &err_item0,
        );
        assert!(
            build_name.is_empty() && char_level == 0,
            "failed item #0 must NOT latch build_name or level=0"
        );

        // Item #1 succeeds with real character info -> latches cleanly.
        let mut ok_item1 = ComparisonResult {
            ok: true,
            build_name: "Titan Shield Wall".to_string(),
            ..Default::default()
        };
        ok_item1.character.level = 92;
        ok_item1.character.class_name = "Warrior".to_string();
        ok_item1.character.ascend_class_name = Some("Titan".to_string());
        latch_build_meta_from_comparison(
            &mut build_name,
            &mut char_class,
            &mut char_level,
            &ok_item1,
        );
        assert_eq!(build_name, "Titan Shield Wall");
        assert_eq!(char_class, "Titan");
        assert_eq!(char_level, 92);

        // Deterministic build_rev changes whenever path, mtime, preset, weights, or guide changes.
        let p1 = PathBuf::from("/tmp/build_a.xml");
        let p2 = PathBuf::from("/tmp/build_b.xml");
        let t1 = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let t2 = UNIX_EPOCH + Duration::from_secs(1_700_000_001);
        let w_bal = ScoringWeights::for_preset("balanced");
        let mut w_custom = w_bal.clone();
        w_custom.dps = 2.5;

        let rev_a = compute_build_rev(
            Some(&p1),
            Some(t1),
            "balanced",
            &w_bal,
            Some("https://pobb.in/abc"),
            Some(1),
        );
        assert_eq!(rev_a.len(), 16);
        assert_eq!(
            rev_a,
            compute_build_rev(
                Some(&p1),
                Some(t1),
                "Balanced",
                &w_bal,
                Some("https://pobb.in/abc"),
                Some(1),
            )
        );
        assert_ne!(
            rev_a,
            compute_build_rev(
                Some(&p2),
                Some(t1),
                "balanced",
                &w_bal,
                Some("https://pobb.in/abc"),
                Some(1)
            )
        );
        assert_ne!(
            rev_a,
            compute_build_rev(
                Some(&p1),
                Some(t2),
                "balanced",
                &w_bal,
                Some("https://pobb.in/abc"),
                Some(1)
            )
        );
        assert_ne!(
            rev_a,
            compute_build_rev(
                Some(&p1),
                Some(t1),
                "dps",
                &w_bal,
                Some("https://pobb.in/abc"),
                Some(1)
            )
        );
        assert_ne!(
            rev_a,
            compute_build_rev(
                Some(&p1),
                Some(t1),
                "balanced",
                &w_custom,
                Some("https://pobb.in/abc"),
                Some(1)
            )
        );
        assert_ne!(
            rev_a,
            compute_build_rev(
                Some(&p1),
                Some(t1),
                "balanced",
                &w_bal,
                Some("https://pobb.in/other"),
                Some(1)
            )
        );
        assert_ne!(
            rev_a,
            compute_build_rev(
                Some(&p1),
                Some(t1),
                "balanced",
                &w_bal,
                Some("https://pobb.in/abc"),
                Some(2)
            )
        );

        // Waystones in Trade Ranker score cleanly instead of returning PARSE ERROR
        let ws_cmp = ComparisonResult {
            ok: true,
            item_meta: crate::types::ItemMeta {
                item_name: "Waystone (Tier 15)".into(),
                base_name: "Waystone (Tier 15)".into(),
                rarity: ItemRarity::Rare,
                ..Default::default()
            },
            waystone: Some(crate::types::WaystoneReport {
                name: "Waystone (Tier 15)".into(),
                tier: 15,
                area_level: 79,
                item_rarity_pct: 80,
                pack_size_pct: 32,
                waystone_drop_pct: 240,
                decision: SlotDecision::Good,
                verdict: crate::types::WaystoneVerdict::SafeToRun,
                summary: "Safe T15 juice".into(),
                mods: Vec::new(),
            }),
            ..Default::default()
        };
        let ws_item = TradeItemInput {
            id: "ws1".into(),
            name: "Waystone (Tier 15)".into(),
            base: "Waystone (Tier 15)".into(),
            price_text: "5 exalted".into(),
            seller: "Exile".into(),
            age_text: "5 minutes ago".into(),
            online_status: "online".into(),
            raw_text: String::new(),
        };
        let w_snap = ScoreWeightsSnap {
            dps: 1.2,
            ehp: 0.95,
            max_hit: 0.65,
        };
        let rctx = RankContext {
            focus_skill: None,
            sort_by: "overall",
            weights: &w_bal,
            div_rate: 100.0,
            chaos_rate: 3.0,
        };
        let ws_ranked = score_waystone_trade_item(
            ws_item,
            &ws_cmp,
            ws_cmp.waystone.as_ref().unwrap(),
            &w_snap,
            &rctx,
        );
        assert!(ws_ranked.ok);
        assert_eq!(ws_ranked.decision, SlotDecision::Good);
        assert_eq!(ws_ranked.verdict, SlotVerdict::SafeToRun);
        assert_eq!(ws_ranked.slot, "Waystone T15");
        assert!(ws_ranked.score > 0.0);
    }

    #[test]
    fn minified_v9_bookmarklet_preserves_asi_roundtrips_and_passes_js_syntax_check() {
        // Statement block closes drop redundant newline & trailing semicolon; object literals keep ASI newline
        let block_min =
            minify_bookmarklet_js("function f() { return 1; }\nfunction g() { return 2; }");
        assert_eq!(block_min, "function f(){return 1}function g(){return 2}");

        let obj_min = minify_bookmarklet_js("const a = { x: 1 }\nconst b = 2;");
        assert_eq!(obj_min, "const a={x:1}\nconst b=2;");

        let js = build_bookmarklet_js(47621, 125.0);
        let href = percent_encode_bookmarklet(&js);
        assert!(
            href.len() < 55_000,
            "v9 href len {} must stay < 55000",
            href.len()
        );

        // Round-trip percent-decode must match `js` bit-for-bit
        let encoded_body = href.strip_prefix("javascript:").unwrap();
        let bytes = encoded_body.as_bytes();
        let mut decoded = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%'
                && i + 2 < bytes.len()
                && let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
                && let Ok(v) = u8::from_str_radix(hex, 16)
            {
                decoded.push(v);
                i += 3;
                continue;
            }
            decoded.push(bytes[i]);
            i += 1;
        }
        assert_eq!(String::from_utf8(decoded).unwrap(), js);

        // If `node` is installed locally, verify exact minified JS parses with zero syntax errors
        if let Ok(mut child) = std::process::Command::new("node")
            .arg("--check")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
        {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(js.as_bytes());
            }
            let output = child.wait_with_output().unwrap();
            assert!(
                output.status.success(),
                "node --check failed on minified v9 bookmarklet JS: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }

    #[test]
    fn http_response_coalesces_into_single_write_and_bookmarklet_href_is_cached() {
        struct CountingWriter {
            writes: usize,
            buf: Vec<u8>,
        }
        impl Write for CountingWriter {
            fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
                self.writes += 1;
                self.buf.extend_from_slice(data);
                Ok(data.len())
            }
            fn write_vectored(&mut self, bufs: &[IoSlice<'_>]) -> std::io::Result<usize> {
                self.writes += 1;
                let mut total = 0usize;
                for b in bufs {
                    self.buf.extend_from_slice(b);
                    total += b.len();
                }
                Ok(total)
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let mut w = CountingWriter {
            writes: 0,
            buf: Vec::new(),
        };
        write_http_response_to(
            &mut w,
            200,
            "OK",
            "application/json",
            Some("https://www.pathofexile.com"),
            br#"{"ok":true}"#,
        );
        assert_eq!(
            w.writes, 1,
            "header + body must be coalesced into a single vectored write to prevent Nagle delays"
        );
        let out = String::from_utf8(w.buf).unwrap();
        assert!(out.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(out.ends_with(r#"{"ok":true}"#));

        // Bookmarklet href cache returns identical Arc for same (port, div_rate) and updates on change
        let http_state = TradeHttpState::new();
        let h1 = http_state.cached_bookmarklet_href_escaped(47621, 150.0);
        let h2 = http_state.cached_bookmarklet_href_escaped(47621, 150.0);
        assert!(Arc::ptr_eq(&h1, &h2));
        let h3 = http_state.cached_bookmarklet_href_escaped(47621, 200.0);
        assert!(!Arc::ptr_eq(&h1, &h3));
        assert!(h3.starts_with("javascript:"));
    }

    #[test]
    fn waystone_qol_bonus_does_not_double_subtract_blocker_penalty() {
        let ws_cmp = ComparisonResult {
            ok: true,
            item_meta: crate::types::ItemMeta {
                item_name: "Waystone (Tier 15)".into(),
                base_name: "Waystone (Tier 15)".into(),
                rarity: ItemRarity::Rare,
                ..Default::default()
            },
            waystone: Some(crate::types::WaystoneReport {
                name: "Waystone (Tier 15)".into(),
                tier: 15,
                area_level: 79,
                item_rarity_pct: 100,
                pack_size_pct: 40,
                waystone_drop_pct: 200,
                decision: SlotDecision::Analyze,
                verdict: crate::types::WaystoneVerdict::Caution,
                summary: "2 warning mods".into(),
                mods: vec![
                    crate::types::WaystoneModRisk {
                        text: "Monsters deal 30% extra Fire Damage".into(),
                        severity: WaystoneSeverity::Warn,
                        reason: "High elemental burst".into(),
                    },
                    crate::types::WaystoneModRisk {
                        text: "Players have -12% to all Maximum Resistances".into(),
                        severity: WaystoneSeverity::Warn,
                        reason: "Max res reduction".into(),
                    },
                ],
            }),
            ..Default::default()
        };
        let ws_item = TradeItemInput {
            id: "ws_warn".into(),
            name: "Waystone (Tier 15)".into(),
            base: "Waystone (Tier 15)".into(),
            price_text: "5 exalted".into(),
            seller: "Exile".into(),
            age_text: "5 minutes ago".into(),
            online_status: "online".into(),
            raw_text: String::new(),
        };
        let w_bal = ScoringWeights::for_preset("balanced");
        let w_snap = ScoreWeightsSnap {
            dps: 1.2,
            ehp: 0.95,
            max_hit: 0.65,
        };
        let rctx = RankContext {
            focus_skill: None,
            sort_by: "overall",
            weights: &w_bal,
            div_rate: 100.0,
            chaos_rate: 3.0,
        };
        let ranked = score_waystone_trade_item(
            ws_item,
            &ws_cmp,
            ws_cmp.waystone.as_ref().unwrap(),
            &w_snap,
            &rctx,
        );
        // 2 Warn mods -> blocker_penalty = 12.0; pre_penalty_juice = 100*0.2 + 40*0.55 + 200*0.08 + 15*1.2 = 76.0
        assert!((ranked.base_score_parts.blocker_penalty - 12.0).abs() < 1e-6);
        assert!((ranked.base_score_parts.qol_bonus - 76.0).abs() < 1e-6);
        // Client-side JS computes qol_bonus - blocker_penalty == score (no double subtraction!)
        let recomputed =
            round1(ranked.base_score_parts.qol_bonus - ranked.base_score_parts.blocker_penalty);
        assert!(
            (recomputed - ranked.score).abs() < 1e-6,
            "qol_bonus ({}) - blocker_penalty ({}) = {} must equal score ({})",
            ranked.base_score_parts.qol_bonus,
            ranked.base_score_parts.blocker_penalty,
            recomputed,
            ranked.score
        );
    }
}
