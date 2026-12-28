#![allow(dead_code)]
//! Endgame Mapping Suite for Path of Exile 2.
//!
//! - [`regex`]: Build-aware `<= 250`-byte PoE 2 Stash & Vendor regex compiler.
//! - [`session`]: Zero-API incremental `Client.txt` map timer & session Div/hr tracker.
//! - [`tablet`]: Precursor Tablet & Trial of the Sekhemas Relic scanner.

pub mod regex;
pub mod session;
pub mod tablet;

pub use regex::{
    BuildRegexContext, CompiledRegex, DefenseProfile, MAX_POE2_REGEX_LEN, RegexCategory,
    RegexCompileRequest, RegexMode, RegexRule, compile_regex, default_selection_for_build,
    find_rule, matches_poe2_search_query, rules_for_mode, sanitize_literal_fragment,
    validate_poe2_regex_fragment,
};
pub use session::{
    ActiveMapRun, ClientLogEvent, CompletedMapRun, DROP_DEDUP_WINDOW_SECS, MAX_COMPLETED_MAPS,
    MAX_NOTABLE_DROPS, MIN_COMPLETED_MAP_SECS, MapSessionError, MapSessionSnapshot,
    PORTAL_RESUME_WINDOW_SECS, STALE_ACTIVE_MAP_SECS, STALE_LIVE_TIMER_SECS, SessionLootEntry,
    SessionTracker, ZoneKind, classify_zone, parse_client_log_line, parse_poe_log_timestamp,
};
pub use tablet::{
    RelicShape, TabletMechanic, TabletRelicKind, TabletRelicModScore, TabletRelicReport,
    TabletTier, TabletVerdict, evaluate_tablet_or_relic, is_tablet_or_relic,
};
