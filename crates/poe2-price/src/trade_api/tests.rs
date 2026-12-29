use super::filters::is_ignored_cleaned_mod;
use super::http::{
    HttpResponse, InFlightGuard, execute_search_with_relaxation, parse_curl_http_response,
    parse_curl_http_response_owned, select_stratified_batches, validate_trade_search_query_id,
};
use super::listings::{TradeFetchResponseDto, parse_trade_fetch_body_into_in_league};
use super::query::{
    build_step2_filters, is_valid_trade_listing_id, is_valid_trade_query_id, relax_single_min_value,
};
use super::rate_limit::RateScope;
use super::stats_index::{clean_mod_line_cow, strip_local_suffix};
use super::*;
use crate::estimator::{ItemFeatures, MarketListing};
use poe2_core::affix::is_property_line;
use poe2_core::item_text::{parse_item_header, strip_ascii_suffix_ci};
use poe2_core::types::{ItemHeader, PriceFilterSpec, PriceQueryOptions};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

fn extract_clipboard_mod_lines(raw_text: &str, hdr: &ItemHeader) -> Vec<String> {
    let mut lines = Vec::new();
    let mut clean_buf = String::with_capacity(96);
    let mut seen_first_non_empty = false;
    for sec_str in raw_text.split("--------") {
        let mut sec_has_line = false;
        for raw_l in sec_str.lines() {
            let l = raw_l.trim();
            if l.is_empty() {
                continue;
            }
            if !seen_first_non_empty {
                sec_has_line = true;
                break;
            }
            if l.starts_with('{') || (l.starts_with('(') && l.ends_with(')')) {
                continue;
            }
            if is_property_line(l) || l == hdr.name || l == hdr.base {
                continue;
            }
            if strip_ascii_suffix_ci(l, "(implicit)").is_some()
                || strip_ascii_suffix_ci(l, "(rune)").is_some()
                || strip_ascii_suffix_ci(l, "(enchant)").is_some()
            {
                continue;
            }
            let cleaned = clean_mod_line_cow(l, &mut clean_buf);
            if !cleaned.is_empty() && !is_ignored_cleaned_mod(cleaned) {
                lines.push(cleaned.to_string());
            }
        }
        if !seen_first_non_empty && sec_has_line {
            seen_first_non_empty = true;
        }
    }
    lines
}

fn parse_trade_search_response(val: &Value) -> (String, Vec<String>, u64) {
    let query_id = val
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| is_valid_trade_query_id(s))
        .unwrap_or("")
        .to_string();
    let ids: Vec<String> = val
        .get("result")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .filter(|s| is_valid_trade_listing_id(s))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let total_matches = val
        .get("total")
        .and_then(Value::as_u64)
        .unwrap_or(ids.len() as u64);
    (query_id, ids, total_matches)
}

fn parse_trade_fetch_body_into(
    body: &str,
    fallback_category: &str,
    rates_in_ex: &HashMap<String, f64>,
    divine_ex: f64,
    now_epoch_secs: i64,
    out: &mut Vec<MarketListing>,
) {
    parse_trade_fetch_body_into_in_league(
        body,
        fallback_category,
        rates_in_ex,
        divine_ex,
        now_epoch_secs,
        None,
        out,
    );
}
#[test]
fn sha256_matches_fips_test_vector() {
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
}

#[test]
fn iso8601_utc_parsing_is_exact() {
    assert_eq!(parse_iso8601_utc_epoch("1970-01-01T00:00:00Z"), Some(0));
    assert_eq!(
        parse_iso8601_utc_epoch("1970-01-02T01:02:03Z"),
        Some(90_123)
    );
    assert_eq!(
        parse_iso8601_utc_epoch("2026-12-22T12:00:00.500Z"),
        parse_iso8601_utc_epoch("2026-12-22T12:00:00Z")
    );
    assert_eq!(
        parse_iso8601_utc_epoch("2026-12-22T14:00:00+02:00"),
        parse_iso8601_utc_epoch("2026-12-22T12:00:00Z")
    );
}

#[test]
fn stats_index_normalizes_and_maps_mods() {
    let sample = json!({
        "result": [
            {
                "id": "explicit",
                "entries": [
                    { "id": "explicit.stat_3299347043", "text": "+# to maximum [Life|Life]" },
                    { "id": "explicit.stat_2250533757", "text": "#% increased Movement Speed" }
                ]
            },
            {
                "id": "pseudo",
                "entries": [
                    { "id": "pseudo.pseudo_total_life", "text": "+# total maximum Life" },
                    { "id": "pseudo.pseudo_total_elemental_resistance", "text": "+#% total Elemental Resistance" }
                ]
            }
        ]
    });
    let idx = TradeStatsIndex::from_stats_json(&sample).expect("parse stats json");
    let (id, _) = idx
        .lookup_mod("+92(85-95) to maximum Life (implicit)")
        .expect("lookup life mod");
    assert_eq!(id, "explicit.stat_3299347043");
    assert_eq!(
        idx.pseudo_ele_res(),
        Some("pseudo.pseudo_total_elemental_resistance")
    );
}

#[test]
fn query_builder_never_uses_weight_and_always_collapses() {
    let clip = "\
Item Class: Boots
Rarity: Rare
Storm Stride
Expert Silk Slippers
--------
Energy Shield: 140 (augmented)
--------
Item Level: 82
--------
30% increased Movement Speed
+92 to maximum Life
+35% to Fire Resistance
+40% to Cold Resistance
+20% to Chaos Resistance
+24 to Intelligence
";
    let hdr = parse_item_header(clip);
    let feat = ItemFeatures::from_clipboard(clip);
    let idx = TradeStatsIndex::builtin_fallback();
    let opts = PriceQueryOptions {
        same_base: true,
        instant_only: false,
        match_corrupted: false,
        min_roll_ratio: 0.75,
        custom_filters: None,
    };
    let filters = build_default_filters(clip, &hdr, &feat, &idx, &opts);
    let q0 = build_trade_query(&hdr, &feat, &filters, &opts, 0);
    let q0_str = q0.to_string();

    assert!(
        !q0_str.contains("\"weight\""),
        "must NEVER emit weight group"
    );
    assert_eq!(q0["query"]["status"]["option"], "available");
    assert_eq!(
        q0["query"]["filters"]["trade_filters"]["filters"]["collapse"]["option"],
        "true"
    );
    assert_eq!(q0["query"]["type"], "Expert Silk Slippers");

    // Relax step 1 drops same_base and loosens COUNT K
    let q1 = build_trade_query(&hdr, &feat, &filters, &opts, 1);
    assert!(q1["query"].get("type").is_none());

    // instant_only switches status to securable
    let opts_inst = PriceQueryOptions {
        instant_only: true,
        ..opts
    };
    let q_inst = build_trade_query(&hdr, &feat, &filters, &opts_inst, 0);
    assert_eq!(q_inst["query"]["status"]["option"], "securable");
}

#[test]
fn rate_limiter_enforces_spare_buffer_and_429_cooldown() {
    let mut lim = TradeRateLimiter::default();
    let t0 = Instant::now();
    assert!(lim.check_allowed_at("search", t0).is_ok());

    // Server reports 3/5 hits used in 10s window -> only 2 spare left -> safe cap reached!
    lim.update_from_headers_at(
        "search",
        200,
        &[
            (
                "X-Rate-Limit-Ip".to_string(),
                "5:10:60,15:60:120".to_string(),
            ),
            (
                "X-Rate-Limit-Ip-State".to_string(),
                "3:10:0,3:60:0".to_string(),
            ),
        ],
        t0,
    );
    let err = lim.check_allowed_at("search", t0).unwrap_err();
    assert!(matches!(err, TradeApiError::RateLimited { .. }));
    assert!(err.to_string().contains("rate-limited"));

    // HTTP 429 with Retry-After sets cooldown on fetch bucket
    lim.update_from_headers_at(
        "fetch",
        429,
        &[("retry-after".to_string(), "12".to_string())],
        t0,
    );
    let err_429 = lim.check_allowed_at("fetch", t0).unwrap_err();
    assert!(matches!(err_429, TradeApiError::RateLimited { .. }));
    assert!(err_429.to_string().contains("retry in"));
    assert!(
        lim.check_allowed_at("fetch", t0 + Duration::from_secs(14))
            .is_ok()
    );
}

#[test]
fn parses_curl_headers_across_100_continue_and_listing_json() {
    let raw = b"HTTP/1.1 100 Continue\r\n\r\nHTTP/2 200 \r\nx-rate-limit-ip: 5:10:60\r\ncontent-type: application/json\r\n\r\n{\"ok\":true}";
    let resp = parse_curl_http_response(raw).expect("parse http response");
    assert_eq!(resp.status, 200);
    assert_eq!(resp.body, "{\"ok\":true}");
    assert!(
        resp.headers
            .iter()
            .any(|(k, v)| k.eq_ignore_ascii_case("x-rate-limit-ip") && v == "5:10:60")
    );

    let entry = json!({
        "listing": {
            "indexed": "2026-12-22T10:00:00Z",
            "fee": 4500,
            "price": { "amount": 1.5, "currency": "divine", "type": "~b/o" },
            "account": {
                "name": "ExileTrader#1234",
                "online": { "league": "Standard", "status": "afk" }
            }
        },
        "item": {
            "baseType": "Expert Silk Slippers",
            "ilvl": 82,
            "frameType": 2,
            "explicitMods": ["30% increased Movement Speed", "+90 to maximum Life"]
        }
    });
    let now_ep = parse_iso8601_utc_epoch("2026-12-22T12:00:00Z").unwrap();
    let mut rates = HashMap::new();
    rates.insert("divine".to_string(), 200.0);
    let parsed = parse_trade_listing(&entry, "armour.boots", &rates, 200.0, now_ep)
        .expect("parse trade listing");
    assert!((parsed.price_ex - 300.0).abs() < 1e-6);
    assert_eq!(parsed.price_display, "1.5 Div");
    assert!(parsed.is_instant);
    assert!(parsed.is_online);
    assert!(parsed.is_afk);
    assert!((parsed.age_hours - 2.0).abs() < 1e-6);
    assert_eq!(parsed.seller_hash.len(), 16);

    // Low-tier currency fallback (e.g. transmute/aug) parses cleanly even without poe.ninja map
    let empty_rates = HashMap::new();
    let transmute_entry = json!({
        "listing": {
            "indexed": "2026-12-22T11:00:00Z",
            "fee": 4259,
            "price": { "amount": 1, "currency": "transmute", "type": "~b/o" },
            "account": { "name": "Leveler#1", "online": { "league": "Standard" } }
        },
        "item": {
            "baseType": "Barricade Tower Shield",
            "ilvl": 32,
            "frameType": 2,
            "explicitMods": ["+12% to Cold Resistance"]
        }
    });
    let parsed_t = parse_trade_listing(
        &transmute_entry,
        "armour.shield",
        &empty_rates,
        100.0,
        now_ep,
    )
    .expect("transmute listing must parse even without poe.ninja rates");
    assert!(parsed_t.price_ex > 0.0 && parsed_t.price_ex.is_finite());
    assert_eq!(parsed_t.price_display, "1 Transmute");
    assert!(parsed_t.is_instant);
}

#[test]
fn stratified_batches_cover_contiguous_top_20() {
    let ids: Vec<String> = (0..40).map(|i| format!("id_{i}")).collect();
    let batches = select_stratified_batches(&ids);
    assert_eq!(batches.len(), 2);
    assert_eq!(batches[0].len(), 10);
    assert_eq!(batches[0][0], "id_0");
    assert_eq!(batches[0][9], "id_9");
    assert_eq!(batches[1].len(), 10);
    assert_eq!(batches[1][0], "id_10");
    assert_eq!(batches[1][9], "id_19");

    // Edge cases: empty, <= 10, and 11..20
    assert!(select_stratified_batches(&[]).is_empty());
    let seven: Vec<String> = (0..7).map(|i| format!("id_{i}")).collect();
    let b7 = select_stratified_batches(&seven);
    assert_eq!(b7.len(), 1);
    assert_eq!(b7[0].len(), 7);
    let fifteen: Vec<String> = (0..15).map(|i| format!("id_{i}")).collect();
    let b15 = select_stratified_batches(&fifteen);
    assert_eq!(b15.len(), 2);
    assert_eq!(b15[0].len(), 10);
    assert_eq!(b15[1].len(), 5);
    assert_eq!(b15[1][0], "id_10");
    assert_eq!(b15[1][4], "id_14");
}

#[test]
fn rate_limiter_inspects_account_headers_syncs_hits_and_caps_overflow() {
    let mut lim = TradeRateLimiter::default();
    let t0 = Instant::now();
    // Huge Retry-After (u64::MAX) must NOT overflow Instant::checked_add
    lim.update_from_headers_at(
        "search",
        429,
        &[("retry-after".to_string(), u64::MAX.to_string())],
        t0,
    );
    assert!(lim.check_allowed_at("search", t0).is_err());
    assert!(
        lim.check_allowed_at("search", t0 + Duration::from_secs(3605))
            .is_ok()
    );

    // Account rate limit header is enforced even when IP header is well below limit
    let mut lim2 = TradeRateLimiter::default();
    lim2.update_from_headers_at(
        "fetch",
        200,
        &[
            ("X-Rate-Limit-Ip".to_string(), "10:5:60".to_string()),
            ("X-Rate-Limit-Ip-State".to_string(), "1:5:0".to_string()),
            ("X-Rate-Limit-Account".to_string(), "15:60:120".to_string()),
            (
                "X-Rate-Limit-Account-State".to_string(),
                "14:60:0".to_string(),
            ),
        ],
        t0,
    );
    // Long 60s window saturated -> cooldown > 15s (30s) and local hits synced up to 14
    assert!(
        lim2.check_allowed_at("fetch", t0 + Duration::from_secs(20))
            .is_err()
    );
}

#[test]
fn rate_limiter_isolates_per_window_hits_for_batch_fetch_and_enforces_saturated_60s() {
    let mut lim = TradeRateLimiter::default();
    let t0 = Instant::now();

    // Batch 1 request succeeds and records 1 hit into both (Ip, 5s) and (Ip, 60s)
    assert!(lim.check_allowed_at("fetch", t0).is_ok());
    lim.record_request_at("fetch", t0);

    // Server reports 1/10 hits in 5s window and 10/30 hits in 60s window.
    // Synthesizing 9 hits into the 60s window MUST NOT poison the 5s window!
    lim.update_from_headers_at(
        "fetch",
        200,
        &[
            (
                "X-Rate-Limit-Ip".to_string(),
                "10:5:60,30:60:120".to_string(),
            ),
            (
                "X-Rate-Limit-Ip-State".to_string(),
                "1:5:0,10:60:0".to_string(),
            ),
        ],
        t0,
    );

    // Batch 2 immediately (10ms later) MUST be permitted!
    let t_batch2 = t0 + Duration::from_millis(10);
    assert!(
        lim.check_allowed_at("fetch", t_batch2).is_ok(),
        "batch 2 fetch must not be poisoned by 60s window hit synthesis"
    );

    // Recent concurrent in-flight hits (< 2s) are preserved, while older excess local hits
    // (>= 2s) are trimmed cleanly when server reports fewer hits for that window.
    lim.record_request_at("fetch", t_batch2);
    lim.record_request_at("fetch", t_batch2);
    lim.record_request_at("fetch", t_batch2);
    lim.update_from_headers_at(
        "fetch",
        200,
        &[
            (
                "X-Rate-Limit-Ip".to_string(),
                "10:5:60,30:60:120".to_string(),
            ),
            (
                "X-Rate-Limit-Ip-State".to_string(),
                "2:5:0,12:60:0".to_string(),
            ),
        ],
        t_batch2,
    );
    {
        let st = lim.buckets.get("fetch").expect("fetch bucket");
        // Within 2s of recording -> concurrent in-flight hits MUST NOT be dropped
        assert_eq!(st.windows[&(RateScope::Ip, 5)].hits.len(), 4);
        assert_eq!(st.windows[&(RateScope::Ip, 60)].hits.len(), 13);
    }
    let t_trim = t_batch2 + Duration::from_secs(3);
    lim.update_from_headers_at(
        "fetch",
        200,
        &[
            (
                "X-Rate-Limit-Ip".to_string(),
                "10:5:60,30:60:120".to_string(),
            ),
            (
                "X-Rate-Limit-Ip-State".to_string(),
                "2:5:0,12:60:0".to_string(),
            ),
        ],
        t_trim,
    );
    {
        let st = lim.buckets.get("fetch").expect("fetch bucket");
        assert_eq!(st.windows[&(RateScope::Ip, 5)].hits.len(), 2);
        assert_eq!(st.windows[&(RateScope::Ip, 60)].hits.len(), 12);
    }

    // Saturated 60s window (28/30 -> safe_limit=28) MUST STILL enforce cooldown properly!
    let t_sat = t_trim + Duration::from_millis(50);
    lim.update_from_headers_at(
        "fetch",
        200,
        &[
            (
                "X-Rate-Limit-Ip".to_string(),
                "10:5:60,30:60:120".to_string(),
            ),
            (
                "X-Rate-Limit-Ip-State".to_string(),
                "1:5:0,28:60:0".to_string(),
            ),
        ],
        t_sat,
    );
    assert!(
        lim.check_allowed_at("fetch", t_sat + Duration::from_millis(10))
            .is_err()
    );
    assert!(
        lim.check_allowed_at("fetch", t_sat + Duration::from_secs(20))
            .is_err()
    );
    assert!(
        lim.check_allowed_at("fetch", t_sat + Duration::from_secs(61))
            .is_ok()
    );
}

