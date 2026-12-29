mod bookmarklet;
mod http_proto;
mod parsers;
mod ranking;
mod scoring;
mod server;
#[cfg(test)]
mod tests;

#[cfg(test)]
pub use parsers::parse_age_hours;
pub use parsers::parse_price_exalt_with_rates;
pub use ranking::TradeTier;
pub(crate) use server::spawn_trade_http_server;

use crate::config::AppConfig;
use crate::price::PriceService;
use crate::runtime::{PermitCounter, PermitGuard};
use bookmarklet::{
    CachedBookmarkletHref, build_bookmarklet_js, format_div_rate, html_escape,
    percent_encode_bookmarklet,
};
use std::collections::HashMap;
use std::env;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const DEFAULT_TRADE_HTTP_PORT: u16 = 47621;
pub const DEFAULT_DIVINE_EXALT_RATE: f64 = 100.0;
pub const DEFAULT_CHAOS_EXALT_RATE: f64 = 3.0;
pub const BOOKMARKLET_VER: u32 = 9;

const MAX_CONCURRENT_CONNS: usize = 16;
const MAX_RANK_CLIENTS: usize = 64;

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
