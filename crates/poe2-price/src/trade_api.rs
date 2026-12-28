use std::fmt;

mod filters;
mod http;
mod listings;
mod query;
mod rate_limit;
mod stats_index;
mod stats_map;
#[cfg(test)]
mod tests;

pub use filters::build_default_filters;
pub(crate) use http::fetch_live_comps_with_prefilters;
pub use http::{LiveTradeComps, TradeSearchContext, fetch_live_comps, fetch_or_load_trade_stats};
pub(crate) use listings::sha256_digest;
pub use listings::{parse_iso8601_utc_epoch, parse_trade_listing, sha256_hex};
pub use poe2_core::item_text::strip_bracket_markup;
pub use query::{
    build_trade_economy_item_url, build_trade_item_search_url, build_trade_listing_web_url,
    build_trade_query, build_trade_query_web_url, build_trade_web_url,
};
pub use rate_limit::TradeRateLimiter;
pub use stats_index::{TradeStatsIndex, load_cached_trade_stats, normalize_mod_template};
pub(crate) use stats_index::{
    load_cached_trade_stats_with_age, trade_stats_cache_age, validate_live_trade_target,
};

pub(crate) const STATS_CACHE_TTL_SECS: u64 = 24 * 3600;

const TRADE_UA: &str = concat!(
    "poe2-pob-overlay/",
    env!("CARGO_PKG_VERSION"),
    " (https://github.com/mak8427/poe2-pob-overlay)"
);
const TRADE_API_BASE: &str = "https://www.pathofexile.com/api/trade2";
const TRADE_WEB_BASE: &str = "https://www.pathofexile.com/trade2/search/poe2";

/// Structured error type for GGG Trade2 live search, rate-limiting, and fetch operations.
#[derive(Debug)]
pub enum TradeApiError {
    Cancelled,
    RateLimited {
        retry_after_secs: u64,
    },
    UnsupportedTarget {
        label: String,
    },
    MissingTargetIdentity,
    Transport(std::io::Error),
    CurlFailed {
        stderr: String,
    },
    MalformedHttpResponse(&'static str),
    HttpStatus {
        status: u16,
        message: Option<String>,
    },
    Json(serde_json::Error),
    InvalidQueryId,
}

impl TradeApiError {
    pub fn is_cancelled(&self) -> bool {
        matches!(self, Self::Cancelled)
    }
}

impl fmt::Display for TradeApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => f.write_str("GGG Trade request cancelled"),
            Self::RateLimited { retry_after_secs } => write!(
                f,
                "GGG Trade rate-limited (retry in {retry_after_secs}s, or use Open on Trade)"
            ),
            Self::UnsupportedTarget { label } => write!(
                f,
                "Live Trade comp search is not supported for \"{label}\" (not listed on poe.ninja). Use Open on Trade."
            ),
            Self::MissingTargetIdentity => f.write_str(
                "Cannot run live Trade search without an item name or base type. Use Open on Trade.",
            ),
            Self::Transport(source) => write!(f, "Trade API request failed: {source}"),
            Self::CurlFailed { stderr } => write!(f, "GGG Trade request failed: {stderr}"),
            Self::MalformedHttpResponse(detail) => f.write_str(detail),
            Self::HttpStatus {
                status,
                message: Some(msg),
            } => write!(
                f,
                "GGG Trade search failed (HTTP {status}: {msg}). Try Open on Trade."
            ),
            Self::HttpStatus {
                status,
                message: None,
            } => write!(
                f,
                "GGG Trade search failed (HTTP {status}). Try Open on Trade."
            ),
            Self::Json(source) => write!(f, "Unexpected response from GGG Trade search: {source}"),
            Self::InvalidQueryId => f.write_str(
                "GGG Trade returned an unrecognized search query ID. Try Open on Trade.",
            ),
        }
    }
}

impl std::error::Error for TradeApiError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Transport(source) => Some(source),
            Self::Json(source) => Some(source),
            Self::Cancelled
            | Self::RateLimited { .. }
            | Self::UnsupportedTarget { .. }
            | Self::MissingTargetIdentity
            | Self::CurlFailed { .. }
            | Self::MalformedHttpResponse(_)
            | Self::HttpStatus { .. }
            | Self::InvalidQueryId => None,
        }
    }
}

impl From<std::io::Error> for TradeApiError {
    fn from(source: std::io::Error) -> Self {
        Self::Transport(source)
    }
}

impl From<serde_json::Error> for TradeApiError {
    fn from(source: serde_json::Error) -> Self {
        Self::Json(source)
    }
}
