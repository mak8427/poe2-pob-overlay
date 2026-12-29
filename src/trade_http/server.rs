use super::bookmarklet::render_setup_html;
use super::http_proto::{
    HttpHeaders, is_allowed_host, is_allowed_origin, is_json_content_type, is_sec_fetch_allowed,
    read_http_body, read_http_headers, write_http_response,
};
use super::ranking::{RankRequest, RankResponse, handle_rank_batch};
use super::{
    MAX_CONCURRENT_CONNS, TradeHttpState, resolve_chaos_exalt_rate, resolve_divine_exalt_rate,
    resolve_live_or_fallback_rates,
};
use crate::daemon::sync_shared_economy_into;
use crate::pob::{PobEngine, is_poe_item};
use crate::price::PriceService;
use crate::runtime::{DaemonRuntime, LazyWorkerPool};
use crate::{
    PriceDispatcher, UiEvent, attach_sell_policy, default_price_options,
    reload_config_and_notify_ui, resolve_active_league_no_reload, resolve_league_with_hint,
    spawn_background_guide_fetch,
};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::io::{BufReader, ErrorKind};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const MAX_RANK_BODY_BYTES: usize = 2 * 1024 * 1024;
pub(super) const MAX_INSPECT_BODY_BYTES: usize = 64 * 1024;
const REQUEST_DEADLINE_SECS: u64 = 10;

#[derive(Debug, Deserialize)]
struct InspectRequest {
    #[serde(default)]
    raw_text: String,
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

fn write_json_error(
    stream: &mut TcpStream,
    status: u16,
    reason: &'static str,
    allowed_origin: Option<&str>,
    msg: &str,
) {
    let body = serde_json::to_vec(&json!({ "ok": false, "error": msg })).unwrap_or_default();
    write_http_response(
        stream,
        status,
        reason,
        "application/json",
        allowed_origin,
        &body,
    );
}

fn validate_request_security<'a>(
    stream: &mut TcpStream,
    hdrs: &'a HttpHeaders,
    port: u16,
) -> Option<Option<&'a str>> {
    // Enforce strict Host allowlist (blocks DNS rebinding attacks against localhost)
    match hdrs.host.as_deref() {
        Some(h) if is_allowed_host(h, port) => {}
        _ => {
            write_http_response(
                stream,
                403,
                "Forbidden",
                "application/json",
                None,
                br#"{"ok":false,"error":"host not allowed"}"#,
            );
            return None;
        }
    }

    // Enforce strict Origin allowlist when Origin header is present (blocks random websites from CSRF/exfil)
    let allowed_origin = match hdrs.origin.as_deref() {
        Some(o) if is_allowed_origin(o, port) => Some(o),
        Some(_) => {
            write_http_response(
                stream,
                403,
                "Forbidden",
                "application/json",
                None,
                br#"{"ok":false,"error":"origin not allowed"}"#,
            );
            return None;
        }
        None => None,
    };

    // Block cross-site no-Origin subresource/form/fetch requests (allow top-level browser navigations)
    if !is_sec_fetch_allowed(hdrs) {
        write_http_response(
            stream,
            403,
            "Forbidden",
            "application/json",
            None,
            br#"{"ok":false,"error":"cross-site request blocked"}"#,
        );
        return None;
    }

    Some(allowed_origin)
}

fn read_json_request_body<T: DeserializeOwned>(
    reader: &mut BufReader<TcpStream>,
    hdrs: &HttpHeaders,
    max_bytes: usize,
    deadline: Instant,
    allowed_origin: Option<&str>,
) -> Option<T> {
    if !is_json_content_type(hdrs.content_type.as_deref()) {
        write_http_response(
            reader.get_mut(),
            415,
            "Unsupported Media Type",
            "application/json",
            allowed_origin,
            br#"{"ok":false,"error":"Content-Type must be application/json"}"#,
        );
        return None;
    }
    let body = match read_http_body(reader, hdrs, max_bytes, deadline) {
        Ok(b) => b,
        Err((status, reason, msg)) => {
            write_json_error(reader.get_mut(), status, reason, allowed_origin, msg);
            return None;
        }
    };
    match serde_json::from_slice(&body) {
        Ok(parsed) => Some(parsed),
        Err(e) => {
            write_json_error(
                reader.get_mut(),
                400,
                "Bad Request",
                allowed_origin,
                &format!("Invalid JSON body: {e}"),
            );
            None
        }
    }
}