#[test]
fn unidentified_unique_uses_type_and_spirit_anchor_matches_chest_vs_sceptre() {
    let unid_unique = "Item Class: Belts\nRarity: Unique\nHeavy Belt\n--------\nUnidentified\n";
    let hdr = parse_item_header(unid_unique);
    let feat = ItemFeatures::from_clipboard(unid_unique);
    let q = build_trade_query(&hdr, &feat, &[], &PriceQueryOptions::default(), 0);
    assert!(q["query"].get("name").is_none());
    assert_eq!(q["query"]["type"], "Heavy Belt");
    assert_eq!(
        q["query"]["filters"]["type_filters"]["filters"]["rarity"]["option"],
        "unique"
    );

    // Spirit Body Armour has NO innate equipment Spirit property in PoE 2:
    // must emit a `query.stats` filter and NEVER `equipment_filters.filters.spirit`.
    let chest = "\
Item Class: Body Armours
Rarity: Rare
Spirit Shroud
Expert Hexer's Robe
--------
Energy Shield: 120
--------
Item Level: 80
--------
+10% to Fire Resistance (rune)
Bonded: +40 to maximum Life
+45 to Spirit
+90 to maximum Life
";
    let c_hdr = parse_item_header(chest);
    let c_feat = ItemFeatures::from_clipboard(chest);
    let idx = TradeStatsIndex::builtin_fallback();
    let c_filters =
        build_default_filters(chest, &c_hdr, &c_feat, &idx, &PriceQueryOptions::default());
    assert!(
        !c_filters.iter().any(|f| f.id == "equip.spirit"),
        "Body Armour must never emit equip.spirit"
    );
    assert!(
        c_filters
            .iter()
            .any(|f| f.id == "explicit.stat_3981240776" && f.is_anchor),
        "Spirit Body Armour must anchor via explicit Spirit stat filter"
    );
    let c_query = build_trade_query(
        &c_hdr,
        &c_feat,
        &c_filters,
        &PriceQueryOptions::default(),
        0,
    );
    assert!(
        c_query["query"]["filters"]
            .get("equipment_filters")
            .and_then(|ef| ef.get("filters"))
            .and_then(|f| f.get("spirit"))
            .is_none(),
        "Body Armour query must never emit equipment_filters.filters.spirit"
    );
    let chest_stats_has_spirit = c_query["query"]["stats"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|g| g.get("filters").and_then(Value::as_array))
        .flatten()
        .any(|f| f.get("id").and_then(Value::as_str) == Some("explicit.stat_3981240776"));
    assert!(
        chest_stats_has_spirit,
        "Body Armour query must include Spirit stat in query.stats"
    );

    // Rune / Bonded mods excluded from explicit stat filters
    let mod_lines = extract_clipboard_mod_lines(chest, &c_hdr);
    assert!(
        !mod_lines
            .iter()
            .any(|m| m.contains("Bonded") || m.contains("Fire Resistance"))
    );

    // Spirit Sceptre DOES have an innate Spirit equipment property -> emits `equipment_filters.filters.spirit`
    let sceptre = "\
Item Class: Sceptres
Rarity: Rare
Rattling Sceptre of Command
Rattling Sceptre
--------
Spirit: 165 (augmented)
--------
Item Level: 81
--------
+3 to Level of all Minion Skills
42% increased Spirit
";
    let s_hdr = parse_item_header(sceptre);
    let s_feat = ItemFeatures::from_clipboard(sceptre);
    let s_filters = build_default_filters(
        sceptre,
        &s_hdr,
        &s_feat,
        &idx,
        &PriceQueryOptions::default(),
    );
    assert!(
        s_filters
            .iter()
            .any(|f| f.id == "equip.spirit" && f.is_anchor)
    );
    let s_query = build_trade_query(
        &s_hdr,
        &s_feat,
        &s_filters,
        &PriceQueryOptions::default(),
        0,
    );
    assert!(
        s_query["query"]["filters"]["equipment_filters"]["filters"]["spirit"]["min"]
            .as_f64()
            .is_some_and(|v| v >= 100.0),
        "Spirit Sceptre must emit equipment_filters.filters.spirit"
    );
}

#[test]
fn parse_curl_picks_earliest_header_separator_and_stats_preserves_canonical_pseudo() {
    let raw = b"HTTP/2 200\ncontent-type: application/json\n\n{\"msg\":\"line1\\r\\n\\r\\nline2\"}";
    let resp = parse_curl_http_response(raw).expect("parse lf headers");
    assert_eq!(resp.status, 200);
    assert!(resp.body.starts_with("{\"msg\":"));

    let stats_json = json!({
        "result": [
            {
                "id": "pseudo",
                "entries": [
                    { "id": "pseudo.pseudo_total_life", "text": "+# total maximum Life" },
                    { "id": "pseudo.pseudo_fake_life_copy", "text": "+# total maximum Life (other)" }
                ]
            }
        ]
    });
    let idx = TradeStatsIndex::from_stats_json(&stats_json).expect("stats");
    assert_eq!(idx.pseudo_life(), Some("pseudo.pseudo_total_life"));
    assert!(idx.pseudo_chaos_res().is_none());
    assert!(is_valid_trade_query_id("Abc_123-XYZ"));
    assert!(is_valid_trade_listing_id("Abc_123-XYZ"));
    assert!(!is_valid_trade_query_id("../evil?x=1"));
    assert!(!is_valid_trade_listing_id("../evil?x=1"));
}

#[test]
fn trade_query_id_accepts_long_poe2_gzip_base64_and_rejects_injection() {
    // Real PoE 2 Trade2 query IDs are 150–600+ char URL-safe gzip-base64 tokens (with optional '=')
    let mut long_qid = String::from("H4sIAAAAAAAAA");
    while long_qid.len() < 348 {
        long_qid.push_str("aBcDeFgHiJkLmNoPqRsTuVwXyZ0123456789_-");
    }
    long_qid.truncate(348);
    long_qid.push_str("==");
    assert_eq!(long_qid.len(), 350);
    assert!(is_valid_trade_query_id(&long_qid));
    assert!(
        !is_valid_trade_listing_id(&long_qid),
        "listing IDs stay capped at 128 chars without '='"
    );

    let url = build_trade_web_url("Conquerors of Wraeclast", Some(&long_qid));
    assert!(
        url.ends_with(&format!("/{long_qid}")),
        "long H4sI query_id must be preserved in trade_url, got: {url}"
    );

    // Parse response with 350-char H4sI query ID + normal listing IDs
    let resp = json!({
        "id": long_qid,
        "total": 10000,
        "result": ["abc123def456", "xyz_789-000"]
    });
    let (parsed_qid, parsed_ids, total) = parse_trade_search_response(&resp);
    assert_eq!(parsed_qid, long_qid);
    assert_eq!(parsed_ids.len(), 2);
    assert_eq!(total, 10000);
    assert!(validate_trade_search_query_id(total, &parsed_qid).is_ok());

    // Reject traversal / injection / control chars / >4096 chars
    for bad in [
        "",
        "../etc/passwd",
        "H4sI?foo=bar",
        "H4sI#frag",
        "H4sI&realm=poe2",
        "H4sI\nInjected",
        "H4sI with space",
        "H4sI/slash",
        &"A".repeat(4097),
    ] {
        assert!(
            !is_valid_trade_query_id(bad),
            "must reject invalid query_id: {bad:?}"
        );
    }

    // total_matches > 0 with empty/unrecognized query_id MUST return explicit Err
    let err = validate_trade_search_query_id(10_000, "").unwrap_err();
    assert!(matches!(err, TradeApiError::InvalidQueryId));
    assert!(err.to_string().contains("unrecognized search query ID"));
    assert!(validate_trade_search_query_id(0, "").is_ok());
}

#[test]
fn dusk_duty_shield_exposes_full_selectable_equipment_and_mod_list_and_query_ignores_disabled() {
    let dusk_duty = "\
Item Class: Shields
Rarity: Rare
Dusk Duty
Barricade Tower Shield
--------
Block chance: 26%
Armour: 153 (augmented)
--------
Requirements:
Level: 26
Str: 45
--------
Item Level: 32
--------
+78 to Armour
9% increased Armour
+12% to Cold Resistance
+9 to Stun Threshold
";
    let hdr = parse_item_header(dusk_duty);
    let feat = ItemFeatures::from_clipboard(dusk_duty);
    let idx = TradeStatsIndex::builtin_fallback();
    let opts = PriceQueryOptions::default();
    let filters = build_default_filters(dusk_duty, &hdr, &feat, &idx, &opts);

    // Smart default: enabled filters come FIRST and stay concise (<= 3)
    let enabled_count = filters.iter().filter(|f| f.enabled).count();
    assert!(
        (1..=3).contains(&enabled_count),
        "expected 1..=3 concise default enabled filters, got {enabled_count}"
    );
    let first_disabled = filters
        .iter()
        .position(|f| !f.enabled)
        .expect("unchecked extras");
    assert!(
        filters[..first_disabled].iter().all(|f| f.enabled),
        "all enabled filters must precede unchecked filters"
    );
    assert!(
        filters[first_disabled..].iter().all(|f| !f.enabled),
        "all unchecked filters must follow enabled filters"
    );
    assert!(filters.len() <= 16);

    // Every equipment stat & modifier on Dusk Duty is selectable!
    // On a Shield (`armour.shield`), Armour explicit mods MUST resolve to their `(Local)` IDs,
    // and Item Level MUST use `"type.ilvl"` (`type_filters.filters.ilvl`).
    let ids: HashSet<&str> = filters.iter().map(|f| f.id.as_str()).collect();
    for expected_id in [
        "explicit.stat_4220027924", // +12% Cold Res
        "equip.ar",                 // Armour 153
        "equip.block",              // Block 26%
        "type.ilvl",                // Item Level 32
        "explicit.stat_3484657501", // +78 to Armour (Local)
        "explicit.stat_1062208444", // 9% increased Armour (Local)
        "explicit.stat_915769802",  // +9 to Stun Threshold
    ] {
        assert!(
            ids.contains(expected_id),
            "Dusk Duty missing selectable filter {expected_id}; got {filters:?}"
        );
    }

    // Default query strictly ignores disabled filters (equip.block, type.ilvl, misc_filters)
    // while emitting the promoted primary stat (equip.ar, since +12% Cold Res stays below the
    // 25% ele-res threshold) and auto-enabling `req_filters.filters.lvl.max` for campaign gear
    // so endgame Lv 65+ items cannot pollute campaign shield pricing!
    let q0 = build_trade_query(&hdr, &feat, &filters, &opts, 0);
    assert!(
        q0["query"]["filters"]["equipment_filters"]["filters"]
            .get("ar")
            .is_some(),
        "promoted primary stat equip.ar must be emitted in q0: {q0}"
    );
    assert!(
        q0["query"]["filters"]["equipment_filters"]["filters"]
            .get("block")
            .is_none(),
        "disabled equip.block must be ignored in q0: {q0}"
    );
    assert!(
        q0["query"]["filters"]["type_filters"]["filters"]
            .get("ilvl")
            .is_none(),
        "disabled type.ilvl must be ignored in q0: {q0}"
    );
    assert!(q0["query"]["filters"].get("misc_filters").is_none());
    assert!(
        q0["query"]["filters"]["req_filters"]["filters"]["lvl"]["max"]
            .as_i64()
            .is_some_and(|v| (40..=62).contains(&v)),
        "campaign shield must cap req_filters.filters.lvl.max in 40..=62: {q0}"
    );
    assert_eq!(
        q0["query"]["filters"]["type_filters"]["filters"]["rarity"]["option"],
        json!("nonunique")
    );

    // Enabling equip.ar + equip.block + type.ilvl emits them into exact Trade2 filter blocks
    // (Universal 85% default roll ratio: 153*0.85=130, 26*0.85=22)
    let mut custom = filters.clone();
    for f in &mut custom {
        if matches!(f.id.as_str(), "equip.ar" | "equip.block" | "type.ilvl") {
            f.enabled = true;
        }
    }
    let q_custom = build_trade_query(
        &hdr,
        &feat,
        &custom,
        &PriceQueryOptions {
            match_corrupted: true,
            ..opts.clone()
        },
        0,
    );
    assert_eq!(
        q_custom["query"]["filters"]["equipment_filters"]["filters"]["ar"]["min"],
        json!(130.0)
    );
    assert_eq!(
        q_custom["query"]["filters"]["equipment_filters"]["filters"]["block"]["min"],
        json!(22.0)
    );
    assert_eq!(
        q_custom["query"]["filters"]["type_filters"]["filters"]["ilvl"]["min"],
        json!(30)
    );
    assert!(
        q_custom["query"]["filters"]["misc_filters"]["filters"]
            .get("ilvl")
            .is_none(),
        "ilvl must NEVER be emitted in misc_filters"
    );
    assert_eq!(
        q_custom["query"]["filters"]["misc_filters"]["filters"]["corrupted"]["option"],
        json!("false")
    );

    // Step 3 fallback on a 1-mod leveling shield falls back cleanly to category + type.ilvl
    let (step2_filters, step2_note) = build_step2_filters(&filters, &feat);
    assert!(step2_note.contains("iLvl"), "step2_note={step2_note}");
    let q2 = build_trade_query(&hdr, &feat, &step2_filters, &opts, 3);
    assert_eq!(
        q2["query"]["filters"]["type_filters"]["filters"]["ilvl"]["min"],
        json!(22)
    );
    assert!(q2["query"]["filters"].get("misc_filters").is_none());
    assert_eq!(
        q2["query"]["filters"]["type_filters"]["filters"]["category"]["option"],
        json!("armour.shield")
    );

    // Endgame 5-mod boots auto-enable top 4 high-signal filters (MS + Life + Ele Res + Chaos Res)
    // in strict AND on Step 0, and Auto-Tighten promotes Energy Shield + iLvl 82 when flooded!
    let endgame_boots = "\
Item Class: Boots
Rarity: Rare
Storm Stride
Expert Silk Slippers
--------
Energy Shield: 140 (augmented)
--------
Item Level: 82
--------
30% increased Movement Speed
+92 to maximum Life
+35% to Fire Resistance
+40% to Cold Resistance
+20% to Chaos Resistance
";
    let eb_hdr = parse_item_header(endgame_boots);
    let eb_feat = ItemFeatures::from_clipboard(endgame_boots);
    let eb_filters = build_default_filters(endgame_boots, &eb_hdr, &eb_feat, &idx, &opts);
    let eb_enabled: Vec<&PriceFilterSpec> = eb_filters.iter().filter(|f| f.enabled).collect();
    assert_eq!(
        eb_enabled.len(),
        3,
        "endgame boots must auto-enable concise top 3 filters in strict AND"
    );

    let (eb_step2, eb_note) = build_step2_filters(&eb_filters, &eb_feat);
    assert!(eb_note.contains("core item stats"), "eb_note={eb_note}");
    let eb_s2_enabled: Vec<&PriceFilterSpec> = eb_step2.iter().filter(|f| f.enabled).collect();
    assert_eq!(
        eb_s2_enabled.len(),
        1,
        "step 3 fallback drops flex group down to anchor only"
    );
    assert!(eb_s2_enabled[0].is_anchor);

    // Campaign gear (Requires Level 28, iLvl 30) caps `req_filters.filters.lvl.max = 45`
    // (`(max(28, 30) + 15).clamp(40, 62)`): blocks Lv 65+ endgame dump gear without trapping
    // campaign items inside a tiny Lv 1–25 twink niche!
    let lv28_boots = "\
Item Class: Boots
Rarity: Magic
Hale Studded Boots of the Squall
--------
Evasion Rating: 102
--------
Requirements:
Level: 28
Dex: 39
--------
Item Level: 30
--------
+17 to maximum Life
+15% to Lightning Resistance
";
    let lv_hdr = parse_item_header(lv28_boots);
    let lv_feat = ItemFeatures::from_clipboard(lv28_boots);
    assert_eq!(lv_feat.req_lvl, 28);
    let lv_filters = build_default_filters(lv28_boots, &lv_hdr, &lv_feat, &idx, &opts);
    let lv_req = lv_filters
        .iter()
        .find(|f| f.id == "req.lvl_max")
        .expect("lv28 boots must have req.lvl_max");
    assert!(lv_req.enabled);
    assert_eq!(lv_req.min_value, Some(45.0));
    let lv_q0 = build_trade_query(&lv_hdr, &lv_feat, &lv_filters, &opts, 0);
    assert_eq!(
        lv_q0["query"]["filters"]["req_filters"]["filters"]["lvl"]["max"],
        json!(45)
    );
    let lv_q1 = build_trade_query(&lv_hdr, &lv_feat, &lv_filters, &opts, 1);
    assert_eq!(
        lv_q1["query"]["filters"]["req_filters"]["filters"]["lvl"]["max"],
        json!(53)
    );
    let lv_q2 = build_trade_query(&lv_hdr, &lv_feat, &lv_filters, &opts, 2);
    assert_eq!(
        lv_q2["query"]["filters"]["req_filters"]["filters"]["lvl"]["max"],
        json!(55)
    );

    // Regression test for Armageddon Salvation (Lv 17, iLvl 32 with two socketed Resist Runes):
    // removable `(rune)` resists MUST NOT inflate `features.total_ele_res` (native is only 11%),
    // and `req.lvl_max` uses `max(17, 32) + 15 = 47` instead of a tiny Lv 25 twink niche!
    let runed_chest = "\
Item Class: Body Armours
Rarity: Rare
Armageddon Salvation
Vagabond Armour
--------
Quality: +9% (augmented)
Armour: 111 (augmented)
Evasion Rating: 95 (augmented)
--------
Requires: Level 17, 17 Str, 17 Dex
--------
Sockets: S S
--------
Item Level: 32
--------
+10% to Fire Resistance (rune)
+10% to Lightning Resistance (rune)
--------
23% increased Armour and Evasion
+85 to maximum Life
+11% to Fire Resistance
1.1 Life Regeneration per second
+11 to Strength
";
    let rc_hdr = parse_item_header(runed_chest);
    let rc_feat = ItemFeatures::from_clipboard(runed_chest);
    assert_eq!(
        rc_feat.total_ele_res, 11.0,
        "socketed (rune) resists must NEVER inflate native total_ele_res"
    );
    let rc_filters = build_default_filters(runed_chest, &rc_hdr, &rc_feat, &idx, &opts);
    assert!(
        !rc_filters
            .iter()
            .any(|f| f.enabled && f.label.contains("Elemental Resistance")),
        "11% native fire res must NOT auto-enable Total Elemental Resistance: {rc_filters:?}"
    );
    let rc_req = rc_filters
        .iter()
        .find(|f| f.id == "req.lvl_max")
        .expect("campaign armour has req.lvl_max");
    assert!(rc_req.enabled);
    assert_eq!(rc_req.min_value, Some(47.0));
    // Endgame item (Requires Level 68) keeps req.lvl_max selectable (disabled) so endgame
    // mapping searches aren't artificially restricted.
    let lv68_boots = "\
Item Class: Boots
Rarity: Rare
Endgame Stride
Expert Silk Slippers
--------
Energy Shield: 140 (augmented)
--------
Requires: Level 68, 120 Int
--------
Item Level: 82
--------
30% increased Movement Speed
+92 to maximum Life
";
    let e68_hdr = parse_item_header(lv68_boots);
    let e68_feat = ItemFeatures::from_clipboard(lv68_boots);
    assert_eq!(e68_feat.req_lvl, 68);
    let e68_filters = build_default_filters(lv68_boots, &e68_hdr, &e68_feat, &idx, &opts);
    let e68_req = e68_filters
        .iter()
        .find(|f| f.id == "req.lvl_max")
        .expect("lv68 boots expose selectable req.lvl_max");
    assert!(!e68_req.enabled);
}

