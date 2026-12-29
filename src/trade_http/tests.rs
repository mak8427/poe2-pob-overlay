use super::bookmarklet::{
    build_bookmarklet_js, minify_bookmarklet_js, percent_encode_bookmarklet, render_setup_html,
};
use super::http_proto::{
    is_allowed_host, is_allowed_origin, is_sec_fetch_allowed, read_http_body_from,
    read_http_headers_from, write_http_response_to,
};
use super::ranking::{
    BaseScoreParts, RankContext, RankedTradeItem, ScoreWeightsSnap, TradeItemInput,
    compute_build_rev, latch_build_meta_from_comparison,
};
use super::scoring::{
    assign_tiers, detect_sustain_mods, freshness_bonus, score_trade_item,
    score_waystone_trade_item, slot_usable_for_focus, sort_key,
};
use super::server::MAX_INSPECT_BODY_BYTES;
use super::{
    BOOKMARKLET_VER, DEFAULT_CHAOS_EXALT_RATE, DEFAULT_DIVINE_EXALT_RATE, TradeHttpState,
    TradeTier, parse_age_hours, parse_price_exalt_with_rates,
};
use crate::config::ScoringWeights;
use crate::types::{
    ComparisonResult, ItemRarity, SlotDecision, SlotEvaluation, SlotVerdict, WaystoneSeverity,
};
use poe2_core::text::round1;
use serde_json::json;
use std::io::{BufRead, BufReader, ErrorKind, IoSlice, Read, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, UNIX_EPOCH};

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
    let dup_origin = b"POST /rank HTTP/1.1\r\nHost: 127.0.0.1:47621\r\nOrigin: https://www.pathofexile.com\r\nOrigin: https://evil.example\r\n\r\n";
    assert_eq!(parse(dup_origin).unwrap_err().0, 400);

    let dup_ct = b"POST /rank HTTP/1.1\r\nHost: 127.0.0.1:47621\r\nContent-Type: application/json\r\nContent-Type: text/plain\r\n\r\n";
    assert_eq!(parse(dup_ct).unwrap_err().0, 400);

    // Non-digit Content-Length (+10) rejected with 400
    let plus_cl = b"POST /rank HTTP/1.1\r\nHost: 127.0.0.1:47621\r\nContent-Length: +10\r\n\r\n";
    assert_eq!(parse(plus_cl).unwrap_err().0, 400);

    // Colonless header line rejected with 400
    let colonless = b"GET /status HTTP/1.1\r\nHost: 127.0.0.1:47621\r\nBadHeader\r\n\r\n";
    assert_eq!(parse(colonless).unwrap_err().0, 400);

    // Any Transfer-Encoding rejected with 501
    let te_gzip =
        b"POST /rank HTTP/1.1\r\nHost: 127.0.0.1:47621\r\nTransfer-Encoding: gzip\r\n\r\n";
    assert_eq!(parse(te_gzip).unwrap_err().0, 501);

    // Sec-Fetch-Site: cross-site without Origin blocked unless navigate
    let xsite_fetch = b"GET /status HTTP/1.1\r\nHost: 127.0.0.1:47621\r\nSec-Fetch-Site: cross-site\r\nSec-Fetch-Mode: no-cors\r\n\r\n";
    assert!(!is_sec_fetch_allowed(&parse(xsite_fetch).unwrap()));

    let xsite_nav = b"GET / HTTP/1.1\r\nHost: 127.0.0.1:47621\r\nSec-Fetch-Site: cross-site\r\nSec-Fetch-Mode: navigate\r\n\r\n";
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
    latch_build_meta_from_comparison(&mut build_name, &mut char_class, &mut char_level, &ok_item1);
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
    let block_min = minify_bookmarklet_js("function f() { return 1; }\nfunction g() { return 2; }");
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