fn load_trade_summary_with_rates(
    engine: &Arc<Mutex<PobEngine>>,
    price_svc: &Arc<PriceService>,
    rt: &DaemonRuntime,
) -> (Value, String, f64, f64) {
    let (summary, div_fb, chaos_fb, league, pending_guide) = {
        let mut eng = rt.lock_engine_foreground(engine);
        reload_config_and_notify_ui(&mut eng, Some(price_svc.as_ref()), rt);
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
        resolve_live_or_fallback_rates(div_fb, chaos_fb, price_svc, &effective_league);
    (summary, effective_league, div_rate, chaos_rate)
}

fn handle_get_setup(
    stream: &mut TcpStream,
    engine: &Arc<Mutex<PobEngine>>,
    price_svc: &Arc<PriceService>,
    http_state: &TradeHttpState,
    rt: &DaemonRuntime,
    port: u16,
    allowed_origin: Option<&str>,
) {
    let (summary, _, div_rate, _) = load_trade_summary_with_rates(engine, price_svc, rt);
    let html = render_setup_html(http_state, port, div_rate, &summary);
    write_http_response(
        stream,
        200,
        "OK",
        "text/html; charset=utf-8",
        allowed_origin,
        html.as_bytes(),
    );
}

fn handle_get_status(
    stream: &mut TcpStream,
    engine: &Arc<Mutex<PobEngine>>,
    price_svc: &Arc<PriceService>,
    rt: &DaemonRuntime,
    allowed_origin: Option<&str>,
) {
    let (mut summary, effective_league, div_rate, chaos_rate) =
        load_trade_summary_with_rates(engine, price_svc, rt);
    if let Some(obj) = summary.as_object_mut() {
        obj.insert("league".to_string(), json!(effective_league));
        obj.insert("divine_exalt_rate".to_string(), json!(div_rate));
        obj.insert("chaos_exalt_rate".to_string(), json!(chaos_rate));
    }
    let bytes = serde_json::to_vec(&summary).unwrap_or_default();
    write_http_response(
        stream,
        200,
        "OK",
        "application/json",
        allowed_origin,
        &bytes,
    );
}

#[allow(clippy::too_many_arguments)]
fn handle_post_rank(
    reader: &mut BufReader<TcpStream>,
    hdrs: &HttpHeaders,
    deadline: Instant,
    engine: &Arc<Mutex<PobEngine>>,
    price_svc: &Arc<PriceService>,
    http_state: &TradeHttpState,
    rt: &DaemonRuntime,
    allowed_origin: Option<&str>,
) {
    let Some(parsed) = read_json_request_body::<RankRequest>(
        reader,
        hdrs,
        MAX_RANK_BODY_BYTES,
        deadline,
        allowed_origin,
    ) else {
        return;
    };
    let resp = handle_rank_batch(engine, price_svc, http_state, rt, parsed);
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

#[allow(clippy::too_many_arguments)]
fn handle_post_inspect(
    reader: &mut BufReader<TcpStream>,
    hdrs: &HttpHeaders,
    deadline: Instant,
    engine: &Arc<Mutex<PobEngine>>,
    price_svc: &Arc<PriceService>,
    price_dispatcher: &PriceDispatcher,
    rt: &DaemonRuntime,
    allowed_origin: Option<&str>,
) {
    let Some(parsed) = read_json_request_body::<InspectRequest>(
        reader,
        hdrs,
        MAX_INSPECT_BODY_BYTES,
        deadline,
        allowed_origin,
    ) else {
        return;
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
        let mut eng = rt.lock_engine_foreground(engine);
        reload_config_and_notify_ui(&mut eng, Some(price_svc.as_ref()), rt);
        let pre_league = resolve_league_with_hint(&eng.config.price, eng.cached_character_league());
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
        attach_sell_policy(&mut res, price_svc, &price_cfg, &league);
        if let Some(est) = price_svc.try_instant_economy_price(&parsed.raw_text, &league) {
            res.price = Some(est);
        } else if res.waystone.is_none() {
            let opts = default_price_options(&price_cfg);
            if let Some(cached) = price_svc.try_cached_live_price(&parsed.raw_text, &league, &opts)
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
                write_json_error(reader.get_mut(), status, reason, None, msg);
            }
            return;
        }
    };

    let Some(allowed_origin) = validate_request_security(reader.get_mut(), &hdrs, port) else {
        return;
    };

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
            handle_get_setup(
                reader.get_mut(),
                &engine,
                &price_svc,
                &http_state,
                &rt,
                port,
                allowed_origin,
            );
        }
        ("GET", "/status") => {
            handle_get_status(reader.get_mut(), &engine, &price_svc, &rt, allowed_origin);
        }
        ("POST", "/rank") => {
            handle_post_rank(
                &mut reader,
                &hdrs,
                deadline,
                &engine,
                &price_svc,
                &http_state,
                &rt,
                allowed_origin,
            );
        }
        ("POST", "/inspect") => {
            handle_post_inspect(
                &mut reader,
                &hdrs,
                deadline,
                &engine,
                &price_svc,
                &price_dispatcher,
                &rt,
                allowed_origin,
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