#[test]
fn explicit_only_spirit_and_boots_movement_speed_ignore_implicit_and_rune_mods() {
    let idx = TradeStatsIndex::builtin_fallback();
    let opts = PriceQueryOptions {
        min_roll_ratio: 0.75,
        ..Default::default()
    };

    // 1. Solar Amulet: +15 Spirit (implicit) + +25 Spirit (explicit) -> total 40, explicit 25!
    let solar_amulet = "\
Item Class: Amulets
Rarity: Rare
Sun Heart
Solar Amulet
--------
Item Level: 80
--------
+15 to Spirit (implicit)
--------
+25 to Spirit
+80 to maximum Life
";
    let s_hdr = parse_item_header(solar_amulet);
    let s_feat = ItemFeatures::from_clipboard(solar_amulet);
    assert!((s_feat.spirit - 40.0).abs() < 1e-6);
    let s_filters = build_default_filters(solar_amulet, &s_hdr, &s_feat, &idx, &opts);
    let sp = s_filters
        .iter()
        .find(|f| f.id == "explicit.stat_3981240776")
        .expect("Solar Amulet should anchor explicit Spirit");
    assert!(sp.is_anchor && sp.enabled);
    assert!(
        (sp.item_value - 25.0).abs() < 1e-6,
        "explicit Spirit item_value must be 25 (not total 40), got {}",
        sp.item_value
    );
    assert_eq!(
        sp.min_value,
        Some(18.0),
        "min_value must be floor(25 * 0.75) = 18, not 30"
    );

    // 2. Azcapa-runed Body Armour: +30 Spirit (rune), 0 explicit Spirit -> NO explicit Spirit filter!
    let azcapa_chest = "\
Item Class: Body Armours
Rarity: Rare
Soul Guard
Expert Hexer's Robe
--------
Energy Shield: 300
--------
Item Level: 81
--------
+30 to Spirit (rune)
--------
+95 to maximum Life
+35% to Fire Resistance
";
    let a_hdr = parse_item_header(azcapa_chest);
    let a_feat = ItemFeatures::from_clipboard(azcapa_chest);
    assert!(
        a_feat.spirit.abs() < 1e-6,
        "removable (rune) Spirit must not pollute native ItemFeatures::spirit, got {}",
        a_feat.spirit
    );
    let a_filters = build_default_filters(azcapa_chest, &a_hdr, &a_feat, &idx, &opts);
    assert!(
        !a_filters.iter().any(|f| f.id == "explicit.stat_3981240776"),
        "Azcapa-runed chest with 0 explicit Spirit must NEVER emit explicit Spirit filter"
    );

    // 3. Runed Boots: 25% explicit MS + 5% rune MS -> item_value = 25, min = 18 (NOT 30 / 22!)
    let runed_boots = "\
Item Class: Boots
Rarity: Rare
Fleet Step
Expert Silk Slippers
--------
Energy Shield: 120
--------
Item Level: 80
--------
5% increased Movement Speed (rune)
--------
25% increased Movement Speed
+80 to maximum Life
";
    let rb_hdr = parse_item_header(runed_boots);
    let rb_feat = ItemFeatures::from_clipboard(runed_boots);
    assert!(
        (rb_feat.move_speed - 25.0).abs() < 1e-6,
        "removable (rune) MS must not inflate native ItemFeatures::move_speed, got {}",
        rb_feat.move_speed
    );
    let rb_filters = build_default_filters(runed_boots, &rb_hdr, &rb_feat, &idx, &opts);
    let ms = rb_filters
        .iter()
        .find(|f| f.id == "explicit.stat_2250533757")
        .expect("Boots with 25% explicit MS should anchor explicit MS");
    assert!(ms.is_anchor && ms.enabled);
    assert!(
        (ms.item_value - 25.0).abs() < 1e-6,
        "explicit MS item_value must be 25 (not total 30), got {}",
        ms.item_value
    );
    assert_eq!(ms.min_value, Some(18.0));

    // 4. Boots with ONLY rune MS (15% rune, 0% explicit) -> NO explicit MS anchor!
    let rune_only_boots = "\
Item Class: Boots
Rarity: Rare
Heavy Step
Expert Silk Slippers
--------
Item Level: 80
--------
15% increased Movement Speed (rune)
--------
+80 to maximum Life
";
    let rob_hdr = parse_item_header(rune_only_boots);
    let rob_feat = ItemFeatures::from_clipboard(rune_only_boots);
    let rob_filters = build_default_filters(rune_only_boots, &rob_hdr, &rob_feat, &idx, &opts);
    assert!(
        !rob_filters
            .iter()
            .any(|f| f.id == "explicit.stat_2250533757"),
        "Boots with 0 explicit MS must NEVER emit explicit MS filter"
    );
}

#[test]
fn stats_index_skips_option_stats_and_preserves_first_canonical_explicit_id() {
    let stats_json = json!({
        "result": [
            {
                "id": "implicit",
                "entries": [
                    { "id": "implicit.stat_3981240776", "text": "# to Spirit" },
                    { "id": "implicit.stat_opt_only", "text": "Allocates #", "option": { "options": [{"id": 1, "text": "Beef"}] } }
                ]
            },
            {
                "id": "explicit",
                "entries": [
                    { "id": "explicit.stat_opt_1", "text": "Allocates #", "option": { "options": [{"id": 1, "text": "Beef"}] } },
                    { "id": "explicit.stat_3981240776", "text": "# to Spirit" },
                    { "id": "explicit.stat_2704225257", "text": "# to Spirit" },
                    { "id": "explicit.stat_null_opt", "text": "#% increased Thorns Damage", "option": null }
                ]
            }
        ]
    });
    let idx = TradeStatsIndex::from_stats_json(&stats_json).expect("parse stats");

    // Option-parameterized stat MUST be skipped
    assert!(idx.lookup_mod("Allocates 1").is_none());
    // Null option is normal numeric stat -> allowed
    assert_eq!(
        idx.lookup_mod("20% increased Thorns Damage")
            .map(|(id, _)| id),
        Some("explicit.stat_null_opt".to_string())
    );
    // First explicit ID overwrote implicit AND was NOT clobbered by second duplicate-text explicit ID!
    assert_eq!(
        idx.lookup_mod("+30 to Spirit").map(|(id, _)| id),
        Some("explicit.stat_3981240776".to_string())
    );
    // Implicit lookup still preserves the implicit stat ID separately!
    assert_eq!(
        idx.lookup_implicit_mod("+15 to Spirit (implicit)")
            .map(|(id, _)| id),
        Some("implicit.stat_3981240776".to_string())
    );
}

#[test]
fn match_corrupted_uses_true_corrupted_flag_not_mirrored_or_sanctified() {
    let mirrored_clip = "\
Item Class: Body Armours
Rarity: Rare
Mirror Plate
Expert Vaal Cuirass
--------
Armour: 620
--------
Item Level: 82
--------
+100 to maximum Life
--------
Mirrored
";
    let hdr = parse_item_header(mirrored_clip);
    let feat = ItemFeatures::from_clipboard(mirrored_clip);
    assert!(!feat.corrupted && feat.mirrored && feat.is_uncraftable());
    let q = build_trade_query(
        &hdr,
        &feat,
        &[],
        &PriceQueryOptions {
            match_corrupted: true,
            ..Default::default()
        },
        0,
    );
    assert_eq!(
        q["query"]["filters"]["misc_filters"]["filters"]["corrupted"]["option"],
        json!("false"),
        "Mirrored (non-corrupted) item must query corrupted=false"
    );
}

#[test]
fn rate_limiter_strict_period_matching_unclamped_keys_lifted_cap_and_recent_hit_guard() {
    let mut lim = TradeRateLimiter::default();
    let t0 = Instant::now();

    // 1. Strict period matching: mismatched state period (60s only) must NOT poison 10s rule!
    lim.update_from_headers_at(
        "search",
        200,
        &[
            (
                "X-Rate-Limit-Ip".to_string(),
                "5:10:60,15:60:120".to_string(),
            ),
            ("X-Rate-Limit-Ip-State".to_string(), "12:60:0".to_string()),
        ],
        t0,
    );
    {
        let st = lim.buckets.get("search").unwrap();
        assert_eq!(st.windows[&(RateScope::Ip, 10)].hits.len(), 0);
        assert_eq!(st.windows[&(RateScope::Ip, 60)].hits.len(), 12);
    }
    assert!(lim.check_allowed_at("search", t0).is_ok());

    // 2. Unclamped period keys: 3600s and 7200s coexist without colliding, and wait caps <= 3600s
    let mut lim_long = TradeRateLimiter::default();
    lim_long.update_from_headers_at(
        "search",
        200,
        &[
            (
                "X-Rate-Limit-Ip".to_string(),
                "500:3600:300,800:7200:600".to_string(),
            ),
            (
                "X-Rate-Limit-Ip-State".to_string(),
                "498:3600:0,600:7200:0".to_string(),
            ),
        ],
        t0,
    );
    {
        let st = lim_long.buckets.get("search").unwrap();
        assert!(st.windows.contains_key(&(RateScope::Ip, 3600)));
        assert!(st.windows.contains_key(&(RateScope::Ip, 7200)));
        // 3. Lifted cap (`max_hits.min(4096)`): 498 and 600 hits retained (NOT clamped to 256!)
        assert_eq!(st.windows[&(RateScope::Ip, 3600)].hits.len(), 498);
        assert_eq!(st.windows[&(RateScope::Ip, 7200)].hits.len(), 600);
    }
    // Cooldown wait duration is safely clamped <= 3600s
    assert!(
        lim_long
            .check_allowed_at("search", t0 + Duration::from_secs(10))
            .is_err()
    );

    // 4. Huge max_hits caps safely at 4096
    let mut lim_huge = TradeRateLimiter::default();
    lim_huge.update_from_headers_at(
        "search",
        200,
        &[
            ("X-Rate-Limit-Ip".to_string(), "10000:7200:600".to_string()),
            (
                "X-Rate-Limit-Ip-State".to_string(),
                "9000:7200:0".to_string(),
            ),
        ],
        t0,
    );
    assert_eq!(
        lim_huge.buckets["search"].windows[&(RateScope::Ip, 7200)]
            .hits
            .len(),
        4096
    );

    // 5. Concurrent in-flight guard (< 2s local hits never dropped by earlier thread's response)
    let mut lim_conc = TradeRateLimiter::default();
    // Old hit at t0 (3s before response) + Thread A hit at t0+2.5s + Thread B in-flight hit at t0+2.9s
    lim_conc.record_request_at("search", t0);
    lim_conc.record_request_at("search", t0 + Duration::from_millis(2500));
    lim_conc.record_request_at("search", t0 + Duration::from_millis(2900));
    // Thread A's response arrives at t0+3.0s reporting only 1 hit (before Thread B hit server)
    lim_conc.update_from_headers_at(
        "search",
        200,
        &[
            ("X-Rate-Limit-Ip".to_string(), "5:10:60".to_string()),
            ("X-Rate-Limit-Ip-State".to_string(), "1:10:0".to_string()),
        ],
        t0 + Duration::from_secs(3),
    );
    // Old t0 hit (3s old >= 2s) IS popped, while the two recent (<2s) hits are preserved!
    assert_eq!(
        lim_conc.buckets["search"].windows[&(RateScope::Ip, 10)]
            .hits
            .len(),
        2
    );
}

