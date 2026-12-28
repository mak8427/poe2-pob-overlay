use super::resolve_effective_gsk_renderer;
use crate::cli::{
    DaemonLaunchOpts, MAX_TRADE_PATH_URL_LEN, MAX_WIKI_URL_LEN, is_safe_forum_url,
    is_safe_open_url, is_safe_trade_url, is_safe_weighted_trade_url, is_safe_wiki_url,
    normalize_pasted_guide_source, parse_daemon_args, resolve_cli_price_league,
};
use crate::clipboard::{ClipboardError, MAX_CLIPBOARD_COPY_BYTES, copy_text_to_wayland_clipboard};
use crate::config::{self, PriceConfig, UiConfig};
use crate::daemon::{attach_sell_policy, is_valid_drawer_name, resolve_league_with_hint};
use crate::price::PriceService;
use crate::runtime::{Generation, GenerationCounter, InFlightFlag, UiDispatcher};
use crate::types::{ComparisonResult, PriceQueryOptions};
use crate::workers::{
    ActivePriceState, DaemonMapSession, PriceDispatcher, PriceJob, check_price_superseded,
    drain_latest_price_job, ensure_map_session_loaded, panic_payload_message,
};
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};

static TEST_CACHE_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempCacheEnvGuard {
    dir: PathBuf,
    prev_xdg_cache: Option<OsString>,
}

impl TempCacheEnvGuard {
    fn new(prefix: &str) -> Self {
        let seq = TEST_CACHE_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "poe2_overlay_{prefix}_{}_{}",
            std::process::id(),
            seq
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create isolated temp cache dir");
        let prev_xdg_cache = std::env::var_os("XDG_CACHE_HOME");
        // SAFETY: callers hold `config::test_env_lock()`.
        unsafe {
            std::env::set_var("XDG_CACHE_HOME", &dir);
        }
        Self {
            dir,
            prev_xdg_cache,
        }
    }
}