#[test]
fn builtin_explicit_stats_fix_all_six_ids_and_disambiguate_local_vs_global() {
    let builtin = TradeStatsIndex::builtin_fallback();

    // 1. All 6 fixed builtin IDs resolve accurately
    for (line, expected) in [
        (
            "+3 to Level of all Projectile Skills",
            "explicit.stat_1202301673",
        ),
        (
            "+4 to Level of all Minion Skills",
            "explicit.stat_2162097452",
        ),
        (
            "+5 to Level of all Lightning Spell Skills",
            "explicit.stat_1545858329",
        ),
        (
            "+5 to Level of all Chaos Spell Skills",
            "explicit.stat_4226189338",
        ),
        (
            "+5 to Level of all Physical Spell Skills",
            "explicit.stat_1600707273",
        ),
        ("15% increased Attack Speed", "explicit.stat_681332047"),
    ] {
        assert_eq!(
            builtin.lookup_mod(line).map(|(id, _)| id),
            Some(expected.to_string()),
            "wrong builtin ID for {line}"
        );
    }

    // 2. Dynamic `(Local)` indexing from GGG API JSON matches builtin fallback
    let api_json = json!({
        "result": [
            {
                "id": "explicit",
                "entries": [
                    { "id": "explicit.stat_809229260", "text": "# to Armour" },
                    { "id": "explicit.stat_3484657501", "text": "# to Armour (Local)" },
                    { "id": "explicit.stat_2866361420", "text": "#% increased Armour" },
                    { "id": "explicit.stat_1062208444", "text": "#% increased Armour (Local)" },
                    { "id": "explicit.stat_2144192055", "text": "# to Evasion Rating" },
                    { "id": "explicit.stat_53045048", "text": "# to Evasion Rating (Local)" },
                    { "id": "explicit.stat_2106365538", "text": "#% increased Evasion Rating" },
                    { "id": "explicit.stat_124859000", "text": "#% increased Evasion Rating (Local)" },
                    { "id": "explicit.stat_3489782002", "text": "# to maximum Energy Shield" },
                    { "id": "explicit.stat_4052037485", "text": "# to maximum Energy Shield (Local)" },
                    { "id": "explicit.stat_4147897060", "text": "#% increased Block chance" },
                    { "id": "explicit.stat_2481353198", "text": "#% increased Block chance (Local)" },
                    { "id": "explicit.stat_681332047", "text": "#% increased Attack Speed" },
                    { "id": "explicit.stat_210067635", "text": "#% increased Attack Speed (Local)" },
                    { "id": "explicit.stat_803737631", "text": "# to Accuracy Rating" },
                    { "id": "explicit.stat_691932474", "text": "# to Accuracy Rating (Local)" }
                ]
            }
        ]
    });
    let api_idx = TradeStatsIndex::from_stats_json(&api_json).expect("api stats json");

    for idx in [&builtin, &api_idx] {
        // Armour piece (shield/chest): Armour/Evasion/ES/Block -> (Local)
        assert_eq!(
            idx.lookup_mod_for_category("+78 to Armour", "armour.shield")
                .map(|(id, _)| id),
            Some("explicit.stat_3484657501".to_string())
        );
        assert_eq!(
            idx.lookup_mod_for_category("30% increased Armour", "armour.chest")
                .map(|(id, _)| id),
            Some("explicit.stat_1062208444".to_string())
        );
        assert_eq!(
            idx.lookup_mod_for_category("+120 to Evasion Rating", "armour.boots")
                .map(|(id, _)| id),
            Some("explicit.stat_53045048".to_string())
        );
        assert_eq!(
            idx.lookup_mod_for_category("45% increased Evasion Rating", "armour.helmet")
                .map(|(id, _)| id),
            Some("explicit.stat_124859000".to_string())
        );
        assert_eq!(
            idx.lookup_mod_for_category("+45 to maximum Energy Shield", "armour.focus")
                .map(|(id, _)| id),
            Some("explicit.stat_4052037485".to_string())
        );
        assert_eq!(
            idx.lookup_mod_for_category("22% increased Block chance", "armour.shield")
                .map(|(id, _)| id),
            Some("explicit.stat_2481353198".to_string())
        );
        // Gloves Attack Speed / Accuracy MUST stay GLOBAL (not weapon-local!)
        assert_eq!(
            idx.lookup_mod_for_category("14% increased Attack Speed", "armour.gloves")
                .map(|(id, _)| id),
            Some("explicit.stat_681332047".to_string())
        );
        assert_eq!(
            idx.lookup_mod_for_category("+150 to Accuracy Rating", "armour.gloves")
                .map(|(id, _)| id),
            Some("explicit.stat_803737631".to_string())
        );

        // Weapon: Attack Speed / Accuracy -> (Local)
        assert_eq!(
            idx.lookup_mod_for_category("18% increased Attack Speed", "weapon.bow")
                .map(|(id, _)| id),
            Some("explicit.stat_210067635".to_string())
        );
        assert_eq!(
            idx.lookup_mod_for_category("+250 to Accuracy Rating", "weapon.onemace")
                .map(|(id, _)| id),
            Some("explicit.stat_691932474".to_string())
        );

        // Accessories / Jewels / Quivers: ALL stay GLOBAL!
        for cat in [
            "accessory.ring",
            "accessory.amulet",
            "accessory.belt",
            "jewel",
            "armour.quiver",
        ] {
            assert_eq!(
                idx.lookup_mod_for_category("+78 to Armour", cat)
                    .map(|(id, _)| id),
                Some("explicit.stat_809229260".to_string()),
                "cat={cat}"
            );
            assert_eq!(
                idx.lookup_mod_for_category("15% increased Attack Speed", cat)
                    .map(|(id, _)| id),
                Some("explicit.stat_681332047".to_string()),
                "cat={cat}"
            );
            assert_eq!(
                idx.lookup_mod_for_category("+200 to Accuracy Rating", cat)
                    .map(|(id, _)| id),
                Some("explicit.stat_803737631".to_string()),
                "cat={cat}"
            );
            assert_eq!(
                idx.lookup_mod_for_category("+45 to maximum Energy Shield", cat)
                    .map(|(id, _)| id),
                Some("explicit.stat_3489782002".to_string()),
                "cat={cat}"
            );
            assert_eq!(
                idx.lookup_mod_for_category("20% increased Block chance", cat)
                    .map(|(id, _)| id),
                Some("explicit.stat_4147897060".to_string()),
                "cat={cat}"
            );
        }
    }

    // 3. End-to-end build_default_filters uses category-aware local IDs on weapon & shield
    let mace = "\
Item Class: One Hand Maces
Rarity: Rare
Skull Crusher
Expert Brigand Mace
--------
Physical Damage: 120-210 (augmented)
Attacks per Second: 1.55 (augmented)
--------
Item Level: 81
--------
18% increased Attack Speed
+220 to Accuracy Rating
";
    let m_hdr = parse_item_header(mace);
    let m_feat = ItemFeatures::from_clipboard(mace);
    let m_filters = build_default_filters(
        mace,
        &m_hdr,
        &m_feat,
        &api_idx,
        &PriceQueryOptions::default(),
    );
    assert!(
        m_filters.iter().any(|f| f.id == "explicit.stat_210067635"),
        "weapon Attack Speed filter must use local explicit.stat_210067635: {m_filters:?}"
    );
    assert!(
        m_filters.iter().any(|f| f.id == "explicit.stat_691932474"),
        "weapon Accuracy Rating filter must use local explicit.stat_691932474: {m_filters:?}"
    );

    let quiver = "\
Item Class: Quivers
Rarity: Rare
Wind Feather
Broadhead Quiver
--------
Item Level: 81
--------
+2 to Level of all Projectile Skills
12% increased Attack Speed
+180 to Accuracy Rating
";
    let q_hdr = parse_item_header(quiver);
    let q_feat = ItemFeatures::from_clipboard(quiver);
    let q_filters = build_default_filters(
        quiver,
        &q_hdr,
        &q_feat,
        &builtin,
        &PriceQueryOptions::default(),
    );
    assert!(
        q_filters
            .iter()
            .any(|f| f.id == "explicit.stat_1202301673" && f.is_anchor),
        "quiver +Projectile Skills must use fixed explicit.stat_1202301673: {q_filters:?}"
    );
    assert!(
        q_filters.iter().any(|f| f.id == "explicit.stat_681332047"),
        "quiver Attack Speed must stay global explicit.stat_681332047: {q_filters:?}"
    );
    assert!(
        q_filters.iter().any(|f| f.id == "explicit.stat_803737631"),
        "quiver Accuracy Rating must stay global explicit.stat_803737631: {q_filters:?}"
    );
}

#[test]
fn insert_explicit_canonical_overrides_signed_and_unsigned_stale_non_explicit_entries() {
    let stats_json = json!({
        "result": [
            {
                "id": "rune",
                "entries": [
                    { "id": "rune.stat_3981240776", "text": "+# to Spirit" },
                    { "id": "rune.stat_2200571612", "text": "#% of Armour also applies to Lightning Damage" }
                ]
            },
            {
                "id": "explicit",
                "entries": [
                    { "id": "explicit.stat_3981240776", "text": "# to Spirit" },
                    { "id": "explicit.stat_2704225257", "text": "# to Spirit" },
                    { "id": "explicit.stat_2134207902", "text": "+100% of Armour also applies to Lightning Damage" }
                ]
            }
        ]
    });
    let idx = TradeStatsIndex::from_stats_json(&stats_json).expect("parse stats");

    assert_eq!(
        idx.lookup_mod("+30 to Spirit").map(|(id, _)| id),
        Some("explicit.stat_3981240776".to_string()),
        "signed +30 to Spirit must NOT hit stale rune.stat_3981240776"
    );
    assert_eq!(
        idx.lookup_mod("30 to Spirit").map(|(id, _)| id),
        Some("explicit.stat_3981240776".to_string())
    );
    assert_eq!(
        idx.lookup_mod("50% of Armour also applies to Lightning Damage")
            .map(|(id, _)| id),
        Some("explicit.stat_2134207902".to_string()),
        "unsigned variant must NOT hit stale rune.stat_2200571612"
    );
    assert_eq!(
        idx.lookup_mod("+50% of Armour also applies to Lightning Damage")
            .map(|(id, _)| id),
        Some("explicit.stat_2134207902".to_string())
    );
}

#[test]
fn query_builder_type_ilvl_custom_strict_and_step2_monotonicity_magic_same_base_and_online_false() {
    let idx = TradeStatsIndex::builtin_fallback();

    // 1. Custom filters -> STRICT `AND` (NEVER COUNT(n-1) OR-queries!)
    let ring = "\
Item Class: Rings
Rarity: Rare
Storm Coil
Ruby Ring
--------
Item Level: 82
--------
+80 to maximum Life
+35% to Fire Resistance
+30% to Cold Resistance
+20% to Chaos Resistance
";
    let r_hdr = parse_item_header(ring);
    let r_feat = ItemFeatures::from_clipboard(ring);
    let auto_opts = PriceQueryOptions::default();
    let auto_filters = build_default_filters(ring, &r_hdr, &r_feat, &idx, &auto_opts);

    // Step 0 & Step 1 auto discovery MUST use strict `AND` (no premature COUNT OR-dilution!);
    // only Step 2 relaxation introduces `COUNT(n - 1)` for flex mods!
    let q_auto_s0 = build_trade_query(&r_hdr, &r_feat, &auto_filters, &auto_opts, 0);
    let s0_groups = q_auto_s0["query"]["stats"].as_array().expect("s0 stats");
    assert_eq!(s0_groups.len(), 1);
    assert_eq!(s0_groups[0]["type"], "and");
    assert!(
        !s0_groups.iter().any(|g| g["type"] == "count"),
        "Step 0 must match ALL enabled mods strictly via AND"
    );

    let q_auto_s1 = build_trade_query(&r_hdr, &r_feat, &auto_filters, &auto_opts, 1);
    let s1_groups = q_auto_s1["query"]["stats"].as_array().expect("s1 stats");
    assert_eq!(s1_groups.len(), 1);
    assert_eq!(s1_groups[0]["type"], "and");

    let q_auto_s2 = build_trade_query(&r_hdr, &r_feat, &auto_filters, &auto_opts, 2);
    let s2_groups = q_auto_s2["query"]["stats"].as_array().expect("s2 stats");
    assert!(
        s2_groups
            .iter()
            .any(|g| g["type"] == "count" && g["value"]["min"] == json!(2)),
        "Step 2 relaxation should emit COUNT(min: 2 of 3) for flex mods: {s2_groups:?}"
    );

    // User-edited custom filters (`custom_filters: Some(...)`) MUST use strict `AND` ONLY!
    let mut custom_filters = auto_filters.clone();
    for f in &mut custom_filters {
        if f.id == "type.ilvl" {
            f.enabled = true;
        }
    }
    // Also verify legacy `"misc.ilvl"` maps cleanly into `type_filters.filters.ilvl`
    let mut legacy_ilvl_filters = custom_filters.clone();
    if let Some(ilvl_f) = legacy_ilvl_filters.iter_mut().find(|f| f.id == "type.ilvl") {
        ilvl_f.id = "misc.ilvl".to_string();
    }
    let custom_opts = PriceQueryOptions {
        custom_filters: Some(custom_filters.clone()),
        ..Default::default()
    };
    let q_custom = build_trade_query(&r_hdr, &r_feat, &custom_filters, &custom_opts, 0);
    let custom_groups = q_custom["query"]["stats"].as_array().expect("custom stats");
    assert_eq!(custom_groups.len(), 1);
    assert_eq!(custom_groups[0]["type"], "and");
    assert!(
        !custom_groups.iter().any(|g| g["type"] == "count"),
        "custom_filters MUST NEVER emit COUNT OR-queries"
    );
    assert_eq!(
        custom_groups[0]["filters"].as_array().unwrap().len(),
        3,
        "all 3 enabled stat filters must be AND-ed together"
    );
    assert_eq!(
        q_custom["query"]["filters"]["type_filters"]["filters"]["ilvl"]["min"],
        json!(82)
    );
    assert!(q_custom["query"]["filters"].get("misc_filters").is_none());

    // Legacy `misc.ilvl` also routes to `type_filters.filters.ilvl`
    let q_legacy = build_trade_query(&r_hdr, &r_feat, &legacy_ilvl_filters, &custom_opts, 0);
    assert_eq!(
        q_legacy["query"]["filters"]["type_filters"]["filters"]["ilvl"]["min"],
        json!(82)
    );
    assert!(q_legacy["query"]["filters"].get("misc_filters").is_none());

    // `relax_single_min_value` relaxes `type.ilvl` with integer floor
    let ilvl_spec = PriceFilterSpec {
        id: "type.ilvl".to_string(),
        label: "Item Level".to_string(),
        item_value: 82.0,
        min_value: Some(80.0),
        enabled: true,
        is_anchor: false,
    };
    assert_eq!(relax_single_min_value(&ilvl_spec, 0.80), Some(64.0));

    // 2. Step-2 monotonicity when `enabled_anchors.is_empty()` and 3 stat flex mods
    //    (Step 1 is already `COUNT(min: 1)` of 3 flex mods -> Step 2 MUST fall through to
    //    category + `type.ilvl`, NEVER narrow to 1 mandatory mod!)
    assert!(
        auto_filters
            .iter()
            .filter(|f| f.enabled && f.is_anchor)
            .count()
            == 0
    );
    assert_eq!(auto_filters.iter().filter(|f| f.enabled).count(), 3);
    let (r_step2, r_note) = build_step2_filters(&auto_filters, &r_feat);
    assert!(r_note.contains("category + iLvl"), "r_note={r_note}");
    let r_s2_enabled: Vec<&PriceFilterSpec> = r_step2.iter().filter(|f| f.enabled).collect();
    assert_eq!(r_s2_enabled.len(), 1);
    assert_eq!(r_s2_enabled[0].id, "type.ilvl");
    assert_eq!(r_s2_enabled[0].min_value, Some(72.0));

    // 3. Magic / Normal `same_base` guard + `rarity: "nonunique"`
    let magic_boots = "\
Item Class: Boots
Rarity: Magic
Fleet Expert Silk Slippers of the Fox
--------
Energy Shield: 110
--------
Item Level: 80
--------
25% increased Movement Speed
+25% to Cold Resistance
";
    let mb_hdr = parse_item_header(magic_boots);
    let mb_feat = ItemFeatures::from_clipboard(magic_boots);
    let same_base_opts = PriceQueryOptions {
        same_base: true,
        ..Default::default()
    };
    let q_magic = build_trade_query(&mb_hdr, &mb_feat, &[], &same_base_opts, 0);
    assert!(
        q_magic["query"].get("type").is_none(),
        "Magic affixed name must NEVER be emitted as query.type: {q_magic}"
    );
    assert_eq!(
        q_magic["query"]["filters"]["type_filters"]["filters"]["rarity"]["option"],
        json!("nonunique")
    );

    let sup_normal = "\
Item Class: Boots
Rarity: Normal
Superior Expert Silk Slippers
--------
Quality: +14% (augmented)
Energy Shield: 98 (augmented)
--------
Item Level: 82
";
    let sn_hdr = parse_item_header(sup_normal);
    let sn_feat = ItemFeatures::from_clipboard(sup_normal);
    let q_sup = build_trade_query(&sn_hdr, &sn_feat, &[], &same_base_opts, 0);
    assert_eq!(
        q_sup["query"]["type"],
        json!("Expert Silk Slippers"),
        "Normal item must strip leading Superior prefix for query.type"
    );
    assert_eq!(
        q_sup["query"]["filters"]["type_filters"]["filters"]["rarity"]["option"],
        json!("normal")
    );

    let unid_rare =
        "Item Class: Boots\nRarity: Rare\nExpert Silk Slippers\n--------\nUnidentified\n";
    let ur_hdr = parse_item_header(unid_rare);
    let ur_feat = ItemFeatures::from_clipboard(unid_rare);
    let q_unid_rare = build_trade_query(&ur_hdr, &ur_feat, &[], &same_base_opts, 0);
    assert!(
        q_unid_rare["query"].get("type").is_none(),
        "Rare with empty hdr.base must not emit query.type"
    );
    assert_eq!(
        q_unid_rare["query"]["filters"]["misc_filters"]["filters"]["identified"]["option"],
        json!("false")
    );

    // 4. `parse_trade_listing` treats `account.online: false` as offline (`is_online == false`)
    let now_ep = parse_iso8601_utc_epoch("2026-12-22T12:00:00Z").unwrap();
    let offline_bool_entry = json!({
        "listing": {
            "indexed": "2026-12-22T11:00:00Z",
            "price": { "amount": 25, "currency": "exalted", "type": "~b/o" },
            "account": { "name": "OfflineSeller#1", "online": false }
        },
        "item": {
            "baseType": "Ruby Ring",
            "ilvl": 80,
            "frameType": 2,
            "explicitMods": ["+70 to maximum Life"]
        }
    });
    let parsed_off = parse_trade_listing(
        &offline_bool_entry,
        "accessory.ring",
        &HashMap::new(),
        100.0,
        now_ep,
    )
    .expect("parse offline bool listing");
    assert!(
        !parsed_off.is_online,
        "account.online: false MUST evaluate to is_online == false"
    );
}

#[test]
fn strip_local_suffix_and_lookup_handle_multibyte_utf8() {
    // Byte `len - 7` lands mid-character on `"Übungss"` (`Ü` = 2 bytes, total 8 bytes -> idx 1).
    assert_eq!(strip_local_suffix("Übungss"), None);
    assert_eq!(strip_local_suffix("Erhöhte Rüstung"), None);
    assert_eq!(strip_local_suffix("日本語テスト"), None);
    assert_eq!(
        strip_local_suffix("Erhöhte Rüstung (Local)"),
        Some("Erhöhte Rüstung")
    );
    assert_eq!(strip_local_suffix("日本語 (LOCAL)  "), Some("日本語"));

    let stats_json = json!({
        "result": [
            {
                "id": "explicit",
                "entries": [
                    { "id": "explicit.stat_de_local", "text": "#% Erhöhte Armour (Local)" },
                    { "id": "explicit.stat_de_plain", "text": "Übungss" }
                ]
            }
        ]
    });
    let idx = TradeStatsIndex::from_stats_json(&stats_json).expect("utf8 stats parse");
    assert!(
        idx.lookup_mod_for_category("Erhöhte Rüstung", "armour.chest")
            .is_none()
    );
    assert_eq!(
        idx.lookup_mod_for_category("Übungss", "armour.chest")
            .map(|(id, _)| id),
        Some("explicit.stat_de_plain".to_string())
    );
    assert_eq!(
        idx.lookup_mod_for_category("30% Erhöhte Armour", "armour.chest")
            .map(|(id, _)| id),
        Some("explicit.stat_de_local".to_string())
    );
}

#[test]
fn non_equipment_wildcard_guard_and_relic_rarity_handling() {
    let idx = TradeStatsIndex::builtin_fallback();
    let limiter = Mutex::new(TradeRateLimiter::default());
    let rates = HashMap::new();
    let ctx = TradeSearchContext {
        league: "Standard",
        rates_in_ex: &rates,
        divine_ex: 100.0,
        stats_idx: &idx,
        limiter: &limiter,
        is_cancelled: None,
    };
    let opts = PriceQueryOptions::default();

    // Carved Skill Gem, Djinn Barya, Inscribed Ultimatum, Magic Sanctum Relic, offline Currency,
    // Waystone, Precursor Tablet, and unmapped non-equipment classes MUST be rejected before HTTP.
    let blocked_samples = [
        "Item Class: Skill Gems\nRarity: Gem\nSpark\n--------\nLevel: 19\nQuality: +20%\n",
        "Item Class: Trial Coins\nRarity: Currency\nDjinn Barya\n--------\nArea Level: 80\n",
        "Item Class: Inscribed Ultimatum\nRarity: Currency\nInscribed Ultimatum\n--------\nArea Level: 80\n",
        "Item Class: Relics\nRarity: Magic\nBountiful Urn Relic of the Seal\n--------\nItem Level: 80\n",
        "Item Class: Stackable Currency\nRarity: Currency\nDivine Orb\n--------\nStack Size: 1/20\n",
        "Item Class: Waystones\nRarity: Rare\nBlighted Path\nWaystone (Tier 15)\n",
        "Item Class: Precursor Tablets\nRarity: Magic\nBreach Precursor Tablet of Bounty\n",
        "Item Class: Expedition Logbooks\nRarity: Rare\nRotting Record\nExpedition Logbook\n",
        "Item Class: Unknown Future Class\nRarity: Rare\nMystery Name\nMystery Base\n",
    ];

    for clip in blocked_samples {
        let hdr = parse_item_header(clip);
        let feat = ItemFeatures::from_clipboard(clip);
        assert!(
            validate_live_trade_target(&hdr, &feat).is_err(),
            "must reject non-equipment / unmapped item: {clip}"
        );
        let err = match fetch_live_comps(clip, &hdr, &feat, &opts, &ctx) {
            Ok(_) => panic!("fetch_live_comps must reject without HTTP: {clip}"),
            Err(e) => e,
        };
        assert!(
            matches!(err, TradeApiError::UnsupportedTarget { .. }),
            "expected UnsupportedTarget for {clip}, got {err:?}"
        );
        assert!(
            err.to_string().contains("not supported"),
            "unexpected error for {clip}: {err}"
        );
    }

    // Defense-in-depth: direct `build_trade_query` on Skill Gem / Djinn Barya / Inscribed Ultimatum
    // pins exact `query.type` and omits bogus `rarity: "nonunique"`.
    for (clip, expected_type) in [
        (
            "Item Class: Skill Gems\nRarity: Gem\nSpark\n--------\nLevel: 19\n",
            "Spark",
        ),
        (
            "Item Class: Trial Coins\nRarity: Currency\nDjinn Barya\n--------\nArea Level: 80\n",
            "Djinn Barya",
        ),
        (
            "Item Class: Inscribed Ultimatum\nRarity: Currency\nInscribed Ultimatum\n--------\nArea Level: 80\n",
            "Inscribed Ultimatum",
        ),
    ] {
        let hdr = parse_item_header(clip);
        let feat = ItemFeatures::from_clipboard(clip);
        let q = build_trade_query(&hdr, &feat, &[], &opts, 0);
        assert_eq!(q["query"]["type"], json!(expected_type));
        assert!(
            q["query"]["filters"]
                .get("type_filters")
                .and_then(|tf| tf.get("filters"))
                .and_then(|f| f.get("rarity"))
                .is_none(),
            "Gem/Currency must not emit rarity=nonunique: {q}"
        );
    }

    // Foil `Rarity: Relic` unique items are recognized alongside `Rarity: Unique`.
    let foil_unique = "\
Item Class: Belts
Rarity: Relic
Headhunter
Heavy Belt
--------
Item Level: 82
--------
+45 to Strength
";
    let fu_hdr = parse_item_header(foil_unique);
    let fu_feat = ItemFeatures::from_clipboard(foil_unique);
    assert!(validate_live_trade_target(&fu_hdr, &fu_feat).is_ok());
    assert!(
        build_default_filters(foil_unique, &fu_hdr, &fu_feat, &idx, &opts).is_empty(),
        "Relic rarity must behave as Unique (no auto rare filters)"
    );
    let q_relic = build_trade_query(&fu_hdr, &fu_feat, &[], &opts, 0);
    assert_eq!(q_relic["query"]["name"], json!("Headhunter"));
    assert_eq!(q_relic["query"]["type"], json!("Heavy Belt"));
    assert_eq!(
        q_relic["query"]["filters"]["type_filters"]["filters"]["rarity"]["option"],
        json!("unique")
    );

    // Unique Sanctum Relic (`Item Class: Relics`, `Rarity: Unique`) uses exact name+type search.
    let unique_relic = "Item Class: Relics\nRarity: Unique\nThe Last Flame\nIncense Relic\n";
    let ur_hdr = parse_item_header(unique_relic);
    let ur_feat = ItemFeatures::from_clipboard(unique_relic);
    assert!(validate_live_trade_target(&ur_hdr, &ur_feat).is_ok());
    let q_ur = build_trade_query(&ur_hdr, &ur_feat, &[], &opts, 0);
    assert_eq!(q_ur["query"]["name"], json!("The Last Flame"));
    assert_eq!(q_ur["query"]["type"], json!("Incense Relic"));
    assert_eq!(
        q_ur["query"]["filters"]["type_filters"]["filters"]["rarity"]["option"],
        json!("unique")
    );
}

#[test]
fn from_stats_str_matches_from_stats_json_identically() {
    let payload = json!({
        "result": [
            {
                "id": "rune",
                "entries": [
                    { "id": "rune.stat_3981240776", "text": "+# to Spirit" }
                ]
            },
            {
                "id": "implicit",
                "entries": [
                    { "id": "implicit.stat_3981240776", "text": "+# to Spirit" },
                    { "id": "implicit.stat_opt", "text": "Allocates #", "option": { "options": [{"id": 1}] } }
                ]
            },
            {
                "id": "explicit",
                "entries": [
                    { "id": "explicit.stat_3981240776", "text": "# to Spirit" },
                    { "id": "explicit.stat_dup_spirit", "text": "# to Spirit" },
                    { "id": "explicit.stat_3299347043", "text": "+# to maximum [Life|Life]" },
                    { "id": "explicit.stat_3484657501", "text": "+# to Armour (Local)" },
                    { "id": "explicit.stat_809229260", "text": "+# to Armour" },
                    { "id": "explicit.stat_null_opt", "text": "#% increased Thorns Damage", "option": null }
                ]
            },
            {
                "id": "pseudo",
                "entries": [
                    { "id": "pseudo.pseudo_total_life", "text": "+# total maximum Life" },
                    { "id": "pseudo.pseudo_total_elemental_resistance", "text": "+#% total Elemental Resistance" },
                    { "id": "pseudo.pseudo_total_chaos_resistance", "text": "+#% total Chaos Resistance" },
                    { "id": "pseudo.pseudo_total_attributes", "text": "+# total Attributes" }
                ]
            }
        ]
    });
    let raw = serde_json::to_string(&payload).unwrap();
    let idx_str = TradeStatsIndex::from_stats_str(&raw).expect("from_stats_str");
    let idx_val = TradeStatsIndex::from_stats_json(&payload).expect("from_stats_json");

    assert_eq!(idx_str.pseudo_life(), idx_val.pseudo_life());
    assert_eq!(idx_str.pseudo_ele_res(), idx_val.pseudo_ele_res());
    assert_eq!(idx_str.pseudo_chaos_res(), idx_val.pseudo_chaos_res());
    assert_eq!(idx_str.pseudo_attrs(), idx_val.pseudo_attrs());

    for (line, cat) in [
        ("+30 to Spirit", "armour.chest"),
        ("30 to Spirit", "accessory.amulet"),
        ("+92 to maximum Life", "armour.boots"),
        ("+78 to Armour", "armour.shield"),
        ("+78 to Armour", "accessory.ring"),
        ("Allocates 1", "accessory.amulet"),
        ("15% increased Thorns Damage", "armour.shield"),
    ] {
        assert_eq!(
            idx_str.lookup_mod_for_category(line, cat),
            idx_val.lookup_mod_for_category(line, cat),
            "mismatch for ({line}, {cat})"
        );
        assert_eq!(
            idx_str.lookup_implicit_mod(line),
            idx_val.lookup_implicit_mod(line),
            "implicit mismatch for {line}"
        );
    }
}

#[test]
fn rate_limiter_slow_rtt_in_flight_does_not_erase_concurrent_hits() {
    let t0 = Instant::now();
    let mut lim = TradeRateLimiter::default();
    // Bucket "search" has rule 5:10:60 (safe_limit = 3).
    // Threads A, B, C launch concurrently at t=0.0s, 0.2s, 0.4s.
    lim.begin_in_flight_at("search", t0);
    lim.begin_in_flight_at("search", t0 + Duration::from_millis(200));
    lim.begin_in_flight_at("search", t0 + Duration::from_millis(400));
    assert_eq!(lim.buckets["search"].in_flight, 3);
    assert_eq!(
        lim.buckets["search"].windows[&(RateScope::Ip, 10)]
            .hits
            .len(),
        3
    );

    // At t=2.5s (> 2s RTT!), Thread A returns server state `1:10:0` (captured before B & C).
    lim.finish_in_flight("search");
    assert_eq!(lim.buckets["search"].in_flight, 2);
    lim.update_from_headers_with_start(
        "search",
        200,
        &[
            ("X-Rate-Limit-Ip".to_string(), "5:10:60".to_string()),
            ("X-Rate-Limit-Ip-State".to_string(), "1:10:0".to_string()),
        ],
        t0,
        t0 + Duration::from_millis(2500),
    );

    // Active hits from A, B, C MUST all be preserved (len == 3) so Thread D at t=2.6s is blocked!
    assert_eq!(
        lim.buckets["search"].windows[&(RateScope::Ip, 10)]
            .hits
            .len(),
        3,
        "slow >2s RTT response must not erase concurrent active hits"
    );
    assert!(
        lim.check_allowed_at("search", t0 + Duration::from_millis(2600))
            .is_err(),
        "4th request inside 10s safe_limit=3 window must be blocked"
    );

    // Even if B & C already finished (`in_flight == 0`), a delayed response for `started_at = t0`
    // must STILL never pop hits recorded at or after `t0`!
    lim.finish_in_flight("search");
    lim.finish_in_flight("search");
    assert_eq!(lim.buckets["search"].in_flight, 0);
    lim.update_from_headers_with_start(
        "search",
        200,
        &[
            ("X-Rate-Limit-Ip".to_string(), "5:10:60".to_string()),
            ("X-Rate-Limit-Ip-State".to_string(), "1:10:0".to_string()),
        ],
        t0,
        t0 + Duration::from_millis(3000),
    );
    assert_eq!(
        lim.buckets["search"].windows[&(RateScope::Ip, 10)]
            .hits
            .len(),
        3
    );

    // RAII InFlightGuard decrements `in_flight` even on early error return.
    let lim_mtx = Mutex::new(TradeRateLimiter::default());
    {
        let mut g_lim = lim_mtx.lock().unwrap();
        g_lim.begin_in_flight_at("fetch", t0);
        assert_eq!(g_lim.buckets["fetch"].in_flight, 1);
    }
    {
        let _guard = InFlightGuard {
            limiter: &lim_mtx,
            bucket: "fetch",
            active: true,
        };
    }
    assert_eq!(lim_mtx.lock().unwrap().buckets["fetch"].in_flight, 0);
}