impl Drop for TempCacheEnvGuard {
    fn drop(&mut self) {
        // SAFETY: callers hold `config::test_env_lock()`.
        unsafe {
            match &self.prev_xdg_cache {
                Some(v) => std::env::set_var("XDG_CACHE_HOME", v),
                None => std::env::remove_var("XDG_CACHE_HOME"),
            }
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn safe_trade_url_rejects_traversal_queries_fragments_and_backslashes() {
    assert!(is_safe_trade_url(
        "https://www.pathofexile.com/trade2/search/poe2/Standard/abc123"
    ));
    assert!(!is_safe_trade_url(
        "https://www.pathofexile.com/trade2/search/poe2/../account"
    ));
    assert!(!is_safe_trade_url(
        "https://www.pathofexile.com/trade2/search/poe2/Standard?q=1"
    ));
    assert!(!is_safe_trade_url(
        "https://www.pathofexile.com/trade2/search/poe2/Standard#frag"
    ));
    assert!(!is_safe_trade_url(
        "https://www.pathofexile.com/trade2/search\\evil"
    ));
    assert!(!is_safe_trade_url(
        "https://www.pathofexile.com/trade2/search/poe2/Standard\n"
    ));
    assert!(!is_safe_trade_url("https://evil.example.com/trade2/search"));
    assert!(!is_safe_trade_url(
        "https://www.pathofexile.com/trade2/search@evil"
    ));
}

#[test]
fn safe_wiki_and_open_url_allowlist_validates_strictly() {
    assert!(is_safe_wiki_url("https://www.poe2wiki.net/wiki/Armour"));
    assert!(is_safe_wiki_url(
        "https://www.poe2wiki.net/wiki/Energy_Shield"
    ));
    assert!(is_safe_forum_url(
        "https://www.pathofexile.com/forum/view-forum/2216"
    ));
    assert!(is_safe_forum_url(
        "https://www.pathofexile.com/forum/view-forum/2215"
    ));
    assert!(is_safe_forum_url(
        "https://www.pathofexile.com/forum/view-forum/2217"
    ));
    assert!(is_safe_open_url("https://www.poe2wiki.net/wiki/Armour"));
    assert!(is_safe_open_url(
        "https://www.pathofexile.com/forum/view-forum/2216"
    ));
    assert!(!is_safe_forum_url(
        "https://www.pathofexile.com/forum/view-forum/../evil"
    ));
    assert!(!is_safe_forum_url(
        "https://www.pathofexile.com/forum/view-forum/2216?evil=1"
    ));
    assert!(is_safe_open_url(
        "https://www.pathofexile.com/trade2/search/poe2/Standard/abc123"
    ));
    assert!(is_safe_open_url(
        "https://www.pathofexile.com/trade2/search/poe2/Standard?q=%7B%22query%22%3A%7B%7D%7D"
    ));
    assert!(!is_safe_open_url(
        "https://www.pathofexile.com/trade2/search/poe2/Standard?q=1"
    ));
    assert!(!is_safe_open_url(
        "https://www.pathofexile.com/trade2/search/poe2/Standard?q=%7B%7D&evil=1"
    ));

    // Empty slug, non-HTTPS, userinfo/at-sign, traversal, spaces, other domains, control chars
    let bad = [
        "https://www.poe2wiki.net/wiki/",
        "http://www.poe2wiki.net/wiki/Armour",
        "http://www.pathofexile.com/trade2/search/poe2/Standard/abc",
        "https://www.poe2wiki.net@evil.com/wiki/Armour",
        "https://www.poe2wiki.net/wiki/Armour@evil",
        "https://www.poe2wiki.net/wiki/../api.php",
        "https://www.poe2wiki.net/wiki/Energy Shield",
        "https://www.poe2wiki.net/wiki/Armour?action=edit",
        "https://www.poe2wiki.net/wiki/Armour#top",
        "https://www.poe2wiki.net/wiki/Armour\\evil",
        "https://www.poe2wiki.net/wiki/Armour\n",
        "https://www.poe2wiki.net/wiki/Armour\x00",
        "https://www.poe2wiki.net/wiki/Armour\t",
        "https://evil.example.com/wiki/Armour",
        "file:///etc/passwd",
        "javascript:alert(1)",
    ];
    for url in bad {
        assert!(
            !is_safe_wiki_url(url),
            "wiki URL should be rejected: {url:?}"
        );
        assert!(
            !is_safe_open_url(url),
            "open URL should be rejected: {url:?}"
        );
    }
}

#[test]
fn resolve_league_with_hint_leaves_empty_for_live_autodetection() {
    let mut cfg = PriceConfig {
        league: None,
        ..Default::default()
    };
    assert_eq!(resolve_league_with_hint(&cfg, ""), "");
    assert_eq!(resolve_league_with_hint(&cfg, "   "), "");
    assert_eq!(
        resolve_league_with_hint(&cfg, "  Dawn of the Hunt  "),
        "Dawn of the Hunt"
    );

    cfg.league = Some("  Fate of the Vaal ".to_string());
    assert_eq!(
        resolve_league_with_hint(&cfg, "Dawn of the Hunt"),
        "Fate of the Vaal"
    );

    cfg.league = Some("   ".to_string());
    assert_eq!(resolve_league_with_hint(&cfg, ""), "");
}

#[test]
fn check_price_superseded_distinguishes_new_item_vs_same_item_recheck() {
    let g1 = Generation::from_raw(1);
    let g2 = Generation::from_raw(2);
    let g3 = Generation::from_raw(3);
    let g4 = Generation::from_raw(4);
    let state = Mutex::new(ActivePriceState {
        generation: g1,
        active_raw: Some("item_a".to_string()),
    });
    // Active generation matches -> not superseded
    assert_eq!(check_price_superseded(&state, g1, "item_a"), None);

    // Newer job for the SAME item -> superseded, but must NOT cancel the active spinner
    {
        let mut st = state.lock().unwrap();
        st.generation = g2;
        st.active_raw = Some("item_a".to_string());
    }
    assert_eq!(check_price_superseded(&state, g1, "item_a"), Some(false));

    // Newer job for a DIFFERENT item -> superseded, MUST cancel item_a spinner
    {
        let mut st = state.lock().unwrap();
        st.generation = g3;
        st.active_raw = Some("item_b".to_string());
    }
    assert_eq!(check_price_superseded(&state, g2, "item_a"), Some(true));

    // Cancelled (active_raw = None) -> superseded, MUST cancel item_b spinner
    {
        let mut st = state.lock().unwrap();
        st.generation = g4;
        st.active_raw = None;
    }
    assert_eq!(check_price_superseded(&state, g3, "item_b"), Some(true));
}

#[test]
fn attach_sell_policy_marks_manual_fixed_threshold_as_custom() {
    let _env_lock = crate::test_env_lock();
    let _cache = TempCacheEnvGuard::new("sell_policy");
    let cfg = PriceConfig {
        fixed_sell_threshold_ex: Some(75.0),
        ..Default::default()
    };
    let svc = PriceService::new(&cfg);
    let mut res = ComparisonResult::default();

    // Use an uncached league name so live_rates falls back deterministically to 100 Ex/Div.
    attach_sell_policy(&mut res, &svc, &cfg, "__test_uncached_sell_policy__");
    assert_eq!(res.sell_threshold_ex, Some(75.0));
    assert_eq!(res.sell_strictness.as_deref(), Some("custom"));
    assert!(
        res.sell_hint
            .as_deref()
            .is_some_and(|h| h.contains("75 Ex"))
    );
}

#[test]
fn resolve_cli_price_league_uses_live_detection_when_config_unset() {
    let cfg_unset = PriceConfig {
        league: None,
        ..Default::default()
    };
    let mut called = false;
    let detected = resolve_cli_price_league(&cfg_unset, || {
        called = true;
        Ok("  Dawn of the Hunt ".to_string())
    });
    assert!(
        called,
        "CLI price must invoke live league detection when unset"
    );
    assert_eq!(detected, "Dawn of the Hunt");

    // Explicit config league bypasses network detection cleanly.
    let cfg_pinned = PriceConfig {
        league: Some("Fate of the Vaal".to_string()),
        ..Default::default()
    };
    let pinned = resolve_cli_price_league(&cfg_pinned, || {
        panic!("configured league must not call live detection");
    });
    assert_eq!(pinned, "Fate of the Vaal");

    // Network detection failure falls back cleanly to empty string.
    let fallback = resolve_cli_price_league(&cfg_unset, || Err(anyhow::anyhow!("offline")));
    assert_eq!(fallback, "");
}

#[test]
fn price_dispatcher_generation_reservation_and_stale_rejection() {
    let (tx, rx) = mpsc::channel::<PriceJob>();
    let disp = PriceDispatcher {
        tx,
        state: Arc::new(Mutex::new(ActivePriceState::default())),
        wakeup: Arc::new(Condvar::new()),
        gen_counter: GenerationCounter::new(),
        ui: UiDispatcher::noop(),
    };

    // Reserve gen1 (before Show), cancel (e.g. /inspect), then attempt enqueue_reserved(gen1):
    // the superseded job must NOT enqueue AND must emit a PriceCancelled event for item_a!
    let g1 = disp.reserve_generation("item_a");
    disp.cancel_pending();
    let cancel = disp.enqueue_reserved_inner(
        g1,
        "item_a".to_string(),
        "Standard".to_string(),
        PriceQueryOptions::default(),
        0,
    );
    assert!(
        rx.try_recv().is_err(),
        "superseded reserved job must not enqueue"
    );
    assert_eq!(
        cancel,
        Some(("item_a".to_string(), g1)),
        "superseded enqueue_reserved must emit PriceCancelled so item_a never sticks in Pricing..."
    );

    // Superseded by a newer generation for the SAME item must NOT cancel its active spinner.
    let g_same_1 = disp.reserve_generation("item_same");
    let g_same_2 = disp.reserve_generation("item_same");
    assert!(g_same_2 > g_same_1);
    assert_eq!(
        disp.enqueue_reserved_inner(
            g_same_1,
            "item_same".to_string(),
            "Standard".to_string(),
            PriceQueryOptions::default(),
            0,
        ),
        None
    );
    assert!(rx.try_recv().is_err());

    // Fresh gen2 enqueues cleanly with its exact reserved generation.
    let g2 = disp.reserve_generation("item_b");
    assert!(g2 > g_same_2);
    assert_eq!(
        disp.enqueue_reserved_inner(
            g2,
            "item_b".to_string(),
            "Standard".to_string(),
            PriceQueryOptions::default(),
            0,
        ),
        None
    );
    let job = rx.try_recv().expect("fresh reserved job should enqueue");
    assert_eq!(job.generation, g2);
    assert_eq!(job.candidate_raw, "item_b");

    // An older UI action generation (< g2) is rejected without overwriting active state,
    // and emits PriceCancelled when candidate_raw differs from active_raw.
    assert_eq!(
        disp.enqueue_with_generation_inner(
            g1,
            "item_b".to_string(),
            "Standard".to_string(),
            PriceQueryOptions::default(),
            0,
        ),
        None
    );
    assert_eq!(
        disp.enqueue_with_generation_inner(
            g1,
            "item_stale".to_string(),
            "Standard".to_string(),
            PriceQueryOptions::default(),
            0,
        ),
        Some(("item_stale".to_string(), g1))
    );
    assert!(
        rx.try_recv().is_err(),
        "stale UI generation must not enqueue"
    );

    // Closed receiver must surface PriceCancelled rather than stranding UI spinner forever.
    drop(rx);
    let g3 = disp.reserve_generation("item_closed");
    assert_eq!(
        disp.enqueue_reserved_inner(
            g3,
            "item_closed".to_string(),
            "Standard".to_string(),
            PriceQueryOptions::default(),
            0,
        ),
        Some(("item_closed".to_string(), g3))
    );
}

#[test]
fn drain_latest_price_job_preserves_highest_generation_against_out_of_order_stale_jobs() {
    let (tx, rx) = mpsc::channel::<PriceJob>();
    let mk = |raw: &str, gen_id: u64| PriceJob {
        candidate_raw: raw.to_string(),
        league: "Standard".to_string(),
        options: PriceQueryOptions::default(),
        debounce_ms: 0,
        generation: Generation::from_raw(gen_id),
    };

    tx.send(mk("item_new", 10)).unwrap();
    tx.send(mk("item_stale_late", 5)).unwrap();
    tx.send(mk("item_mid", 8)).unwrap();

    let first = rx.recv().unwrap();
    let (winner, drained) = drain_latest_price_job(first, &rx);
    assert_eq!(winner.generation, Generation::from_raw(10));
    assert_eq!(winner.candidate_raw, "item_new");
    assert_eq!(
        drained,
        vec![
            ("item_stale_late".to_string(), Generation::from_raw(5)),
            ("item_mid".to_string(), Generation::from_raw(8)),
        ]
    );

    // Strictly newer queued job replaces older first job cleanly.
    tx.send(mk("item_old", 11)).unwrap();
    tx.send(mk("item_newest", 15)).unwrap();
    tx.send(mk("item_out_of_order", 12)).unwrap();
    let first2 = rx.recv().unwrap();
    let (winner2, drained2) = drain_latest_price_job(first2, &rx);
    assert_eq!(winner2.generation, Generation::from_raw(15));
    assert_eq!(winner2.candidate_raw, "item_newest");
    assert_eq!(
        drained2,
        vec![
            ("item_old".to_string(), Generation::from_raw(11)),
            ("item_out_of_order".to_string(), Generation::from_raw(12)),
        ]
    );
}

#[test]
fn parse_daemon_args_handles_follow_game_always_on_and_subcommands() {
    let mk = |parts: &[&str]| parts.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();

    assert_eq!(
        parse_daemon_args(&mk(&["poe2-pob-overlay"])).unwrap(),
        Some(DaemonLaunchOpts {
            follow_game: false,
            always_on: false,
        })
    );
    assert_eq!(
        parse_daemon_args(&mk(&["poe2-pob-overlay", "daemon"])).unwrap(),
        Some(DaemonLaunchOpts {
            follow_game: false,
            always_on: false,
        })
    );
    assert_eq!(
        parse_daemon_args(&mk(&["poe2-pob-overlay", "--follow-game"])).unwrap(),
        Some(DaemonLaunchOpts {
            follow_game: true,
            always_on: false,
        })
    );
    assert_eq!(
        parse_daemon_args(&mk(&["poe2-pob-overlay", "daemon", "--follow-game"])).unwrap(),
        Some(DaemonLaunchOpts {
            follow_game: true,
            always_on: false,
        })
    );
    assert_eq!(
        parse_daemon_args(&mk(&["poe2-pob-overlay", "--always-on"])).unwrap(),
        Some(DaemonLaunchOpts {
            follow_game: false,
            always_on: true,
        })
    );
    // --always-on overrides --follow-game
    assert_eq!(
        parse_daemon_args(&mk(&["poe2-pob-overlay", "--follow-game", "--always-on"])).unwrap(),
        Some(DaemonLaunchOpts {
            follow_game: false,
            always_on: true,
        })
    );
    // Regular CLI subcommands return Ok(None)
    assert_eq!(
        parse_daemon_args(&mk(&["poe2-pob-overlay", "is-game-running"])).unwrap(),
        None
    );
    assert_eq!(
        parse_daemon_args(&mk(&["poe2-pob-overlay", "doctor"])).unwrap(),
        None
    );
    // Unknown daemon flag is rejected
    assert!(parse_daemon_args(&mk(&["poe2-pob-overlay", "daemon", "--bogus"])).is_err());
    assert!(parse_daemon_args(&mk(&["poe2-pob-overlay", "--follow-game", "--bogus"])).is_err());
}

#[test]
fn resolve_effective_gsk_renderer_honors_overlay_env_config_and_ambient_fallback() {
    // Default `[ui] renderer = "auto"` defers to ambient `GSK_RENDERER` / GTK4 GPU auto-selection
    let def_ui = UiConfig::default();
    assert_eq!(resolve_effective_gsk_renderer(None, &def_ui), None);
    assert_eq!(resolve_effective_gsk_renderer(Some("   "), &def_ui), None);
    // Dedicated `POE2_OVERLAY_GSK_RENDERER` wins over both config.toml and ambient `GSK_RENDERER`
    assert_eq!(
        resolve_effective_gsk_renderer(Some("vulkan"), &def_ui).as_deref(),
        Some("vulkan")
    );
    assert_eq!(
        resolve_effective_gsk_renderer(Some("cairo"), &def_ui).as_deref(),
        Some("cairo")
    );

    // Explicit `[ui] renderer = "cairo"` overrides ambient session `GSK_RENDERER` (opt-in low-RAM)
    let cairo_ui = UiConfig {
        renderer: "cairo".to_string(),
        ..UiConfig::default()
    };
    assert_eq!(
        resolve_effective_gsk_renderer(None, &cairo_ui).as_deref(),
        Some("cairo")
    );
    assert_eq!(
        resolve_effective_gsk_renderer(Some("auto"), &cairo_ui),
        None
    );

    // Config explicit GPU renderer overrides ambient `GSK_RENDERER`, while overlay env overrides config
    let vk_ui = UiConfig {
        renderer: "vulkan".to_string(),
        ..UiConfig::default()
    };
    assert_eq!(
        resolve_effective_gsk_renderer(None, &vk_ui).as_deref(),
        Some("vulkan")
    );
    assert_eq!(
        resolve_effective_gsk_renderer(Some("gl"), &vk_ui).as_deref(),
        Some("gl")
    );
}

#[test]
fn normalize_pasted_guide_source_strips_file_uri_quotes_and_newlines() {
    assert_eq!(
        normalize_pasted_guide_source("  \"https://pobb.in/abc123\"  \n"),
        "https://pobb.in/abc123"
    );
    assert_eq!(
        normalize_pasted_guide_source("file:///home/user/My%20Builds/Titan.xml\n"),
        "/home/user/My Builds/Titan.xml"
    );
    assert_eq!(
        normalize_pasted_guide_source("file://localhost/home/user/stages\nfile:///ignored"),
        "/home/user/stages"
    );
}

#[test]
fn hardened_url_allowlists_enforce_rfc3986_percent_escapes_and_json_object_queries() {
    // Valid trade2, wiki, and weighted trade URLs (including lowercase %7b/%7d)
    assert!(is_safe_trade_url(
        "https://www.pathofexile.com/trade2/search/poe2/Conquerors%20of%20Wraeclast/abc123"
    ));
    assert!(is_safe_weighted_trade_url(
        "https://www.pathofexile.com/trade2/search/poe2/Conquerors%20of%20Wraeclast?q=%7b%22query%22%3a%7b%7d%7d"
    ));
    assert!(is_safe_weighted_trade_url(
        "https://www.pathofexile.com/trade2/search/poe2/Standard?q=%7B%22query%22%3A%7B%22status%22%3A%7B%22option%22%3A%22online%22%7D%7D%7D"
    ));

    // Encoded traversal / path escapes (%2e, %2f, %5c, %25), dot segments, control chars,
    // malformed %XX, shell metacharacters, and excessive lengths must be rejected across ALL allowlists.
    let bad_trade = [
        "https://www.pathofexile.com/trade2/",
        "https://www.pathofexile.com/trade2/search/poe2/.",
        "https://www.pathofexile.com/trade2/search/poe2/%2e%2e/account",
        "https://www.pathofexile.com/trade2/search/poe2/Standard%2f..",
        "https://www.pathofexile.com/trade2/search/poe2/Standard%5cevil",
        "https://www.pathofexile.com/trade2/search/poe2/Standard%252e",
        "https://www.pathofexile.com/trade2/search/poe2/Standard%00",
        "https://www.pathofexile.com/trade2/search/poe2/Standard%0a",
        "https://www.pathofexile.com/trade2/search/poe2/Standard%7f",
        "https://www.pathofexile.com/trade2/search/poe2/Standard%ZZ",
        "https://www.pathofexile.com/trade2/search/poe2/Standard%2",
        "https://www.pathofexile.com/trade2/search/poe2/Standard;id",
        "https://www.pathofexile.com/trade2/search/poe2/Standard$(whoami)",
        "https://www.pathofexile.com/trade2/search/poe2/Standard`id`",
    ];
    for u in bad_trade {
        assert!(!is_safe_trade_url(u), "trade URL must be rejected: {u:?}");
        assert!(!is_safe_open_url(u), "open URL must be rejected: {u:?}");
    }

    let bad_wiki = [
        "https://www.poe2wiki.net/wiki/.",
        "https://www.poe2wiki.net/wiki/%2e%2e/api.php",
        "https://www.poe2wiki.net/wiki/Armour%2f..",
        "https://www.poe2wiki.net/wiki/Armour%5cfoo",
        "https://www.poe2wiki.net/wiki/Armour%252e",
        "https://www.poe2wiki.net/wiki/Armour%0d%0a",
        "https://www.poe2wiki.net/wiki/Armour%1f",
        "https://www.poe2wiki.net/wiki/Armour%7f",
        "https://www.poe2wiki.net/wiki/Armour%G0",
        "https://www.poe2wiki.net/wiki/Armour;rm",
        "https://www.poe2wiki.net/wiki/Armour|cat",
    ];
    for u in bad_wiki {
        assert!(!is_safe_wiki_url(u), "wiki URL must be rejected: {u:?}");
        assert!(!is_safe_open_url(u), "open URL must be rejected: {u:?}");
    }

    let bad_weighted = [
        // league_seg == "." or path escapes
        "https://www.pathofexile.com/trade2/search/poe2/.?q=%7B%7D",
        "https://www.pathofexile.com/trade2/search/poe2/.. ?q=%7B%7D",
        "https://www.pathofexile.com/trade2/search/poe2/Std%252e?q=%7B%7D",
        "https://www.pathofexile.com/trade2/search/poe2/Std%2f?q=%7B%7D",
        "https://www.pathofexile.com/trade2/search/poe2/Std%5c?q=%7B%7D",
        "https://www.pathofexile.com/trade2/search/poe2/Std%2e?q=%7B%7D",
        // Invalid JSON object in query_val
        "https://www.pathofexile.com/trade2/search/poe2/Standard?q=%7Bnot-valid-json%7D",
        "https://www.pathofexile.com/trade2/search/poe2/Standard?q=%7B%7D%7B%7D",
        // Encoded control char inside JSON query_val
        "https://www.pathofexile.com/trade2/search/poe2/Standard?q=%7B%22a%22%3A%22%00%22%7D",
        "https://www.pathofexile.com/trade2/search/poe2/Standard?q=%7B%22a%22%3A%22%0A%22%7D",
        "https://www.pathofexile.com/trade2/search/poe2/Standard?q=%7B%22a%22%3A%22%7F%22%7D",
        // Malformed percent encoding, non-ASCII UTF-8 & shell metacharacters
        "https://www.pathofexile.com/trade2/search/poe2/Standard?q=%7B%ZZ%7D",
        "https://www.pathofexile.com/trade2/search/poe2/Standard?q=%7B%7D;id",
        "https://www.pathofexile.com/trade2/search/poe2/Standard?q=éééééé",
        "https://www.pathofexile.com/trade2/search/poe2/Élite?q=%7B%7D",
    ];
    for u in bad_weighted {
        assert!(
            !is_safe_weighted_trade_url(u),
            "weighted trade URL must be rejected: {u:?}"
        );
        assert!(!is_safe_open_url(u), "open URL must be rejected: {u:?}");
    }

    // Max length guards
    let huge_trade = format!(
        "https://www.pathofexile.com/trade2/search/poe2/{}",
        "a".repeat(MAX_TRADE_PATH_URL_LEN)
    );
    assert!(!is_safe_trade_url(&huge_trade));
    let huge_wiki = format!(
        "https://www.poe2wiki.net/wiki/{}",
        "a".repeat(MAX_WIKI_URL_LEN)
    );
    assert!(!is_safe_wiki_url(&huge_wiki));
}

#[test]
fn clipboard_copy_rejects_oversized_payload_and_worker_helpers_handle_panics() {
    let oversized = "x".repeat(MAX_CLIPBOARD_COPY_BYTES + 1);
    let err = copy_text_to_wayland_clipboard(&oversized).unwrap_err();
    assert!(matches!(
        err,
        ClipboardError::PayloadTooLarge {
            bytes,
            max: MAX_CLIPBOARD_COPY_BYTES
        } if bytes == MAX_CLIPBOARD_COPY_BYTES + 1
    ));
    assert!(err.to_string().contains("too large"));

    assert_eq!(panic_payload_message(&"boom str"), "boom str");
    assert_eq!(
        panic_payload_message(&"boom owned".to_string()),
        "boom owned"
    );
    assert_eq!(panic_payload_message(&42usize), "unexpected worker panic");

    // InFlightFlag always clears flag even when unwinding from a panic
    let flag = InFlightFlag::new();
    let flag_bg = flag.clone();
    let caught = std::panic::catch_unwind(move || {
        let _g = flag_bg.try_enter().expect("enter flag");
        assert!(flag_bg.is_in_flight());
        panic!("simulated sync failure");
    });
    assert!(caught.is_err());
    assert!(
        !flag.is_in_flight(),
        "InFlightGuard must clear in-flight flag on unwind"
    );
}

#[test]
fn drawer_name_validation_accepts_known_drawers_and_rejects_bogus() {
    for good in [
        "none", "close", "compact", "craft", "doctor", "guide", "queue", "price", "maps", "MAPS",
        " Craft ",
    ] {
        assert!(is_valid_drawer_name(good), "expected valid: {good}");
    }
    for bad in ["", "unknown", "../etc", "settings"] {
        assert!(!is_valid_drawer_name(bad), "expected invalid: {bad}");
    }
}

#[test]
fn craft_target_trade_query_url_passes_is_safe_open_url() {
    let targets = vec![crate::craft::CraftTargetSpec {
        group: "IncreasedLife".into(),
        label: "Max Life".into(),
        affix_type: crate::craft::AffixSlot::Prefix,
        min_tier: 2,
        min_ilvl: 54,
        essence_mod_id: None,
        trade_hashes: vec!["3299347043".into()],
        min_roll_floor: Some(100.0),
    }];
    let (_, url) = crate::craft::build_craft_target_trade_query(
        "Ring",
        Some("Ruby Ring"),
        82,
        &targets,
        "Dawn of the Hunt",
    )
    .expect("craft buy query should build");
    assert!(
        is_safe_open_url(&url),
        "craft target trade2 URL must pass is_safe_open_url: {url}"
    );
}

#[test]
fn ensure_map_session_loaded_saves_previous_league_and_preserves_client_log_tail() {
    use std::io::Write as _;

    let _env_lock = crate::test_env_lock();
    let cache = TempCacheEnvGuard::new("map_session_h1");
    let pid = std::process::id();
    let league_a = format!("TestWave3FixA_{pid}");
    let league_b = format!("TestWave3FixB_{pid}");
    let log_path = cache.dir.join("Client.txt");
    let _ = std::fs::write(
        &log_path,
        "[INFO Client 1] : You have entered Ancient History.\n",
    );

    let price_svc = PriceService::new(&config::PriceConfig::default());
    let mut ms = DaemonMapSession::default();

    // Initial load seeds at EOF (ignores historical line)
    ensure_map_session_loaded(&mut ms, &league_a, &price_svc, Some(&log_path));
    assert_eq!(ms.seeded_log_path.as_deref(), Some(log_path.as_path()));
    assert_eq!(ms.tracker.poll_client_log(&log_path), 0);

    // Append an event before switching leagues (not yet polled!)
    {
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&log_path)
            .expect("open log");
        writeln!(f, "[INFO Client 1] : You have entered Crimson Temple.").expect("write log");
    }

    // Switch leagues via a non-poller call (`client_log = None`)
    ensure_map_session_loaded(&mut ms, &league_b, &price_svc, None);
    assert_eq!(ms.seeded_log_path.as_deref(), Some(log_path.as_path()));

    // Verify League A drained & saved the pending event before switching
    let saved_a = crate::maps::SessionTracker::load_from_path(
        &crate::maps::SessionTracker::path_for_league(&league_a),
    )
    .expect("outgoing league session must be saved before league switch");
    assert_eq!(saved_a.active_zone, "Crimson Temple");

    // Append a new event in League B BEFORE the next poller call arrives
    {
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&log_path)
            .expect("open log");
        writeln!(f, "[INFO Client 1] : You have entered Vaal Foundry.").expect("write log");
    }

    // Poller runs with `Some(&log_path)` — must NOT re-seek to EOF and drop Vaal Foundry!
    ensure_map_session_loaded(&mut ms, &league_b, &price_svc, Some(&log_path));
    let events = ms.tracker.poll_client_log(&log_path);
    assert_eq!(
        events, 1,
        "event written right after league switch must not be dropped"
    );
    assert_eq!(ms.tracker.active_zone, "Vaal Foundry");
}