#[test]
fn r06_03_04_05_07_to_14_and_typed_fetch_dto_parity() {
    // R06-03: Category-aware stat ID overrides + (Jewel) explicit suffix indexing
    let stats_payload = json!({
        "result": [
            {
                "id": "explicit",
                "entries": [
                    { "id": "explicit.stat_587431675", "text": "#% increased Critical Hit Chance" },
                    { "id": "explicit.stat_2375316951", "text": "#% increased Critical Hit Chance" },
                    { "id": "explicit.stat_2886964002", "text": "#% more Spell Damage" },
                    { "id": "explicit.stat_586295982", "text": "#% more Spell Damage" },
                    { "id": "explicit.stat_3217704906", "text": "#% more Spell Damage" },
                    { "id": "explicit.stat_3984865854", "text": "#% increased Spirit" },
                    { "id": "explicit.stat_1416406066", "text": "#% increased Spirit" },
                    { "id": "explicit.stat_1030153674", "text": "Recover #% of maximum Mana on Kill" },
                    { "id": "explicit.stat_1604736568", "text": "Recover #% of maximum Mana on Kill (Jewel)" },
                    { "id": "explicit.stat_2582079000", "text": "Has # Charm Slot" },
                    { "id": "explicit.stat_554899692", "text": "# Charm Slot (Global)" },
                    { "id": "explicit.stat_interior_plus", "text": "Skills which Reserve Life have +#% Efficiency" },
                    { "id": "explicit.stat_thorns", "text": "# to # Physical Thorns damage" },
                    { "id": "explicit.stat_2250533757", "text": "#% increased Movement Speed" },
                    { "id": "explicit.stat_ms_cond", "text": "#% increased Movement Speed if you haven't been Hit Recently" },
                    { "id": "explicit.stat_3981240776", "text": "+# to Spirit" },
                    { "id": "explicit.stat_spirit_cond", "text": "+# to Spirit while on Low Life" }
                ]
            }
        ]
    });
    let idx = TradeStatsIndex::from_stats_str(&serde_json::to_string(&stats_payload).unwrap())
        .expect("stats parse");
    let id_of = |line: &str, cat: &str| idx.lookup_mod_for_category(line, cat).map(|(id, _)| id);
    assert_eq!(
        id_of("25% increased Critical Hit Chance", "weapon.bow").as_deref(),
        Some("explicit.stat_2375316951")
    );
    assert_eq!(
        id_of("25% increased Critical Hit Chance", "accessory.ring").as_deref(),
        Some("explicit.stat_587431675")
    );
    assert_eq!(
        id_of("30% more Spell Damage", "weapon.wand").as_deref(),
        Some("explicit.stat_586295982")
    );
    assert_eq!(
        id_of("30% more Spell Damage", "armour.focus").as_deref(),
        Some("explicit.stat_3217704906")
    );
    assert_eq!(
        id_of("20% increased Spirit", "armour.chest").as_deref(),
        Some("explicit.stat_1416406066")
    );
    assert_eq!(
        id_of("20% increased Spirit", "weapon.sceptre").as_deref(),
        Some("explicit.stat_3984865854")
    );
    assert_eq!(
        id_of("Recover 2% of maximum Mana on Kill", "jewel").as_deref(),
        Some("explicit.stat_1604736568")
    );
    assert_eq!(
        id_of("Recover 2% of maximum Mana on Kill", "accessory.ring").as_deref(),
        Some("explicit.stat_1030153674")
    );

    // R06-04: (forgemarked) stripped cleanly; R06-07: interior `+#`, `(Global)`, `Charm Slots` plural
    assert_eq!(
        id_of(
            "+25% increased Critical Hit Chance (forgemarked)",
            "weapon.bow"
        )
        .as_deref(),
        Some("explicit.stat_2375316951")
    );
    assert_eq!(
        id_of("Has 2 Charm Slots", "accessory.belt").as_deref(),
        Some("explicit.stat_2582079000")
    );
    assert_eq!(
        id_of(
            "Skills which Reserve Life have 15% Efficiency",
            "accessory.ring"
        )
        .as_deref(),
        Some("explicit.stat_interior_plus")
    );

    // R06-05: Prefix stripping on Normal and Unidentified Unique query.type
    let opts = PriceQueryOptions::default();
    let opts_same_base = PriceQueryOptions {
        same_base: true,
        ..Default::default()
    };
    let norm_sup = "Item Class: Bows\nRarity: Normal\nSuperior Gemini Bow\n--------\nQuality: +12%\n--------\nItem Level: 82\n";
    let q_norm = build_trade_query(
        &parse_item_header(norm_sup),
        &ItemFeatures::from_clipboard_light(norm_sup),
        &[],
        &opts_same_base,
        0,
    );
    assert_eq!(q_norm["query"]["type"], json!("Gemini Bow"));

    let unid_uniq = "Item Class: Belts\nRarity: Unique\nCorrupted Heavy Belt\n--------\nUnidentified\n--------\nCorrupted\n";
    let q_unid = build_trade_query(
        &parse_item_header(unid_uniq),
        &ItemFeatures::from_clipboard_light(unid_uniq),
        &[],
        &opts,
        0,
    );
    assert_eq!(q_unid["query"]["type"], json!("Heavy Belt"));

    // R06-08/09/10: Generic `A to B` midpoint, Alt+Ctrl+C duplicate stat aggregation,
    // and unconditional-only explicit_ms_sum / explicit_spirit_sum
    let adv_boots = "\
Item Class: Boots
Rarity: Rare
Test Step
Silk Slippers
--------
Item Level: 82
--------
{ Prefix Modifier \"A\" }
10 to 20 Physical Thorns damage
{ Prefix Modifier \"B\" }
+15(10-20) to Spirit
{ Prefix Modifier \"C\" }
+25(20-30) to Spirit
{ Suffix Modifier \"D\" }
+40 to Spirit while on Low Life
20% increased Movement Speed if you haven't been Hit Recently";
    let adv_hdr = parse_item_header(adv_boots);
    let adv_feat = ItemFeatures::from_clipboard_light(adv_boots);
    let filters = build_default_filters(adv_boots, &adv_hdr, &adv_feat, &idx, &opts);
    let thorns = filters.iter().find(|f| f.id == "explicit.stat_thorns");
    assert!(
        thorns.is_some_and(|f| (f.item_value - 15.0).abs() < 1e-6),
        "expected midpoint 15.0 for `10 to 20 Physical Thorns damage`, got {thorns:?}"
    );
    let spirit_filters: Vec<_> = filters
        .iter()
        .filter(|f| f.id == "explicit.stat_3981240776")
        .collect();
    assert_eq!(
        spirit_filters.len(),
        1,
        "duplicate Alt+Ctrl+C stat_ids must aggregate"
    );
    assert!(
        (spirit_filters[0].item_value - 40.0).abs() < 1e-6,
        "aggregated +15 and +25 Spirit must equal 40.0, got {}",
        spirit_filters[0].item_value
    );

    // R06-14 & P04-02: TradeRateLimiter remaining_cooldown_secs_at & has_burst_headroom_at
    let t0 = Instant::now();
    let mut lim = TradeRateLimiter::default();
    assert!(lim.has_burst_headroom_at("fetch", 2, t0));
    lim.update_from_headers_with_start(
        "fetch",
        429,
        &[("Retry-After".to_string(), "18".to_string())],
        t0,
        t0,
    );
    assert_eq!(lim.remaining_cooldown_secs_at("fetch", t0), Some(19));
    assert!(!lim.has_burst_headroom_at("fetch", 2, t0));

    // P04-07: Typed fetch DTO matches untyped parse_trade_listing identically
    let entry_val = json!({
        "id": "abc123",
        "listing": {
            "method": "instant",
            "indexed": "2026-12-20T12:00:00Z",
            "account": { "name": "SellerOne", "online": { "status": "online" } },
            "price": { "amount": 2.5, "currency": "divine" }
        },
        "item": {
            "name": "Dusk Stride",
            "baseType": "Silk Slippers",
            "ilvl": 82,
            "frameType": 2,
            "identified": true,
            "properties": [{ "name": "Energy Shield", "values": [["145", 1]] }],
            "explicitMods": ["30% increased Movement Speed", "+92 to maximum Life"],
            "extended": { "category": "armour", "subcategories": ["boots"] }
        }
    });
    let fetch_body = serde_json::to_string(&json!({ "result": [entry_val] })).unwrap();
    let rates_map = HashMap::from([("divine".to_string(), 300.0), ("exalted".to_string(), 1.0)]);
    let now_s = 1_797_771_600i64;
    let via_val = parse_trade_listing(&entry_val, "armour.boots", &rates_map, 300.0, now_s)
        .expect("parse_trade_listing");
    let mut via_dto = Vec::new();
    parse_trade_fetch_body_into(
        &fetch_body,
        "armour.boots",
        &rates_map,
        300.0,
        now_s,
        &mut via_dto,
    );
    assert_eq!(via_dto.len(), 1);
    assert!((via_dto[0].price_ex - via_val.price_ex).abs() < 1e-9);
    assert_eq!(via_dto[0].is_instant, via_val.is_instant);
    assert_eq!(via_dto[0].seller_hash, via_val.seller_hash);
    assert_eq!(
        via_dto[0]
            .features
            .v3_pred
            .as_ref()
            .unwrap()
            .nat_q50_ln
            .to_bits(),
        via_val
            .features
            .v3_pred
            .as_ref()
            .unwrap()
            .nat_q50_ln
            .to_bits()
    );
}

#[test]
fn p05_01_02_fetch_dto_php_quirks_fallback_and_out_of_order_rate_limit() {
    let rates_map = HashMap::from([("divine".to_string(), 300.0), ("exalted".to_string(), 1.0)]);
    let now_s = 1_797_771_600i64;

    // 1A: Exotic valid GGG/PHP shapes (object category, PHP [] on extended/online, explicit nulls,
    // numeric property values) deserialize directly via the fast typed DTO without dropping!
    let php_body = serde_json::to_string(&json!({
        "result": [
            null,
            {
                "id": "php_quirk_1",
                "listing": {
                    "method": "instant",
                    "instant_buyout": null,
                    "indexed": "2026-12-20T12:00:00Z",
                    "account": { "name": "PhpSeller", "online": [] },
                    "price": { "amount": 2, "currency": "divine" }
                },
                "item": {
                    "name": "Dusk Stride",
                    "baseType": "Silk Slippers",
                    "ilvl": 82,
                    "frameType": 2,
                    "identified": true,
                    "corrupted": null,
                    "fractured": null,
                    "category": { "armour": ["boots"] },
                    "extended": [],
                    "sockets": [null, { "type": "S", "attr": false }],
                    "properties": [
                        { "name": "Energy Shield", "values": [[145, 1]] },
                        { "name": null, "values": [42, null] }
                    ],
                    "explicitMods": [null, "30% increased Movement Speed", "+92 to maximum Life"]
                }
            }
        ]
    }))
    .unwrap();
    assert!(
        serde_json::from_str::<TradeFetchResponseDto<'_>>(&php_body).is_ok(),
        "typed TradeFetchResponseDto must directly handle object category, PHP [], null, and numeric property values"
    );
    let mut php_out = Vec::new();
    parse_trade_fetch_body_into(&php_body, "", &rates_map, 300.0, now_s, &mut php_out);
    assert_eq!(php_out.len(), 1);
    assert_eq!(php_out[0].features.category, "armour.boots");
    assert!((php_out[0].features.es - 145.0).abs() < 1e-6);
    assert!((php_out[0].features.move_speed - 30.0).abs() < 1e-6);
    assert!((php_out[0].features.life - 92.0).abs() < 1e-6);
    assert_eq!(php_out[0].features.sockets, 1);
    assert!(php_out[0].is_online && !php_out[0].is_afk);
    assert!((php_out[0].price_ex - 600.0).abs() < 1e-6);

    // 1B: If one listing in a batch has an unexpected scalar type that breaks the typed DTO,
    // `parse_trade_fetch_body_into` falls back to serde_json::Value + parse_trade_listing
    // instead of silently dropping the entire batch!
    let fallback_body = serde_json::to_string(&json!({
        "result": [
            {
                "id": "weird_fee",
                "listing": {
                    "fee": "not_a_u64",
                    "indexed": "2026-12-20T12:00:00Z",
                    "account": { "name": "SellerA", "online": { "status": "online" } },
                    "price": { "amount": 50, "currency": "exalted" }
                },
                "item": {
                    "baseType": "Silk Slippers",
                    "ilvl": 80,
                    "frameType": 2,
                    "identified": true,
                    "explicitMods": ["25% increased Movement Speed"]
                }
            },
            {
                "id": "normal_2",
                "listing": {
                    "method": "instant",
                    "indexed": "2026-12-20T12:00:00Z",
                    "account": { "name": "SellerB", "online": { "status": "online" } },
                    "price": { "amount": 1, "currency": "divine" }
                },
                "item": {
                    "baseType": "Silk Slippers",
                    "ilvl": 82,
                    "frameType": 2,
                    "identified": true,
                    "explicitMods": ["30% increased Movement Speed"]
                }
            }
        ]
    }))
    .unwrap();
    assert!(
        serde_json::from_str::<TradeFetchResponseDto<'_>>(&fallback_body).is_err(),
        "test fixture must exercise the Value fallback branch"
    );
    let mut fb_out = Vec::new();
    parse_trade_fetch_body_into(
        &fallback_body,
        "armour.boots",
        &rates_map,
        300.0,
        now_s,
        &mut fb_out,
    );
    assert_eq!(
        fb_out.len(),
        2,
        "Value fallback must preserve all valid listings in the batch"
    );
    assert!((fb_out[0].price_ex - 50.0).abs() < 1e-6);
    assert!((fb_out[1].price_ex - 300.0).abs() < 1e-6);

    // 2: Out-of-order parallel /fetch responses must NOT inject phantom hits!
    // Batch 1 & Batch 2 start in parallel (hits=2, in_flight=2). Batch 2 finishes first
    // reporting server state 2:5:0 while Batch 1 is still in flight (in_flight=1).
    // `win.hits.len()` MUST stay 2 (NOT 3)!
    let t0 = Instant::now();
    let mut lim = TradeRateLimiter::default();
    let prime_hdrs = vec![
        ("X-Rate-Limit-Ip".to_string(), "10:5:60".to_string()),
        ("X-Rate-Limit-Ip-State".to_string(), "0:5:0".to_string()),
    ];
    lim.update_from_headers_with_start("fetch", 200, &prime_hdrs, t0, t0);

    let t_b1_start = t0 + Duration::from_secs(10);
    let t_b2_start = t_b1_start + Duration::from_millis(5);
    lim.begin_in_flight_at("fetch", t_b1_start);
    lim.begin_in_flight_at("fetch", t_b2_start);

    let t_b2_done = t_b2_start + Duration::from_millis(120);
    lim.finish_in_flight("fetch");
    let b2_hdrs = vec![
        ("X-Rate-Limit-Ip".to_string(), "10:5:60".to_string()),
        ("X-Rate-Limit-Ip-State".to_string(), "2:5:0".to_string()),
    ];
    lim.update_from_headers_with_start("fetch", 200, &b2_hdrs, t_b2_start, t_b2_done);
    let hits_after_b2 = lim.buckets["fetch"].windows[&(RateScope::Ip, 5)].hits.len();
    assert_eq!(
        hits_after_b2, 2,
        "Batch 2 finishing before Batch 1 must leave win.hits.len() == 2 (not 3)"
    );

    let t_b1_done = t_b2_done + Duration::from_millis(80);
    lim.finish_in_flight("fetch");
    let b1_hdrs = vec![
        ("X-Rate-Limit-Ip".to_string(), "10:5:60".to_string()),
        ("X-Rate-Limit-Ip-State".to_string(), "1:5:0".to_string()),
    ];
    lim.update_from_headers_with_start("fetch", 200, &b1_hdrs, t_b1_start, t_b1_done);
    let hits_after_b1 = lim.buckets["fetch"].windows[&(RateScope::Ip, 5)].hits.len();
    assert_eq!(
        hits_after_b1, 2,
        "Batch 1 arriving out-of-order after Batch 2 must preserve win.hits.len() == 2"
    );
}

#[test]
fn trade_query_and_listing_urls_encode_exact_search_and_seller() {
    let payload = json!({
        "query": {
            "status": { "option": "available" },
            "stats": [{ "type": "and", "filters": [] }]
        },
        "sort": { "price": "asc" }
    });
    let q_url = build_trade_query_web_url("Conquerors of Wraeclast", &payload, Some("H4sIabc="));
    assert!(
        q_url.starts_with(
            "https://www.pathofexile.com/trade2/search/poe2/Conquerors%20of%20Wraeclast?q=%7B"
        ),
        "expected ?q= JSON URL, got {q_url}"
    );
    assert!(poe2_core::url::is_safe_open_url(&q_url));

    // Rare listing URL omits `name` (only Unique names are accepted by GGG Trade2) and locks seller+type+ilvl+price
    let rare_url = build_trade_listing_web_url(
        "Conquerors of Wraeclast",
        "ExileSeller#1234",
        "Superior Waxed Jacket",
        None,
        32,
        true,
        1.0,
        "divine",
    )
    .expect("rare listing URL");
    assert!(poe2_core::url::is_safe_open_url(&rare_url));
    let (_, q_enc) = rare_url.split_once("?q=").unwrap();
    let mut dec_bytes = Vec::with_capacity(q_enc.len());
    let qb = q_enc.as_bytes();
    let mut qi = 0;
    while qi < qb.len() {
        if qb[qi] == b'%' && qi + 2 < qb.len() {
            let hex = std::str::from_utf8(&qb[qi + 1..qi + 3]).unwrap();
            dec_bytes.push(u8::from_str_radix(hex, 16).unwrap());
            qi += 3;
        } else {
            dec_bytes.push(qb[qi]);
            qi += 1;
        }
    }
    let decoded = String::from_utf8(dec_bytes).unwrap();
    let parsed: Value = serde_json::from_str(&decoded).unwrap();
    assert_eq!(parsed["query"]["status"]["option"], "any");
    assert_eq!(parsed["query"]["type"], "Waxed Jacket");
    assert!(parsed["query"].get("name").is_none());
    assert_eq!(
        parsed["query"]["filters"]["trade_filters"]["filters"]["account"]["input"],
        "ExileSeller#1234"
    );
    assert_eq!(
        parsed["query"]["filters"]["trade_filters"]["filters"]["price"]["option"],
        "divine"
    );
    assert_eq!(
        parsed["query"]["filters"]["trade_filters"]["filters"]["price"]["min"],
        1
    );
    assert_eq!(
        parsed["query"]["filters"]["type_filters"]["filters"]["ilvl"]["min"],
        32
    );
    assert_eq!(
        parsed["query"]["filters"]["misc_filters"]["filters"]["corrupted"]["option"],
        "true"
    );

    // Unique listing URL preserves Unique `name` + `type`
    let uniq_url = build_trade_listing_web_url(
        "Standard",
        "Seller#9",
        "Heavy Belt",
        Some("Headhunter"),
        80,
        false,
        50.0,
        "divine",
    )
    .expect("unique listing URL");
    assert!(poe2_core::url::is_safe_open_url(&uniq_url));
    assert!(uniq_url.contains("Headhunter"));

    // `H4sI...=` padded query IDs pass is_safe_open_url too
    assert!(poe2_core::url::is_safe_open_url(
        "https://www.pathofexile.com/trade2/search/poe2/Standard/H4sIAAAAAAAAA3WPwYrDMA=="
    ));
}

#[test]
fn trade_api_error_is_cancelled_display_and_sources() {
    use std::error::Error as _;

    let cancelled = TradeApiError::Cancelled;
    assert!(cancelled.is_cancelled());
    assert!(cancelled.source().is_none());

    let limited = TradeApiError::RateLimited {
        retry_after_secs: 15,
    };
    assert!(!limited.is_cancelled());
    assert_eq!(
        limited.to_string(),
        "GGG Trade rate-limited (retry in 15s, or use Open on Trade)"
    );

    let transport = TradeApiError::from(std::io::Error::new(
        std::io::ErrorKind::NotFound,
        "curl missing",
    ));
    assert!(!transport.is_cancelled());
    assert!(transport.source().is_some());

    let json_err = TradeApiError::from(serde_json::from_str::<Value>("{bad").unwrap_err());
    assert!(matches!(json_err, TradeApiError::Json(_)));
    assert!(json_err.source().is_some());
}

#[test]
fn r6_1_currency_to_exalted_prioritizes_exalted_and_divine_over_rates_map() {
    let now_ep = parse_iso8601_utc_epoch("2026-12-22T12:00:00Z").unwrap();
    let mut poisoned_rates = HashMap::new();
    poisoned_rates.insert("exalted".to_string(), 99.0);
    poisoned_rates.insert("divine".to_string(), 200.0);
    poisoned_rates.insert("chaos".to_string(), 12.0);

    let make_entry = |amount: f64, currency: &str| {
        json!({
            "listing": {
                "indexed": "2026-12-22T11:00:00Z",
                "price": { "amount": amount, "currency": currency },
                "account": { "name": "Seller#1", "online": { "status": "online" } }
            },
            "item": {
                "baseType": "Heavy Belt",
                "ilvl": 80,
                "frameType": 2,
                "identified": true,
                "explicitMods": ["+80 to maximum Life"]
            }
        })
    };

    // Exalted always equals 1.0 even if `rates_in_ex` contains a poisoned `"exalted"` entry.
    let ex_listing = parse_trade_listing(
        &make_entry(25.0, "exalted"),
        "accessory.belt",
        &poisoned_rates,
        350.0,
        now_ep,
    )
    .expect("exalted listing");
    assert!((ex_listing.price_ex - 25.0).abs() < 1e-6);

    // Divine prefers finite positive `divine_ex` (350.0) BEFORE stale `rates_in_ex["divine"]` (200.0).
    let div_listing = parse_trade_listing(
        &make_entry(2.0, "divine"),
        "accessory.belt",
        &poisoned_rates,
        350.0,
        now_ep,
    )
    .expect("divine listing");
    assert!((div_listing.price_ex - 700.0).abs() < 1e-6);

    // When `divine_ex` is invalid (0.0 / NaN), falls back to `rates_in_ex["divine"]` (200.0).
    let div_fallback = parse_trade_listing(
        &make_entry(2.0, "div"),
        "accessory.belt",
        &poisoned_rates,
        0.0,
        now_ep,
    )
    .expect("div fallback listing");
    assert!((div_fallback.price_ex - 400.0).abs() < 1e-6);

    // When both `divine_ex` and `rates_in_ex["divine"]` are absent/invalid, falls back to 100.0.
    let div_default = parse_trade_listing(
        &make_entry(2.0, "divine"),
        "accessory.belt",
        &HashMap::new(),
        f64::NAN,
        now_ep,
    )
    .expect("div default listing");
    assert!((div_default.price_ex - 200.0).abs() < 1e-6);
}

#[test]
fn r6_3_and_r6_4_charm_slots_anchor_in_phase1_and_neutral_tag_stripping() {
    let stats_json = json!({
        "result": [
            {
                "id": "explicit",
                "entries": [
                    { "id": "explicit.stat_3299347043", "text": "+# to maximum Life" },
                    { "id": "explicit.stat_3372524247", "text": "+#% to Fire Resistance" },
                    { "id": "explicit.stat_4220027924", "text": "+#% to Cold Resistance" },
                    { "id": "explicit.stat_2923486259", "text": "+#% to Chaos Resistance" },
                    { "id": "explicit.stat_4080418644", "text": "+# to Strength" },
                    { "id": "explicit.stat_3981240776", "text": "+# to Spirit" }
                ]
            },
            {
                "id": "implicit",
                "entries": [
                    { "id": "implicit.stat_2582079000", "text": "Has # Charm Slot" }
                ]
            },
            {
                "id": "pseudo",
                "entries": [
                    { "id": "pseudo.pseudo_total_life", "text": "+# total maximum Life" },
                    { "id": "pseudo.pseudo_total_elemental_resistance", "text": "+#% total Elemental Resistance" },
                    { "id": "pseudo.pseudo_total_chaos_resistance", "text": "+#% total Chaos Resistance" },
                    { "id": "pseudo.pseudo_total_attributes", "text": "+# total to Attributes" }
                ]
            }
        ]
    });
    let stats_idx = TradeStatsIndex::from_stats_json(&stats_json).expect("stats");

    // R6-3 + R6-4: 3-Charm-Slot belt with `(implicit) (unscalable)` and 4 high-signal flex stats
    // that would previously fill all 3 auto-enabled slots in Phase 2 and starve Charm Slots!
    let belt_text = "\
Item Class: Belts
Rarity: Rare
Bramble Bind
Fine Belt
--------
Item Level: 82
--------
Has 3 Charm Slots (implicit) (unscalable)
--------
+110 to maximum Life
+42% to Fire Resistance
+40% to Cold Resistance
+25% to Chaos Resistance
+35 to Strength";
    let hdr = parse_item_header(belt_text);
    let feats = ItemFeatures::from_clipboard_with_header(belt_text, &hdr);
    let filters = build_default_filters(
        belt_text,
        &hdr,
        &feats,
        &stats_idx,
        &PriceQueryOptions::default(),
    );
    let charm = filters
        .iter()
        .find(|f| f.id == "implicit.stat_2582079000")
        .expect("charm slots implicit filter must exist");
    assert!(
        charm.enabled && charm.is_anchor,
        "Has 3 Charm Slots (implicit) must be auto-enabled as a Phase 1 anchor"
    );
    assert_eq!(charm.min_value, Some(3.0));

    // R6-4: `(rune) (augmented)` and `(enchant) (mutated)` must NOT leak into explicit mods/anchors.
    let chest_text = "\
Item Class: Body Armours
Rarity: Rare
Soul Mantle
Expert Hexer's Robe
--------
Energy Shield: 120
--------
Item Level: 82
--------
+35 to Spirit (enchant) (mutated)
+30% to Fire Resistance (rune) (augmented)
+40% to Cold Resistance (rune) (scourged) (unmet)
--------
+70 to maximum Life";
    let chdr = parse_item_header(chest_text);
    let cfeats = ItemFeatures::from_clipboard_with_header(chest_text, &chdr);
    let cfilters = build_default_filters(
        chest_text,
        &chdr,
        &cfeats,
        &stats_idx,
        &PriceQueryOptions::default(),
    );
    assert!(
        !cfilters.iter().any(|f| f.id == "explicit.stat_3981240776"),
        "(enchant) (mutated) Spirit must not be treated as an explicit mod or anchor"
    );
    assert!(
        !cfilters.iter().any(|f| f.id == "explicit.stat_3372524247"),
        "(rune) (augmented) Fire Res must not be treated as an explicit mod"
    );
    assert!(
        !cfilters.iter().any(|f| f.id == "explicit.stat_4220027924"),
        "(rune) (scourged) (unmet) Cold Res must not be treated as an explicit mod"
    );
}

#[test]
fn r6_5_offensive_slot_defers_explicit_life_and_res_until_after_offensive_mods() {
    let stats_json = json!({
        "result": [
            {
                "id": "explicit",
                "entries": [
                    { "id": "explicit.stat_3299347043", "text": "+# to maximum Life" },
                    { "id": "explicit.stat_3372524247", "text": "+#% to Fire Resistance" },
                    { "id": "explicit.stat_2923486259", "text": "+#% to Chaos Resistance" },
                    { "id": "explicit.stat_gain_extra_cold", "text": "Gain #% of Damage as Extra Cold Damage" },
                    { "id": "explicit.stat_bow_dmg", "text": "#% increased Damage with Bow Skills" },
                    { "id": "explicit.stat_proj_spd", "text": "#% increased Projectile Speed" }
                ]
            },
            {
                "id": "pseudo",
                "entries": [
                    { "id": "pseudo.pseudo_total_life", "text": "+# total maximum Life" },
                    { "id": "pseudo.pseudo_total_elemental_resistance", "text": "+#% total Elemental Resistance" },
                    { "id": "pseudo.pseudo_total_chaos_resistance", "text": "+#% total Chaos Resistance" }
                ]
            }
        ]
    });
    let stats_idx = TradeStatsIndex::from_stats_json(&stats_json).expect("stats");

    // Quiver (offensive slot) with defensive explicit Life/Fire/Chaos Res (priority 70)
    // AND offensive mods (`Gain ... as Extra` priority 60, `Projectile Speed` priority 68).
    let quiver_text = "\
Item Class: Quivers
Rarity: Rare
Viper Quill
Primed Quiver
--------
Item Level: 82
--------
+95 to maximum Life
+38% to Fire Resistance
+24% to Chaos Resistance
Gain 14% of Damage as Extra Cold Damage
28% increased Projectile Speed";
    let hdr = parse_item_header(quiver_text);
    let feats = ItemFeatures::from_clipboard_with_header(quiver_text, &hdr);
    let filters = build_default_filters(
        quiver_text,
        &hdr,
        &feats,
        &stats_idx,
        &PriceQueryOptions::default(),
    );
    let enabled_ids: Vec<&str> = filters
        .iter()
        .filter(|f| f.enabled)
        .map(|f| f.id.as_str())
        .collect();
    assert!(
        enabled_ids.contains(&"explicit.stat_gain_extra_cold")
            && enabled_ids.contains(&"explicit.stat_proj_spd"),
        "offensive explicit mods must outrank defensive explicit life/res on offensive slots; got {enabled_ids:?}"
    );
    assert!(
        !enabled_ids.contains(&"explicit.stat_3299347043")
            && !enabled_ids.contains(&"explicit.stat_3372524247")
            && !enabled_ids.contains(&"explicit.stat_2923486259"),
        "single defensive explicit life/res must not steal slots from offensive mods; got {enabled_ids:?}"
    );
    // Remaining 3rd slot is backfilled with deferred pseudo_life!
    assert!(
        enabled_ids.contains(&"pseudo.pseudo_total_life"),
        "deferred pseudo_life should backfill remaining slot on offensive item; got {enabled_ids:?}"
    );
}

#[test]
fn r6_6_high_ilvl_normal_crafting_base_skips_white_equip_anchors_and_anchors_ilvl() {
    let stats_idx = TradeStatsIndex::builtin_fallback();

    // High-ES Normal iLv 82 Body Armour crafting base: must NOT anchor white `equip.es`,
    // and MUST unconditionally enable `type.ilvl` as an anchor!
    let robe_text = "\
Item Class: Body Armours
Rarity: Normal
Expert Hexer's Robe
--------
Energy Shield: 310
--------
Item Level: 82";
    let hdr = parse_item_header(robe_text);
    let feats = ItemFeatures::from_clipboard_with_header(robe_text, &hdr);
    let filters = build_default_filters(
        robe_text,
        &hdr,
        &feats,
        &stats_idx,
        &PriceQueryOptions::default(),
    );
    assert!(
        !filters.iter().any(|f| f.id == "equip.es" && f.enabled),
        "Normal iLv 82 crafting base must skip white equip.es anchor"
    );
    let ilvl_f = filters
        .iter()
        .find(|f| f.id == "type.ilvl")
        .expect("type.ilvl filter");
    assert!(
        ilvl_f.enabled && ilvl_f.is_anchor,
        "Normal iLv >= 75 crafting base must unconditionally auto-enable type.ilvl as anchor"
    );
    assert_eq!(ilvl_f.min_value, Some(82.0));

    // Normal iLv 82 Belt with 2 Charm Slots implicit: BOTH Charm Slots AND type.ilvl anchored!
    let belt_stats = TradeStatsIndex::from_stats_json(&json!({
        "result": [
            { "id": "explicit", "entries": [{ "id": "explicit.stat_3299347043", "text": "+# to maximum Life" }] },
            { "id": "implicit", "entries": [{ "id": "implicit.stat_2582079000", "text": "Has # Charm Slot" }] }
        ]
    }))
    .expect("stats");
    let belt_text = "\
Item Class: Belts
Rarity: Normal
Heavy Belt
--------
Item Level: 82
--------
Has 2 Charm Slots (implicit)";
    let bhdr = parse_item_header(belt_text);
    let bfeats = ItemFeatures::from_clipboard_with_header(belt_text, &bhdr);
    let bfilters = build_default_filters(
        belt_text,
        &bhdr,
        &bfeats,
        &belt_stats,
        &PriceQueryOptions::default(),
    );
    let b_ilvl = bfilters
        .iter()
        .find(|f| f.id == "type.ilvl")
        .expect("belt type.ilvl");
    assert!(b_ilvl.enabled && b_ilvl.is_anchor);
    let b_charm = bfilters
        .iter()
        .find(|f| f.id == "implicit.stat_2582079000")
        .expect("belt charm slots");
    assert!(b_charm.enabled && b_charm.is_anchor);
}

#[test]
fn r6_7_rate_limiter_uses_pivot_hit_when_hits_exceed_safe_limit() {
    let mut lim = TradeRateLimiter::default();
    let t0 = Instant::now();
    // Default "search" has (5, 10) -> safe_limit = 3, period = 10s.
    // Push 5 hits at t0, t0+1s, t0+2s, t0+5s, t0+6s.
    // To drop below safe_limit (3), we need len <= 2, so hits[0..=2] must expire!
    // Pivot index is `5 - 3 = 2` (timestamp `t0 + 2s`).
    for &sec in &[0u64, 1, 2, 5, 6] {
        lim.record_request_at("search", t0 + Duration::from_secs(sec));
    }
    let err = lim
        .check_allowed_at("search", t0 + Duration::from_secs(8))
        .expect_err("must be rate limited");
    match err {
        TradeApiError::RateLimited { retry_after_secs } => {
            // `10s - (8s - 2s) = 4s` (NOT `10s - (8s - 0s) = 2s` from front()!)
            assert_eq!(retry_after_secs, 4);
        }
        other => panic!("expected RateLimited, got {other:?}"),
    }

    // P4-11: `try_begin_in_flight_at` atomically checks, records, and increments in_flight.
    let t_clear = t0 + Duration::from_secs(13);
    lim.try_begin_in_flight_at("search", t_clear)
        .expect("allowed after pivot expiry");
    assert_eq!(lim.buckets.get("search").unwrap().in_flight, 1);
    lim.finish_in_flight("search");
    assert_eq!(lim.buckets.get("search").unwrap().in_flight, 0);
}

#[test]
fn r6_8_search_relaxation_and_empty_ids_propagate_cancellation() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let stats_idx = TradeStatsIndex::builtin_fallback();
    let rates = HashMap::new();
    let limiter = Mutex::new(TradeRateLimiter::default());
    let text = "\
Item Class: Boots
Rarity: Rare
Gale Stride
Expert Silk Slippers
--------
Item Level: 82
--------
30% increased Movement Speed
+85 to maximum Life";
    let hdr = parse_item_header(text);
    let feats = ItemFeatures::from_clipboard_with_header(text, &hdr);
    let opts = PriceQueryOptions::default();
    let base_filters = build_default_filters(text, &hdr, &feats, &stats_idx, &opts);

    // Case 1: Relaxation POST returns `Err(TradeApiError::Cancelled)` -> MUST propagate!
    let cancelled = AtomicBool::new(false);
    let cancel_cb = || cancelled.load(Ordering::SeqCst);
    let ctx = TradeSearchContext {
        league: "Standard",
        rates_in_ex: &rates,
        divine_ex: 300.0,
        stats_idx: &stats_idx,
        limiter: &limiter,
        is_cancelled: Some(&cancel_cb),
    };
    let mut call_num = 0usize;
    let res1 = execute_search_with_relaxation(
        &hdr,
        &feats,
        &base_filters,
        base_filters.clone(),
        &opts,
        &ctx,
        "https://example.invalid/search",
        "{}".to_string(),
        |_url, _body| {
            call_num += 1;
            if call_num == 1 {
                Ok(HttpResponse {
                    status: 200,
                    headers: Vec::new(),
                    body: r#"{"id":"Qid123","result":["id1"],"total":1}"#.to_string(),
                })
            } else {
                Err(TradeApiError::Cancelled)
            }
        },
    );
    assert!(
        matches!(res1, Err(TradeApiError::Cancelled)),
        "relaxation Cancelled must propagate instead of falling back to Step 0"
    );

    // Case 2: Cancelled before early `ids.is_empty()` return (no relaxation due to custom_filters).
    let opts_custom = PriceQueryOptions {
        custom_filters: Some(base_filters.clone()),
        ..PriceQueryOptions::default()
    };
    let cancelled2 = AtomicBool::new(false);
    let cancel_cb2 = || cancelled2.load(Ordering::SeqCst);
    let ctx2 = TradeSearchContext {
        league: "Standard",
        rates_in_ex: &rates,
        divine_ex: 300.0,
        stats_idx: &stats_idx,
        limiter: &limiter,
        is_cancelled: Some(&cancel_cb2),
    };
    let res2 = execute_search_with_relaxation(
        &hdr,
        &feats,
        &base_filters,
        base_filters.clone(),
        &opts_custom,
        &ctx2,
        "https://example.invalid/search",
        "{}".to_string(),
        |_url, _body| {
            cancelled2.store(true, Ordering::SeqCst);
            Ok(HttpResponse {
                status: 200,
                headers: Vec::new(),
                body: r#"{"id":"QidEmpty","result":[],"total":0}"#.to_string(),
            })
        },
    );
    assert!(
        matches!(res2, Err(TradeApiError::Cancelled)),
        "cancellation before empty-result early return must propagate Cancelled"
    );
}

#[test]
fn r6_9_flask_and_charm_duration_disambiguation() {
    let idx = TradeStatsIndex::builtin_fallback();
    assert_eq!(
        idx.lookup_mod_for_category("25% increased Duration", "flask.charm")
            .map(|(id, _)| id),
        Some("explicit.stat_2541588185".to_string())
    );
    assert_eq!(
        idx.lookup_mod_for_category("25% increased Duration", "flask.life")
            .map(|(id, _)| id),
        Some("explicit.stat_1256719186".to_string())
    );
    assert_eq!(
        idx.lookup_mod_for_category("25% increased Duration", "flask")
            .map(|(id, _)| id),
        Some("explicit.stat_1256719186".to_string())
    );
}

#[test]
fn r6_10_empty_stats_rejected_and_explicit_group_tracked() {
    let empty_str = r#"{"result":[{"id":"explicit","entries":[]}]}"#;
    let empty_val: Value = serde_json::from_str(empty_str).unwrap();
    assert!(TradeStatsIndex::from_stats_str(empty_str).is_none());
    assert!(TradeStatsIndex::from_stats_json(&empty_val).is_none());

    let pseudo_only_str = r#"{"result":[{"id":"pseudo","entries":[{"id":"pseudo.pseudo_total_life","text":"+# total maximum Life"}]}]}"#;
    let pseudo_only_val: Value = serde_json::from_str(pseudo_only_str).unwrap();
    let idx_s = TradeStatsIndex::from_stats_str(pseudo_only_str).expect("pseudo-only str");
    let idx_v = TradeStatsIndex::from_stats_json(&pseudo_only_val).expect("pseudo-only val");
    assert!(!idx_s.has_explicit_group());
    assert!(!idx_v.has_explicit_group());

    // Single-pass streaming also handles explicit-first before rune/implicit AND reversed key order.
    let explicit_first = r##"{"result":[
        {"entries":[{"id":"explicit.stat_3981240776","text":"+# to Spirit"}],"id":"explicit"},
        {"id":"rune","entries":[{"id":"rune.stat_3981240776","text":"# to Spirit"}]}
    ]}"##;
    let idx_ef = TradeStatsIndex::from_stats_str(explicit_first).expect("explicit first");
    assert!(idx_ef.has_explicit_group());
    assert_eq!(
        idx_ef.lookup_mod("30 to Spirit").map(|(id, _)| id),
        Some("explicit.stat_3981240776".to_string())
    );
}

#[test]
fn r6_11_iso8601_strict_digit_and_timezone_validation() {
    let base = parse_iso8601_utc_epoch("2026-12-22T12:00:00Z").expect("base");
    // Valid +HH, -HH, +HHMM, +HH:MM
    assert_eq!(
        parse_iso8601_utc_epoch("2026-12-22T14:00:00+02"),
        Some(base)
    );
    assert_eq!(
        parse_iso8601_utc_epoch("2026-12-22T07:00:00-05"),
        Some(base)
    );
    assert_eq!(
        parse_iso8601_utc_epoch("2026-12-22T14:30:00+0230"),
        Some(base)
    );
    assert_eq!(
        parse_iso8601_utc_epoch("2026-12-22T06:30:00-05:30"),
        Some(base)
    );
    // Reject out-of-range tz_h / tz_m
    assert_eq!(parse_iso8601_utc_epoch("2026-12-22T12:00:00+24:00"), None);
    assert_eq!(parse_iso8601_utc_epoch("2026-12-22T12:00:00+01:60"), None);
    assert_eq!(parse_iso8601_utc_epoch("2026-12-22T12:00:00-2500"), None);
    // Reject unrecognized tz suffixes, trailing junk, empty fractional dot, signed date digits
    assert_eq!(parse_iso8601_utc_epoch("2026-12-22T12:00:00PST"), None);
    assert_eq!(parse_iso8601_utc_epoch("2026-12-22T12:00:00+02:00Z"), None);
    assert_eq!(parse_iso8601_utc_epoch("2026-12-22T12:00:00+5"), None);
    assert_eq!(parse_iso8601_utc_epoch("2026-12-22T12:00:00.Z"), None);
    assert_eq!(parse_iso8601_utc_epoch("2026-+1-22T12:00:00Z"), None);
}

#[test]
fn p4_8_parse_curl_http_response_owned_retains_only_rate_limit_headers() {
    let raw = b"HTTP/1.1 100 Continue\r\n\r\nHTTP/2 200 \r\ndate: Mon, 28 Dec 2026 00:00:00 GMT\r\nx-rate-limit-ip: 5:10:60\r\nx-rate-limit-ip-state: 1:10:0\r\ncontent-type: application/json\r\nretry-after: 3\r\n\r\n{\"ok\":true}\n\nbody".to_vec();
    let resp = parse_curl_http_response_owned(raw).expect("owned parse");
    assert_eq!(resp.status, 200);
    assert_eq!(resp.body, "{\"ok\":true}\n\nbody");
    assert_eq!(resp.headers.len(), 3);
    assert!(
        resp.headers
            .iter()
            .all(|(k, _)| k.eq_ignore_ascii_case("x-rate-limit-ip")
                || k.eq_ignore_ascii_case("x-rate-limit-ip-state")
                || k.eq_ignore_ascii_case("retry-after"))
    );
}

#[test]
fn phoenix_grasp_default_filters_skip_subthreshold_life_and_keep_endgame_gloves() {
    let idx = TradeStatsIndex::builtin_fallback();
    let opts = PriceQueryOptions::default();

    // Exact Phoenix Grasp clipboard: +23 maximum Life is below the 30.0 pseudo_life threshold
    // and MUST stay unchecked under "Edit all" rather than bypassing via raw explicit Life.
    let phoenix = "\
Item Class: Gloves
Rarity: Rare
Phoenix Grasp
Rope Cuffs
--------
Armour: 14 (augmented)
Energy Shield: 7 (augmented)
--------
Requirements:
Level: 8
--------
Item Level: 11
--------
10% increased Armour and Energy Shield
Adds 2 to 3 Fire damage to Attacks
+23 to maximum Life
+1 to Level of all Melee Skills
+12 to Dexterity
";
    let p_hdr = parse_item_header(phoenix);
    let p_feat = ItemFeatures::from_clipboard(phoenix);
    let p_filters = build_default_filters(phoenix, &p_hdr, &p_feat, &idx, &opts);
    assert!(
        p_filters
            .iter()
            .any(|f| f.enabled && f.label.to_ascii_lowercase().contains("melee skills")),
        "Phoenix Grasp must auto-enable +1 Melee Skills anchor: {p_filters:?}"
    );
    assert!(
        !p_filters
            .iter()
            .any(|f| f.enabled && f.label.to_ascii_lowercase().contains("maximum life")),
        "Phoenix Grasp +23 Life (< 30 threshold) must NOT be auto-enabled: {p_filters:?}"
    );
    assert!(
        p_filters
            .iter()
            .any(|f| !f.enabled && f.label.to_ascii_lowercase().contains("maximum life")),
        "Phoenix Grasp +23 Life must remain selectable (unchecked) under Edit all: {p_filters:?}"
    );
    assert!(
        p_filters
            .iter()
            .any(|f| f.enabled && f.id == "req.lvl_max" && f.min_value == Some(40.0)),
        "Phoenix Grasp campaign req.lvl_max must be enabled at 40: {p_filters:?}"
    );

    // High-roll endgame gloves with +75 Life, +2 Melee Skills, and Adds 18 to 32 Fire Damage
    // MUST still auto-enable all 3 high-signal stats cleanly!
    let endgame_gloves = "\
Item Class: Gloves
Rarity: Rare
Dragon Claws
Expert Riveted Mitts
--------
Armour: 120
--------
Requirements:
Level: 72
--------
Item Level: 82
--------
Adds 18 to 32 Fire damage to Attacks
+75 to maximum Life
+2 to Level of all Melee Skills
";
    let e_hdr = parse_item_header(endgame_gloves);
    let e_feat = ItemFeatures::from_clipboard(endgame_gloves);
    let e_filters = build_default_filters(endgame_gloves, &e_hdr, &e_feat, &idx, &opts);
    assert!(
        e_filters
            .iter()
            .any(|f| f.enabled && f.label.to_ascii_lowercase().contains("melee skills")),
        "Endgame gloves must enable +2 Melee Skills: {e_filters:?}"
    );
    assert!(
        e_filters
            .iter()
            .any(|f| f.enabled && f.label.to_ascii_lowercase().contains("maximum life")),
        "Endgame gloves with +75 Life must enable Life filter: {e_filters:?}"
    );
}

#[test]
fn data_driven_mod_filter_signal_phoenix_endgame_gloves_jewel_and_armour() {
    let stats_json = json!({
        "result": [
            {
                "id": "explicit",
                "entries": [
                    { "id": "explicit.stat_3299347043", "text": "+# to maximum Life" },
                    { "id": "explicit.stat_9187492", "text": "+# to Level of all Melee Skills" },
                    { "id": "explicit.stat_1573130764", "text": "Adds # to # Fire damage to Attacks" },
                    { "id": "explicit.stat_3261801346", "text": "+# to Dexterity" },
                    { "id": "explicit.stat_4080418644", "text": "+# to Strength" },
                    { "id": "explicit.stat_3321629045", "text": "#% increased Armour and Energy Shield (Local)" },
                    { "id": "explicit.stat_681332047", "text": "#% increased Attack Speed" },
                    { "id": "explicit.stat_587431675", "text": "#% increased Critical Hit Chance" },
                    { "id": "explicit.stat_2250533757", "text": "#% increased Movement Speed" },
                    { "id": "explicit.stat_3372524247", "text": "+#% to Fire Resistance" },
                    { "id": "explicit.stat_4220027924", "text": "+#% to Cold Resistance" },
                    { "id": "explicit.stat_1671376347", "text": "+#% to Lightning Resistance" },
                    { "id": "explicit.stat_2923486259", "text": "+#% to Chaos Resistance" },
                    { "id": "explicit.stat_53045048", "text": "+# to Evasion Rating (Local)" },
                    { "id": "explicit.stat_124859000", "text": "#% increased Evasion Rating (Local)" }
                ]
            },
            {
                "id": "pseudo",
                "entries": [
                    { "id": "pseudo.pseudo_total_life", "text": "+# total maximum Life" },
                    { "id": "pseudo.pseudo_total_elemental_resistance", "text": "+#% total Elemental Resistance" },
                    { "id": "pseudo.pseudo_total_chaos_resistance", "text": "+#% total Chaos Resistance" },
                    { "id": "pseudo.pseudo_total_attributes", "text": "+# total to Attributes" }
                ]
            }
        ]
    });
    let idx = TradeStatsIndex::from_stats_json(&stats_json).expect("stats json");
    let opts = PriceQueryOptions::default();

    // 1. Phoenix Grasp (iLv 11 Rope Cuffs): ONLY `+1 Melee Skills` + `Max Req. Level <= 40`
    // auto-enabled; bottom-tier bricks (`Adds 2 to 3 Fire`, `+23 Life`, `+12 Dex`, `10% Ar/ES`)
    // MUST stay unchecked under "Edit all".
    let phoenix = "\
Item Class: Gloves
Rarity: Rare
Phoenix Grasp
Rope Cuffs
--------
Armour: 14 (augmented)
Energy Shield: 7 (augmented)
--------
Requirements:
Level: 8
--------
Item Level: 11
--------
10% increased Armour and Energy Shield
Adds 2 to 3 Fire damage to Attacks
+23 to maximum Life
+1 to Level of all Melee Skills
+12 to Dexterity
";
    let p_hdr = parse_item_header(phoenix);
    let p_feat = ItemFeatures::from_clipboard(phoenix);
    let p_filters = build_default_filters(phoenix, &p_hdr, &p_feat, &idx, &opts);
    let p_enabled: Vec<&PriceFilterSpec> = p_filters.iter().filter(|f| f.enabled).collect();
    assert_eq!(
        p_enabled.len(),
        2,
        "Phoenix Grasp must auto-enable ONLY +1 Melee Skills + req.lvl_max; got {p_enabled:?}"
    );
    assert!(
        p_enabled
            .iter()
            .any(|f| f.label.to_ascii_lowercase().contains("melee skills")),
        "Phoenix Grasp must enable +1 Melee Skills: {p_enabled:?}"
    );
    assert!(
        p_enabled
            .iter()
            .any(|f| f.id == "req.lvl_max" && f.min_value == Some(40.0)),
        "Phoenix Grasp must enable Max Req. Level <= 40: {p_enabled:?}"
    );
    assert!(
        !p_enabled
            .iter()
            .any(|f| f.label.to_ascii_lowercase().contains("fire damage")),
        "Phoenix Grasp Adds 2 to 3 Fire brick must NOT be auto-enabled: {p_enabled:?}"
    );
    assert!(
        !p_enabled
            .iter()
            .any(|f| f.label.to_ascii_lowercase().contains("maximum life")),
        "Phoenix Grasp +23 Life brick must NOT be auto-enabled: {p_enabled:?}"
    );
    assert!(
        p_filters
            .iter()
            .any(|f| !f.enabled && f.label.to_ascii_lowercase().contains("fire damage")),
        "Phoenix Grasp Adds 2 to 3 Fire must remain selectable (unchecked) under Edit all: {p_filters:?}"
    );
    assert!(
        p_filters
            .iter()
            .any(|f| !f.enabled && f.label.to_ascii_lowercase().contains("maximum life")),
        "Phoenix Grasp +23 Life must remain selectable (unchecked) under Edit all: {p_filters:?}"
    );

    // 2. Endgame Gloves (iLv 82): +2 Melee + top endgame mods (`Attack Speed` / `Life` / `Fire`).
    let endgame_gloves = "\
Item Class: Gloves
Rarity: Rare
Brimstone Grips
Expert Riveted Mitts
--------
Armour: 140
--------
Requirements:
Level: 72
--------
Item Level: 82
--------
+2 to Level of all Melee Skills
Adds 22 to 41 Fire damage to Attacks
+85 to maximum Life
16% increased Attack Speed
";
    let eg_hdr = parse_item_header(endgame_gloves);
    let eg_feat = ItemFeatures::from_clipboard(endgame_gloves);
    let eg_filters = build_default_filters(endgame_gloves, &eg_hdr, &eg_feat, &idx, &opts);
    let eg_enabled: Vec<&PriceFilterSpec> = eg_filters.iter().filter(|f| f.enabled).collect();
    assert_eq!(
        eg_enabled.len(),
        3,
        "Endgame Gloves must fill all 3 top filter slots; got {eg_enabled:?}"
    );
    assert!(
        eg_enabled
            .iter()
            .any(|f| f.label.to_ascii_lowercase().contains("melee skills"))
    );
    assert!(
        eg_enabled
            .iter()
            .any(|f| f.label.to_ascii_lowercase().contains("attack speed")
                || f.label.to_ascii_lowercase().contains("fire damage"))
    );
    assert!(
        eg_enabled
            .iter()
            .any(|f| f.label.to_ascii_lowercase().contains("maximum life"))
    );

    // Also verify Endgame Gloves without Attack Speed auto-enables `Adds 22 to 41 Fire`!
    let endgame_fire_gloves = "\
Item Class: Gloves
Rarity: Rare
Ember Grips
Expert Riveted Mitts
--------
Armour: 140
--------
Item Level: 82
--------
+2 to Level of all Melee Skills
Adds 22 to 41 Fire damage to Attacks
+85 to maximum Life
";
    let efg_hdr = parse_item_header(endgame_fire_gloves);
    let efg_feat = ItemFeatures::from_clipboard(endgame_fire_gloves);
    let efg_filters = build_default_filters(endgame_fire_gloves, &efg_hdr, &efg_feat, &idx, &opts);
    assert!(
        efg_filters
            .iter()
            .any(|f| f.enabled && f.label.to_ascii_lowercase().contains("fire damage")),
        "Endgame Gloves Adds 22 to 41 Fire must be auto-enabled: {efg_filters:?}"
    );

    // 3. Jewel (15% Crit, 12% Attack Speed): auto-enables both using jewel's own distribution.
    let jewel = "\
Item Class: Jewels
Rarity: Rare
Viper Eye
Emerald
--------
Item Level: 82
--------
15% increased Critical Hit Chance
12% increased Attack Speed
";
    let j_hdr = parse_item_header(jewel);
    let j_feat = ItemFeatures::from_clipboard(jewel);
    let j_filters = build_default_filters(jewel, &j_hdr, &j_feat, &idx, &opts);
    let j_enabled: Vec<&PriceFilterSpec> = j_filters.iter().filter(|f| f.enabled).collect();
    assert!(
        j_enabled
            .iter()
            .any(|f| f.label.to_ascii_lowercase().contains("critical hit chance")),
        "Jewel 15% Crit must be auto-enabled: {j_filters:?}"
    );
    assert!(
        j_enabled
            .iter()
            .any(|f| f.label.to_ascii_lowercase().contains("attack speed")),
        "Jewel 12% Attack Speed must be auto-enabled: {j_filters:?}"
    );

    // 4. Gale Greaves (30% MS, +40 Life, +27% Cold, +11% Light, +27% Chaos) & Empyrean Carapace.
    let gale_greaves = "\
Item Class: Boots
Rarity: Rare
Gale Greaves
Pious Leggings
--------
Armour: 175 (augmented)
Energy Shield: 49 (augmented)
--------
Item Level: 82
--------
30% increased Movement Speed
39% increased Armour and Energy Shield
+40 to maximum Life
+27% to Cold Resistance
+11% to Lightning Resistance
+27% to Chaos Resistance
";
    let gg_hdr = parse_item_header(gale_greaves);
    let gg_feat = ItemFeatures::from_clipboard(gale_greaves);
    let gg_filters = build_default_filters(gale_greaves, &gg_hdr, &gg_feat, &idx, &opts);
    assert!(
        gg_filters
            .iter()
            .any(|f| f.enabled && f.label.to_ascii_lowercase().contains("movement speed"))
    );
    assert!(
        gg_filters
            .iter()
            .any(|f| f.enabled && f.label.to_ascii_lowercase().contains("chaos resistance")),
        "Gale Greaves +27% Chaos Res must be auto-enabled: {gg_filters:?}"
    );
    assert!(
        gg_filters.iter().any(|f| f.enabled
            && f.label
                .to_ascii_lowercase()
                .contains("elemental resistance")),
        "Gale Greaves +38% Ele Res must be auto-enabled: {gg_filters:?}"
    );

    let empyrean = "\
Item Class: Body Armours
Rarity: Rare
Empyrean Carapace
Corsair Coat
--------
Quality: +20% (augmented)
Evasion Rating: 1782 (augmented)
--------
Item Level: 82
--------
+215 to Evasion Rating
87% increased Evasion Rating
+198 to maximum Life
+44% to Lightning Resistance
+31% to Cold Resistance
";
    let ec_hdr = parse_item_header(empyrean);
    let ec_feat = ItemFeatures::from_clipboard(empyrean);
    let ec_filters = build_default_filters(empyrean, &ec_hdr, &ec_feat, &idx, &opts);
    assert_eq!(ec_filters.iter().filter(|f| f.enabled).count(), 3);
    assert!(ec_filters.iter().any(|f| f.enabled && f.id == "equip.ev"));
    assert!(
        ec_filters
            .iter()
            .any(|f| f.enabled && f.label.to_ascii_lowercase().contains("maximum life"))
    );
    assert!(ec_filters.iter().any(|f| {
        f.enabled
            && f.label
                .to_ascii_lowercase()
                .contains("elemental resistance")
    }));
}
