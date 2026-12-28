//! Phase 1A characterization tests locking down:
//! 1. Wire/Serde JSON compatibility (`src/types.rs` & `src/craft/data.rs`),
//! 2. Trade Ranker HTTP wire contract (`src/trade_http.rs` & `assets/trade_ranker.js`),
//! 3. Config TOML round-trip, defaults, aliases & clamping (`src/config.rs`),
//! 4. Control socket & CLI validation (`src/daemon.rs`, `src/cli.rs`),
//! 5. Worker concurrency, generation cancellation & shutdown (`src/main.rs`, `src/workers.rs`, `src/daemon.rs`).

use crate::cli::{
    DaemonLaunchOpts, MAX_TRADE_PATH_URL_LEN, MAX_WIKI_URL_LEN, is_safe_forum_url,
    is_safe_open_url, is_safe_trade_url, is_safe_weighted_trade_url, is_safe_wiki_url,
    is_valid_anchor, normalize_pasted_guide_source, parse_daemon_args, resolve_cli_price_league,
};
use crate::config::{
    AppConfig, BuildProfile, CURRENT_CONFIG_VERSION, PathsConfig, PriceConfig, ScoringWeights,
    SyncConfig, TradeConfig, UiConfig, WaystoneConfig,
};
use crate::craft::data::{
    AffixSlot, CraftBase, CraftEssence, CraftLiquidEmotion, CraftMod, CraftPool, CraftPoolExport,
    CraftRune, CraftRuneSlot, EssenceTier, ModPoolKind,
};
use crate::daemon::{default_price_options, is_valid_drawer_name, resolve_league_with_hint};
use crate::maps::{
    TabletMechanic, TabletRelicKind, TabletRelicModScore, TabletRelicReport, TabletTier,
    TabletVerdict,
};
use crate::pob::archetypes::{
    BuildArchetypeReport, ItemDemandFeatures, ItemDemandReport, UpgradeAxisFocus,
};
use crate::pob::tiering::score_to_tier;
use crate::price::SellStrictness;
use crate::runtime::{
    DaemonGenerations, Generation, GenerationCounter, InFlightFlag, PermitCounter, ShutdownSignal,
    UiDispatcher,
};
use crate::test_env_lock;
use crate::trade_http::{
    BOOKMARKLET_VER, DEFAULT_CHAOS_EXALT_RATE, DEFAULT_DIVINE_EXALT_RATE, DEFAULT_TRADE_HTTP_PORT,
    TradeHttpState, TradeTier, parse_age_hours, parse_price_exalt_with_rates,
    resolve_chaos_exalt_rate, resolve_divine_exalt_rate, resolve_port,
};
use crate::types::{
    AffixTier, AffixType, AngeSafetyInfo, AnointOption, AutoFixOption, AxisGrade, BaseCraftHint,
    BreakageIssue, BreakageKind, BreakageSeverity, BuildBreakageReport, BuildDoctorReport,
    CharacterInfo, ComparableListing, ComparisonEnvelope, ComparisonResult, DoctorCategory,
    DoctorFinding, DoctorSeverity, GuideItemMatch, GuidePassiveNode, GuideProgress,
    GuideSkillCheck, GuideSkillGroupCheck, ItemHeader, ItemMeta, ItemProps, ItemRarity, ModKind,
    PotentialSummary, PriceBucket, PriceConfidence, PriceEstimate, PriceFilterSpec,
    PriceQueryOptions, PriceSource, RankedAffix, RawMod, ReforgeEvInfo, RoiCategory,
    SellabilityInfo, SkillDelta, SlotDecision, SlotEvaluation, SlotTradeLink, SlotVerdict,
    StatDeltas, SyncInfo, UpgradeRoiItem, UpgradeTierCode, UpgradeTierReport, WaystoneModRisk,
    WaystoneReport, WaystoneSeverity, WaystoneVerdict,
};
use crate::ui::css_cache_key;
use crate::ui::theme::{
    base_css_cache_key, build_css, build_css_scaled, is_poe2_theme, is_t3_theme,
};
use crate::workers::{
    ActivePriceState, PriceDispatcher, PriceJob, check_price_superseded, drain_latest_price_job,
    panic_payload_message,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

const TRADE_RANKER_JS: &str = include_str!("../../assets/trade_ranker.js");
const TRADE_SETUP_HTML: &str = include_str!("../../assets/trade_setup.html");

struct ScopedEnvVar {
    key: &'static str,
    prev: Option<OsString>,
}

impl ScopedEnvVar {
    fn set<V: AsRef<OsStr>>(key: &'static str, val: V) -> Self {
        let prev = std::env::var_os(key);
        // SAFETY: callers always hold `crate::config::test_env_lock()`.
        unsafe {
            std::env::set_var(key, val);
        }
        Self { key, prev }
    }

    fn remove(key: &'static str) -> Self {
        let prev = std::env::var_os(key);
        // SAFETY: callers always hold `crate::config::test_env_lock()`.
        unsafe {
            std::env::remove_var(key);
        }
        Self { key, prev }
    }
}

impl Drop for ScopedEnvVar {
    fn drop(&mut self) {
        // SAFETY: callers always hold `crate::config::test_env_lock()`.
        unsafe {
            match &self.prev {
                Some(v) => std::env::set_var(self.key, v),
                None => std::env::remove_var(self.key),
            }
        }
    }
}

struct ScopedTempConfig {
    path: std::path::PathBuf,
    _env: ScopedEnvVar,
}

impl ScopedTempConfig {
    fn new(tag: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("poe2_char_1a_{tag}_{}.toml", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let env = ScopedEnvVar::set("POE2_OVERLAY_CONFIG", &path);
        Self { path, _env: env }
    }
}

impl Drop for ScopedTempConfig {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        let mut lock_os = self.path.as_os_str().to_os_string();
        lock_os.push(".lock");
        let _ = std::fs::remove_file(std::path::PathBuf::from(lock_os));
    }
}

// =============================================================================
// 1. Wire/Serde JSON Compatibility (`src/types.rs` & `src/craft/data.rs`)
// =============================================================================

#[test]
fn wire_raw_mod_and_ranked_affix_exact_fields_and_variants() {
    for (kind, wire_kind) in [
        (ModKind::Implicit, "implicit"),
        (ModKind::Enchant, "enchant"),
        (ModKind::Rune, "rune"),
        (ModKind::Explicit, "explicit"),
        (ModKind::Fractured, "fractured"),
        (ModKind::Forgemarked, "forgemarked"),
        (ModKind::Crafted, "crafted"),
    ] {
        let m = RawMod {
            line: "+92 to maximum Life".to_string(),
            kind,
        };
        let v = serde_json::to_value(&m).expect("serialize RawMod");
        let obj = v.as_object().expect("RawMod object");
        assert_eq!(obj.len(), 2);
        assert_eq!(obj["line"], "+92 to maximum Life");
        assert_eq!(obj["kind"], wire_kind);
        let rt: RawMod = serde_json::from_value(v).expect("deserialize RawMod");
        assert_eq!(rt.line, "+92 to maximum Life");
        assert_eq!(rt.kind, kind);
    }

    for (affix_type, wire_affix_type) in [
        (AffixType::Prefix, "PRE"),
        (AffixType::Suffix, "SUF"),
        (AffixType::Implicit, "IMP"),
        (AffixType::Rune, "RUNE"),
        (AffixType::Enchant, "ENC"),
        (AffixType::Fractured, "FRAC"),
        (AffixType::Crafted, "CRAFT"),
        (AffixType::Mod, "MOD"),
    ] {
        for (tier, wire_tier) in [
            (AffixTier::Unique, "unique"),
            (AffixTier::Rare, "rare"),
            (AffixTier::Magic, "magic"),
            (AffixTier::Normal, "normal"),
        ] {
            let af = RankedAffix {
                text: "+42% to Fire Resistance".to_string(),
                affix_type,
                tier,
                priority: 85,
                tag: "Fire Res".to_string(),
                mod_tier: Some(1),
                roll_pct: Some(92),
            };
            let v = serde_json::to_value(&af).expect("serialize RankedAffix");
            assert_eq!(v["text"], "+42% to Fire Resistance");
            assert_eq!(v["affix_type"], wire_affix_type);
            assert_eq!(v["tier"], wire_tier);
            assert_eq!(v["priority"], 85);
            assert_eq!(v["tag"], "Fire Res");
            assert_eq!(v["mod_tier"], 1);
            assert_eq!(v["roll_pct"], 92);

            let rt: RankedAffix = serde_json::from_value(v).expect("deserialize RankedAffix");
            assert_eq!(rt.affix_type, affix_type);
            assert_eq!(rt.tier, tier);
            assert_eq!(rt.mod_tier, Some(1));
            assert_eq!(rt.roll_pct, Some(92));
        }
    }

    // Legacy JSON omitting optional #[serde(default)] mod_tier / roll_pct
    let partial: RankedAffix = serde_json::from_value(json!({
        "text": "+50 to maximum Life",
        "affix_type": "PRE",
        "tier": "rare",
        "priority": 75,
        "tag": "Life"
    }))
    .expect("deserialize partial RankedAffix");
    assert_eq!(partial.mod_tier, None);
    assert_eq!(partial.roll_pct, None);
}

#[test]
fn wire_slot_evaluation_verdicts_decisions_skip_empty_and_partial_defaults() {
    for (verdict, wire_verdict) in [
        (SlotVerdict::Upgrade, "UPGRADE"),
        (SlotVerdict::MixedUp, "MIXED_UP"),
        (SlotVerdict::Sidegrade, "SIDEGRADE"),
        (SlotVerdict::MixedDown, "MIXED_DOWN"),
        (SlotVerdict::Downgrade, "DOWNGRADE"),
    ] {
        for (decision, wire_decision) in [
            (SlotDecision::Good, "good"),
            (SlotDecision::Analyze, "analyze"),
            (SlotDecision::Bad, "bad"),
            (SlotDecision::Unusable, "unusable"),
        ] {
            let mut ev = SlotEvaluation {
                slot: "Weapon 1".to_string(),
                equipped_name: "Iron Hammer".to_string(),
                score: 14.5,
                verdict,
                badge: "▲ UPGRADE".to_string(),
                decision,
                blockers: vec!["!Needs Lv 78".to_string()],
                advice: vec!["Higher phys DPS".to_string()],
                unequips_offhand: Some("Tower Shield".to_string()),
                simulated_socket: true,
                copied_anoint: Some("Spaghetti".to_string()),
                ..Default::default()
            };
            ev.new_stats.insert("TotalDPS".to_string(), 125_000.0);

            let v_empty_base = serde_json::to_value(&ev).expect("serialize SlotEvaluation");
            assert_eq!(v_empty_base["verdict"], wire_verdict);
            assert_eq!(v_empty_base["decision"], wire_decision);
            assert!(
                v_empty_base.get("slot_base_stats").is_none(),
                "slot_base_stats must be omitted when empty"
            );

            ev.slot_base_stats.insert("TotalDPS".to_string(), 100_000.0);
            let v_with_base = serde_json::to_value(&ev).expect("serialize with slot_base_stats");
            assert!(
                (v_with_base["slot_base_stats"]["TotalDPS"].as_f64().unwrap() - 100_000.0).abs()
                    < 1e-6
            );

            let rt: SlotEvaluation =
                serde_json::from_value(v_with_base).expect("deserialize SlotEvaluation");
            assert_eq!(rt.verdict, verdict);
            assert_eq!(rt.decision, decision);
            assert_eq!(rt.blockers, vec!["!Needs Lv 78"]);
            assert!(rt.simulated_socket);
            assert_eq!(rt.copied_anoint.as_deref(), Some("Spaghetti"));
            assert_eq!(rt.slot_base_stats.len(), 1);
        }
    }

    // Legacy JSON omitting all #[serde(default)] optional fields on SlotEvaluation
    let minimal = json!({
        "slot": "Ring 1",
        "equipped_name": "Sapphire Ring",
        "score": 4.2,
        "verdict": "UPGRADE",
        "badge": "▲ UPGRADE",
        "deltas": StatDeltas::default(),
        "skills": [],
        "advice": [],
        "guide_match": null,
        "new_stats": {}
    });
    let parsed: SlotEvaluation =
        serde_json::from_value(minimal).expect("deserialize partial SlotEvaluation");
    assert_eq!(parsed.slot, "Ring 1");
    assert_eq!(parsed.decision, SlotDecision::Unspecified);
    assert!(parsed.blockers.is_empty());
    assert!(parsed.ranked_affixes.is_empty());
    assert!(parsed.slot_base_stats.is_empty());
    assert!(parsed.unequips_offhand.is_none());
    assert!(parsed.potential.is_none());
    assert!(parsed.tier_report.is_none());
    assert!(parsed.upgrade_focus.is_none());
    assert!(!parsed.simulated_socket);
    assert!(parsed.copied_anoint.is_none());
    assert!(parsed.breakage.is_none());
}

#[test]
fn wire_upgrade_tier_report_all_codes_and_partial_defaults() {
    let expected_codes = [
        (UpgradeTierCode::U4, "U4"),
        (UpgradeTierCode::U3, "U3"),
        (UpgradeTierCode::U2, "U2"),
        (UpgradeTierCode::U1, "U1"),
        (UpgradeTierCode::Side, "SIDE"),
        (UpgradeTierCode::D1, "D1"),
        (UpgradeTierCode::D2, "D2"),
        (UpgradeTierCode::D3, "D3"),
        (UpgradeTierCode::Blocked, "BLOCKED"),
    ];
    for (code, wire_code) in expected_codes {
        let rep = UpgradeTierReport {
            tier_code: code,
            label: format!("Badge {wire_code}"),
            potential_tier_label: Some("→ MAJOR w/ Q20+Runes".to_string()),
            net_score: 18.5,
            mapping: AxisGrade {
                score: 14.0,
                grade: "A".to_string(),
                symbol: "▲".to_string(),
                summary: "+14% clear".to_string(),
            },
            bossing: AxisGrade {
                score: 21.0,
                grade: "S".to_string(),
                symbol: "★".to_string(),
                summary: "+21% boss".to_string(),
            },
            tankiness: AxisGrade {
                score: 5.0,
                grade: "B".to_string(),
                symbol: "↗".to_string(),
                summary: "+5% EHP".to_string(),
            },
            archetype: "Slam Titan".to_string(),
            weakest_vector: "Chaos Max Hit".to_string(),
            slot_leverage_pct: 22.5,
            mana_warning: true,
            tradeoff_note: Some("Loses 10% Fire Res".to_string()),
        };
        let v = serde_json::to_value(&rep).expect("serialize UpgradeTierReport");
        assert_eq!(v["tier_code"], wire_code);
        assert_eq!(v["mapping"]["grade"], "A");
        assert_eq!(v["mana_warning"], true);
        let rt: UpgradeTierReport =
            serde_json::from_value(v).expect("deserialize UpgradeTierReport");
        assert_eq!(rt.tier_code, code);
        assert_eq!(
            rt.potential_tier_label.as_deref(),
            Some("→ MAJOR w/ Q20+Runes")
        );
        assert!(rt.mana_warning);
    }

    // Verify score_to_tier covers the entire U4..=D3 wire ladder
    let ladder = [
        (25.0, UpgradeTierCode::U4),
        (15.0, UpgradeTierCode::U3),
        (8.0, UpgradeTierCode::U2),
        (3.0, UpgradeTierCode::U1),
        (0.0, UpgradeTierCode::Side),
        (-3.0, UpgradeTierCode::D1),
        (-8.0, UpgradeTierCode::D2),
        (-15.0, UpgradeTierCode::D3),
    ];
    for (score, expected_code) in ladder {
        let (code, _label) = score_to_tier(score);
        assert_eq!(code, expected_code, "score={score}");
    }

    // #[serde(default)] on UpgradeTierReport tolerates empty object
    let empty: UpgradeTierReport =
        serde_json::from_str("{}").expect("empty UpgradeTierReport defaults");
    assert_eq!(empty.tier_code, UpgradeTierCode::Unspecified);
    assert!(!empty.mana_warning);
    assert!(empty.potential_tier_label.is_none());
}

#[test]
fn wire_waystone_breakage_and_doctor_reports_roundtrip() {
    // WaystoneReport & WaystoneModRisk
    for (decision, wire_decision, verdict, wire_verdict) in [
        (
            SlotDecision::Good,
            "good",
            WaystoneVerdict::SafeToRun,
            "SAFE TO RUN",
        ),
        (
            SlotDecision::Analyze,
            "analyze",
            WaystoneVerdict::Caution,
            "CAUTION",
        ),
        (
            SlotDecision::Unusable,
            "unusable",
            WaystoneVerdict::BrickReroll,
            "BRICK / REROLL",
        ),
    ] {
        let ws = WaystoneReport {
            name: "Waystone (Tier 15)".to_string(),
            tier: 15,
            area_level: 79,
            item_rarity_pct: 95,
            pack_size_pct: 36,
            waystone_drop_pct: 260,
            decision,
            verdict,
            summary: "T15 summary".to_string(),
            mods: vec![
                WaystoneModRisk {
                    text: "Players have 60% less Recovery Rate of Life and Energy Shield"
                        .to_string(),
                    severity: WaystoneSeverity::Brick,
                    reason: "Bricks recovery".to_string(),
                },
                WaystoneModRisk {
                    text: "Monsters deal 30% extra Physical Damage as Cold".to_string(),
                    severity: WaystoneSeverity::Warn,
                    reason: "Cold spike".to_string(),
                },
                WaystoneModRisk {
                    text: "25% increased Magic Monsters".to_string(),
                    severity: WaystoneSeverity::Safe,
                    reason: "Pure juice".to_string(),
                },
            ],
        };
        let v = serde_json::to_value(&ws).expect("serialize WaystoneReport");
        assert_eq!(v["decision"], wire_decision);
        assert_eq!(v["verdict"], wire_verdict);
        assert_eq!(v["mods"][0]["severity"], "brick");
        assert_eq!(v["mods"][1]["severity"], "warn");
        assert_eq!(v["mods"][2]["severity"], "safe");
        let rt: WaystoneReport = serde_json::from_value(v).expect("deserialize WaystoneReport");
        assert_eq!(rt.verdict, verdict);
        assert_eq!(rt.mods.len(), 3);
    }

    // BreakageIssue + BuildBreakageReport
    let breakage = BuildBreakageReport {
        has_hard_break: true,
        summary: "-18 Str, -12% Cold Res, -20 Spirit, disables Slam".to_string(),
        issues: vec![
            BreakageIssue {
                kind: BreakageKind::Attr,
                severity: BreakageSeverity::Hard,
                label: "-18 Str".to_string(),
                detail: "Str drops below 150".to_string(),
            },
            BreakageIssue {
                kind: BreakageKind::Resist,
                severity: BreakageSeverity::Soft,
                label: "-12% Cold Res".to_string(),
                detail: "Cold Res 63%/75%".to_string(),
            },
            BreakageIssue {
                kind: BreakageKind::Spirit,
                severity: BreakageSeverity::Hard,
                label: "-20 Spirit".to_string(),
                detail: "Over-reserved Spirit".to_string(),
            },
            BreakageIssue {
                kind: BreakageKind::Skill,
                severity: BreakageSeverity::Hard,
                label: "Earthshatter disabled".to_string(),
                detail: "Wrong weapon class".to_string(),
            },
        ],
        fixes: vec![AutoFixOption {
            label: "Glacial Rune (+12% Cold Res)".to_string(),
            estimated_ex: 1.5,
            solves_all: false,
            detail: "Socket into Gloves".to_string(),
        }],
    };
    let bv = serde_json::to_value(&breakage).expect("serialize BuildBreakageReport");
    assert_eq!(bv["has_hard_break"], true);
    assert_eq!(bv["issues"][0]["kind"], "attr");
    assert_eq!(bv["issues"][0]["severity"], "hard");
    assert_eq!(bv["issues"][1]["kind"], "resist");
    assert_eq!(bv["issues"][1]["severity"], "soft");
    assert_eq!(bv["issues"][2]["kind"], "spirit");
    assert_eq!(bv["issues"][3]["kind"], "skill");
    assert_eq!(bv["fixes"][0]["solves_all"], false);
    let brt: BuildBreakageReport =
        serde_json::from_value(bv).expect("deserialize BuildBreakageReport");
    assert_eq!(brt.issues.len(), 4);
    assert_eq!(brt.fixes.len(), 1);

    // Partial BuildBreakageReport omits issues/fixes cleanly
    let partial_brk: BuildBreakageReport = serde_json::from_value(json!({
        "has_hard_break": false,
        "summary": "Clean"
    }))
    .expect("partial BuildBreakageReport");
    assert!(partial_brk.issues.is_empty());
    assert!(partial_brk.fixes.is_empty());

    // DoctorFinding + UpgradeRoiItem + BuildDoctorReport
    let doctor = BuildDoctorReport {
        character_summary: "Lv 90 Titan".to_string(),
        league: "Dawn of the Hunt".to_string(),
        divine_ex_rate: 120.0,
        findings: vec![
            DoctorFinding {
                severity: DoctorSeverity::Critical,
                category: DoctorCategory::Resists,
                title: "Uncapped Cold Res".to_string(),
                detail: "61% / 75%".to_string(),
                cheapest_fix: Some("2× Glacial Rune".to_string()),
                fix_cost_ex: Some(2.0),
            },
            DoctorFinding {
                severity: DoctorSeverity::Warn,
                category: DoctorCategory::StunFreeze,
                title: "Low Stun Threshold".to_string(),
                detail: "Below pinnacle threshold".to_string(),
                cheapest_fix: None,
                fix_cost_ex: None,
            },
            DoctorFinding {
                severity: DoctorSeverity::Good,
                category: DoctorCategory::Defense,
                title: "Healthy Armour".to_string(),
                detail: "18k Armour".to_string(),
                cheapest_fix: None,
                fix_cost_ex: None,
            },
        ],
        upgrade_roi: vec![
            UpgradeRoiItem {
                rank: 1,
                category: RoiCategory::Slot,
                title: "Upgrade Ring 2".to_string(),
                impact_label: "+14% DPS / +12% EHP".to_string(),
                est_cost_ex: 25.0,
                roi_score: 9.4,
                detail: "High leverage ring slot".to_string(),
                trade_url: Some(
                    "https://www.pathofexile.com/trade2/search/poe2/Standard?q=%7B%7D".to_string(),
                ),
            },
            UpgradeRoiItem {
                rank: 2,
                category: RoiCategory::Anoint,
                title: "Instill Heavy Buffer".to_string(),
                impact_label: "+18% EHP".to_string(),
                est_cost_ex: 12.0,
                roi_score: 8.8,
                detail: "3× Liquid Ire".to_string(),
                trade_url: None,
            },
        ],
        anoint_options: vec![AnointOption {
            notable: "Heavy Buffer".to_string(),
            recipe: vec!["Liquid Ire".to_string(); 3],
            cost_ex: 12.0,
            stats_summary: "+40% ES".to_string(),
            already_allocated: false,
            note: "Budget defensive pick".to_string(),
        }],
        weighted_trade_links: vec![SlotTradeLink {
            slot: "Ring 2".to_string(),
            label: "Ring 2 (Weighted)".to_string(),
            trade_url: "https://www.pathofexile.com/trade2/search/poe2/Standard?q=%7B%7D"
                .to_string(),
            top_weights_summary: "Life 1.0 · Fire Res 0.8".to_string(),
            budget_ex: 30.0,
        }],
    };
    let dv = serde_json::to_value(&doctor).expect("serialize BuildDoctorReport");
    assert_eq!(dv["findings"][0]["severity"], "critical");
    assert_eq!(dv["findings"][0]["category"], "resists");
    assert_eq!(dv["upgrade_roi"][0]["category"], "slot");
    assert_eq!(dv["upgrade_roi"][1]["category"], "anoint");
    let drt: BuildDoctorReport = serde_json::from_value(dv).expect("deserialize BuildDoctorReport");
    assert_eq!(drt.findings.len(), 3);
    assert_eq!(drt.upgrade_roi.len(), 2);

    // Partial BuildDoctorReport + partial DoctorFinding / UpgradeRoiItem defaults
    let partial_doc: BuildDoctorReport = serde_json::from_value(json!({
        "character_summary": "Lv 70",
        "league": "Standard",
        "divine_ex_rate": 100.0,
        "findings": [{
            "severity": "warn",
            "category": "spirit",
            "title": "Spirit tight",
            "detail": "0 unreserved"
        }],
        "upgrade_roi": [{
            "rank": 1,
            "category": "rune",
            "title": "Iron Rune",
            "impact_label": "+6% DPS",
            "est_cost_ex": 1.0,
            "roi_score": 6.0,
            "detail": "Cheap weapon rune"
        }]
    }))
    .expect("partial BuildDoctorReport");
    assert!(partial_doc.findings[0].cheapest_fix.is_none());
    assert!(partial_doc.findings[0].fix_cost_ex.is_none());
    assert!(partial_doc.upgrade_roi[0].trade_url.is_none());
    assert!(partial_doc.anoint_options.is_empty());
    assert!(partial_doc.weighted_trade_links.is_empty());

    // Exhaustive DoctorFinding categories & UpgradeRoiItem categories round-trip
    for (cat, wire_cat) in [
        (DoctorCategory::Defense, "defense"),
        (DoctorCategory::Resists, "resists"),
        (DoctorCategory::StunFreeze, "stun_freeze"),
        (DoctorCategory::Spirit, "spirit"),
        (DoctorCategory::Campaign, "campaign"),
        (DoctorCategory::Sockets, "sockets"),
    ] {
        let f = DoctorFinding {
            severity: DoctorSeverity::Warn,
            category: cat,
            title: format!("Check {wire_cat}"),
            detail: "detail".to_string(),
            cheapest_fix: None,
            fix_cost_ex: None,
        };
        let fv = serde_json::to_value(&f).expect("serialize DoctorFinding");
        assert_eq!(fv["category"], wire_cat);
        let frt: DoctorFinding = serde_json::from_value(fv).expect("deserialize DoctorFinding");
        assert_eq!(frt.category, cat);
    }
    for (cat, wire_cat) in [
        (RoiCategory::Slot, "slot"),
        (RoiCategory::Anoint, "anoint"),
        (RoiCategory::Gem, "gem"),
        (RoiCategory::Rune, "rune"),
        (RoiCategory::Jewel, "jewel"),
    ] {
        let item = UpgradeRoiItem {
            rank: 1,
            category: cat,
            title: format!("Upgrade {wire_cat}"),
            impact_label: "+5% DPS".to_string(),
            est_cost_ex: 10.0,
            roi_score: 5.0,
            detail: "detail".to_string(),
            trade_url: None,
        };
        let iv = serde_json::to_value(&item).expect("serialize UpgradeRoiItem");
        assert_eq!(iv["category"], wire_cat);
        let irt: UpgradeRoiItem = serde_json::from_value(iv).expect("deserialize UpgradeRoiItem");
        assert_eq!(irt.category, cat);
    }
}

#[test]
fn wire_price_estimate_contract_listing_url_and_is_live_market_price() {
    let est = PriceEstimate {
        ok: true,
        loading: false,
        source: PriceSource::Trade2Comps,
        league: "Dawn of the Hunt".to_string(),
        item_name: "Gloom Band".to_string(),
        base_name: "Ruby Ring".to_string(),
        rarity: ItemRarity::Rare,
        divine_ex_rate: 120.0,
        chaos_ex_rate: 4.0,
        quick_sell_ex: 18.0,
        fair_ex: 25.0,
        patient_ex: 34.0,
        confidence: PriceConfidence::High,
        confidence_pct: 88,
        total_matches: 142,
        comp_count: 18,
        instant_count: 11,
        in_person_count: 7,
        filtered_outliers: 2,
        fixer_warning: Some("2 stale lowballs stripped".to_string()),
        trend_7d_pct: Some(6.5),
        stack_size: None,
        trade_url: Some("https://www.pathofexile.com/trade2/search/poe2/Standard/abc".to_string()),
        relaxation_note: None,
        error: None,
        histogram: vec![PriceBucket {
            label: "20-30 Ex".to_string(),
            min_ex: 20.0,
            max_ex: 30.0,
            count: 9,
            instant_count: 6,
        }],
        comps: vec![
            ComparableListing {
                price_ex: 24.0,
                price_display: "24 Ex".to_string(),
                similarity_pct: 94,
                is_instant: true,
                is_afk: false,
                age_label: "2h".to_string(),
                age_hours: 2.0,
                seller_hash: "s1".to_string(),
                base_type: "Ruby Ring".to_string(),
                summary: "+90 Life · +40% Fire".to_string(),
                rejected_reason: None,
                listing_url: Some(
                    "https://www.pathofexile.com/trade2/search/poe2/Standard/abc".to_string(),
                ),
            },
            ComparableListing {
                price_ex: 28.0,
                price_display: "28 Ex".to_string(),
                similarity_pct: 90,
                is_instant: false,
                is_afk: true,
                age_label: "5h".to_string(),
                age_hours: 5.0,
                seller_hash: "s2".to_string(),
                base_type: "Ruby Ring".to_string(),
                summary: "+88 Life".to_string(),
                rejected_reason: None,
                listing_url: None,
            },
        ],
        active_filters: vec![PriceFilterSpec {
            id: "explicit.stat_life".to_string(),
            label: "+# to maximum Life".to_string(),
            item_value: 92.0,
            min_value: Some(78.0),
            enabled: true,
            is_anchor: true,
        }],
        options: PriceQueryOptions::default(),
        reforge_ev: Some(ReforgeEvInfo {
            input_name: "Liquid Ire".to_string(),
            output_name: "Liquid Guilt".to_string(),
            input_ex: 2.0,
            output_ex: 8.5,
            profit_ex: 2.5,
            roi_pct: 41.7,
            profitable: true,
        }),
        ange_safety: Some(AngeSafetyInfo {
            safe_floor_ex: 22.0,
            patient_list_ex: 34.0,
            is_meta_sleeper: true,
            sleeper_reasons: vec!["High Spark demand".to_string()],
            fixer_callout: None,
        }),
        sellability: Some(SellabilityInfo {
            front_median_age_hours: 4.5,
            front_count: 8,
            dominating_front_count: 1,
            dominating_share: 0.125,
            choice_weight: 1.1,
            expected_sell_hours: 9.0,
            sell_prob_24h: 0.93,
            clear_price_ex: 20.0,
            below_trade_friction: false,
        }),
    };

    let v = serde_json::to_value(&est).expect("serialize PriceEstimate");
    assert_eq!(v["source"], "trade2-comps");
    assert_eq!(v["confidence"], "HIGH");
    assert_eq!(
        v["comps"][0]["listing_url"],
        "https://www.pathofexile.com/trade2/search/poe2/Standard/abc"
    );
    assert!(
        v["comps"][1].get("listing_url").is_none(),
        "listing_url must be omitted when None"
    );
    let rt: PriceEstimate = serde_json::from_value(v).expect("deserialize PriceEstimate");
    assert_eq!(
        rt.comps[0].listing_url.as_deref(),
        est.comps[0].listing_url.as_deref()
    );
    assert!(rt.comps[1].listing_url.is_none());
    assert!((rt.options.min_roll_ratio - 0.85).abs() < 1e-9);

    // Exhaustive `is_live_market_price()` contract across live, offline, legacy, and invalid states
    for live_source in [
        PriceSource::PoeNinja,
        PriceSource::Poe2Scout,
        PriceSource::Trade2Comps,
        PriceSource::Cache,
    ] {
        let mut p = est.clone();
        p.source = live_source;
        assert!(
            p.is_live_market_price(),
            "source '{live_source}' must be recognized as live market price"
        );
    }
    for offline_source in [PriceSource::OfflineModel, PriceSource::LegacyV3Offline] {
        let mut p = est.clone();
        p.source = offline_source;
        assert!(
            !p.is_live_market_price(),
            "source '{offline_source}' must NOT be treated as live market price"
        );
    }

    let mut bad = est.clone();
    bad.ok = false;
    assert!(!bad.is_live_market_price());

    let mut loading = est.clone();
    loading.loading = true;
    assert!(!loading.is_live_market_price());

    for invalid_fair in [0.0, -1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let mut p = est.clone();
        p.fair_ex = invalid_fair;
        assert!(
            !p.is_live_market_price(),
            "fair_ex={invalid_fair} must not be live market price"
        );
    }

    // Confidence wire values round-trip cleanly
    for (conf, wire_conf) in [
        (PriceConfidence::High, "HIGH"),
        (PriceConfidence::Medium, "MEDIUM"),
        (PriceConfidence::Low, "LOW"),
    ] {
        let mut p = est.clone();
        p.confidence = conf;
        let pv = serde_json::to_value(&p).expect("serialize PriceEstimate");
        assert_eq!(pv["confidence"], wire_conf);
    }

    // Partial PriceEstimate omitting all #[serde(default)] fields deserializes cleanly
    let partial_price: PriceEstimate = serde_json::from_value(json!({
        "ok": true,
        "loading": false,
        "source": "poe.ninja",
        "league": "Standard",
        "item_name": "Divine Orb",
        "base_name": "Divine Orb",
        "rarity": "CURRENCY",
        "divine_ex_rate": 100.0,
        "chaos_ex_rate": 3.0,
        "quick_sell_ex": 95.0,
        "fair_ex": 100.0,
        "patient_ex": 105.0,
        "confidence": "HIGH",
        "confidence_pct": 95,
        "total_matches": 500,
        "comp_count": 20,
        "instant_count": 15,
        "in_person_count": 5,
        "filtered_outliers": 0
    }))
    .expect("deserialize partial PriceEstimate");
    assert!(partial_price.is_live_market_price());
    assert!((partial_price.options.min_roll_ratio - 0.85).abs() < 1e-9);
    assert!(partial_price.comps.is_empty());
    assert!(partial_price.ange_safety.is_none());
    assert!(partial_price.sellability.is_none());
}

#[test]
fn wire_lua_uppercase_rarities_partial_json_and_comparison_envelope_roundtrip() {
    // CharacterInfo camelCase wire names from Lua `get_character`
    let ch: CharacterInfo = serde_json::from_value(json!({
        "level": 92,
        "className": "Warrior",
        "ascendClassName": "Titan",
        "mainSocketGroup": 2,
        "lastCharacterHash": "deadbeef",
        "lastLeague": "Dawn of the Hunt",
        "lastRealm": "poe2"
    }))
    .expect("deserialize CharacterInfo");
    assert_eq!(ch.level, 92);
    assert_eq!(ch.class_name, "Warrior");
    assert_eq!(ch.ascend_class_name.as_deref(), Some("Titan"));
    assert_eq!(ch.main_socket_group, 2);
    assert_eq!(ch.last_league, "Dawn of the Hunt");

    let ch_val = serde_json::to_value(&ch).expect("serialize CharacterInfo");
    assert_eq!(ch_val["className"], "Warrior");
    assert_eq!(ch_val["ascendClassName"], "Titan");
    assert_eq!(ch_val["mainSocketGroup"], 2);
    assert_eq!(ch_val["lastCharacterHash"], "deadbeef");
    assert_eq!(ch_val["lastLeague"], "Dawn of the Hunt");
    assert_eq!(ch_val["lastRealm"], "poe2");

    // Empty CharacterInfo deserializes via #[serde(default)]
    let empty_ch: CharacterInfo = serde_json::from_str("{}").expect("empty CharacterInfo");
    assert_eq!(empty_ch.level, 0);
    assert!(empty_ch.class_name.is_empty());

    // Lua pob_bridge.lua uppercase rarity strings ("RARE", "UNIQUE", "MAGIC", "NORMAL", "RELIC")
    // AND Title Case clipboard strings both deserialize into typed `ItemRarity` variants
    // and serialize canonically as Title Case.
    for (lua_upper, title_case, expected_rarity) in [
        ("RARE", "Rare", ItemRarity::Rare),
        ("UNIQUE", "Unique", ItemRarity::Unique),
        ("MAGIC", "Magic", ItemRarity::Magic),
        ("NORMAL", "Normal", ItemRarity::Normal),
        ("RELIC", "Relic", ItemRarity::Relic),
    ] {
        for wire_rarity in [lua_upper, title_case] {
            let hdr: ItemHeader = serde_json::from_value(json!({
                "item_class": "Rings",
                "rarity": wire_rarity,
                "name": "Test Item",
                "base": "Ruby Ring"
            }))
            .expect("deserialize ItemHeader");
            assert_eq!(hdr.rarity, expected_rarity);
            assert_eq!(serde_json::to_value(&hdr).unwrap()["rarity"], title_case);

            // Partial ItemProps omitting #[serde(default)] fields
            let meta: ItemMeta = serde_json::from_value(json!({
                "item_name": "Test Item",
                "base_name": "Ruby Ring",
                "item_type": "Ring",
                "rarity": wire_rarity,
                "req_level": 60,
                "req_str": 0,
                "req_dex": 0,
                "req_int": 0,
                "props": {
                    "quality": 0,
                    "armour": 0.0,
                    "evasion": 0.0,
                    "energy_shield": 0.0,
                    "block_chance": 0.0,
                    "phys_dps": 0.0,
                    "ele_dps": 0.0,
                    "chaos_dps": 0.0,
                    "total_dps": 0.0,
                    "sockets": 0,
                    "mods": ["+80 to maximum Life"]
                }
            }))
            .expect("deserialize partial ItemMeta");
            assert_eq!(meta.rarity, expected_rarity);
            assert!(meta.props.raw_mods.is_empty());
            assert!(!meta.props.corrupted);
            assert_eq!(meta.props.item_level, 0);
            assert_eq!(meta.props.open_prefixes, None);
            assert_eq!(meta.props.open_suffixes, None);
            assert_eq!(meta.props.empty_sockets, 0);
        }
    }

    // Partial SkillDelta omitting `in_rotation` and partial StatDeltas omitting dynamic caps/inf flags
    let mut sk_val = serde_json::to_value(SkillDelta::default()).expect("SkillDelta to_value");
    sk_val.as_object_mut().unwrap().remove("in_rotation");
    let sk_rt: SkillDelta = serde_json::from_value(sk_val).expect("partial SkillDelta");
    assert!(!sk_rt.in_rotation);

    let mut sd_val = serde_json::to_value(StatDeltas::default()).expect("StatDeltas to_value");
    for opt_k in [
        "fire_res_max_old",
        "cold_res_max_old",
        "light_res_max_old",
        "chaos_res_max_old",
        "fire_res_max_new",
        "cold_res_max_new",
        "light_res_max_new",
        "chaos_res_max_new",
        "old_ehp_inf",
        "new_ehp_inf",
        "old_chaos_max_hit_inf",
        "new_chaos_max_hit_inf",
    ] {
        sd_val.as_object_mut().unwrap().remove(opt_k);
    }
    let sd_rt: StatDeltas = serde_json::from_value(sd_val).expect("partial StatDeltas");
    assert!(!sd_rt.old_ehp_inf && !sd_rt.new_ehp_inf && !sd_rt.new_chaos_max_hit_inf);
    assert!((sd_rt.fire_res_max_old - 0.0).abs() < 1e-9);

    // Full ComparisonResult round-trip
    let mut cmp = ComparisonResult {
        ok: true,
        error: None,
        timestamp: 1_760_000_123.5,
        elapsed_ms: 14.2,
        reloaded_build: false,
        build_file: "/builds/Titan.xml".to_string(),
        build_name: "Titan".to_string(),
        profile_name: "Titan".to_string(),
        preset_name: "tank".to_string(),
        pinned_stats: vec!["armour".to_string(), "block".to_string()],
        character: ch,
        item_header: ItemHeader {
            item_class: "Rings".to_string(),
            rarity: ItemRarity::Rare,
            name: "Gloom Band".to_string(),
            base: "Ruby Ring".to_string(),
        },
        item_meta: ItemMeta {
            item_name: "Gloom Band".to_string(),
            base_name: "Ruby Ring".to_string(),
            item_type: "Ring".to_string(),
            rarity: ItemRarity::Rare,
            req_level: 64,
            props: ItemProps {
                item_level: 82,
                open_prefixes: Some(1),
                open_suffixes: Some(0),
                raw_mods: vec![RawMod {
                    line: "+95 to maximum Life".to_string(),
                    kind: ModKind::Explicit,
                }],
                ..Default::default()
            },
            ..Default::default()
        },
        candidate_raw: "Rarity: Rare\nGloom Band\nRuby Ring".to_string(),
        best_slot_index: 0,
        slots: vec![SlotEvaluation {
            slot: "Ring 1".to_string(),
            equipped_name: "Old Ring".to_string(),
            score: 12.4,
            verdict: SlotVerdict::Upgrade,
            badge: "▲ UPGRADE".to_string(),
            decision: SlotDecision::Good,
            skills: vec![SkillDelta {
                index: 1,
                name: "Earthshatter".to_string(),
                is_main: true,
                include_in_full_dps: true,
                in_rotation: true,
                base_dps: 50_000.0,
                new_dps: 56_000.0,
                dps_delta: 6_000.0,
                dps_pct: 12.0,
                ..Default::default()
            }],
            guide_match: Some(GuideItemMatch {
                guide_name: "Slam Guide".to_string(),
                stage_name: "Endgame".to_string(),
                slot_priorities: vec!["Life".to_string()],
                matched_affixes: vec!["Life".to_string()],
                missing_affixes: vec![],
                match_pct: 100,
                summary: "1/1 matched".to_string(),
            }),
            potential: Some(PotentialSummary {
                label: "Q20 + Runes".to_string(),
                dps_pct: 15.0,
                ehp_pct: 4.0,
                armour_new: 15_000.0,
                phys_dps_new: 0.0,
            }),
            upgrade_focus: Some(UpgradeAxisFocus {
                primary_axis: "Boss / Single-Target".to_string(),
                matched_clear_keys: vec![],
                matched_boss_keys: vec!["melee_levels".to_string()],
                summary: "Boss upgrade".to_string(),
            }),
            ..Default::default()
        }],
        base_stats: HashMap::from([("Life".to_string(), 3200.0)]),
        guide_progress: Some(GuideProgress {
            guide_title: "Slam Guide".to_string(),
            provider: "pobb.in".to_string(),
            source_url: "https://pobb.in/demo".to_string(),
            stage_names: vec!["Act 1".to_string(), "Endgame".to_string()],
            active_stage_index: 1,
            active_stage_name: "Endgame".to_string(),
            allocated_in_stage: 80,
            total_in_stage: 100,
            next_nodes: vec![GuidePassiveNode {
                id: 12345,
                name: "Titanic".to_string(),
                node_type: "Notable".to_string(),
                stats: vec!["+10% Strength".to_string()],
            }],
            skill_groups: vec![GuideSkillGroupCheck {
                active_name: "Earthshatter".to_string(),
                active_equipped: true,
                supports: vec![GuideSkillCheck {
                    name: "Brutality".to_string(),
                    is_support: true,
                    equipped: true,
                }],
            }],
            slot_target_affixes: HashMap::from([("Ring".to_string(), vec!["Life".to_string()])]),
            notes: vec!["Cap Fire Res first".to_string()],
        }),
        sync_info: SyncInfo {
            character_name: "The_Wall".to_string(),
            last_sync_epoch: 1_760_000_000,
            last_sync_status: "Synced".to_string(),
            auto_sync_enabled: true,
        },
        waystone: None,
        price: None,
        price_only: false,
        sell_threshold_ex: Some(30.0),
        sell_hint: Some("Balanced ≥30 Ex".to_string()),
        sell_strictness: Some("balanced".to_string()),
        archetype_report: Some(BuildArchetypeReport::default()),
        item_demand: Some(ItemDemandReport {
            item_name: "Gloom Band".to_string(),
            category: "accessory.ring".to_string(),
            is_unique: false,
            extracted_affixes: vec![("life".to_string(), 1.0)],
            matches: vec![],
            features: ItemDemandFeatures {
                primary_role: "Defense / EHP".to_string(),
                ..Default::default()
            },
        }),
        base_craft_hint: Some(BaseCraftHint {
            badge: "iLv 82".to_string(),
            headline: "T1 Life unlocked".to_string(),
            ilvl: 82,
            worth_crafting: true,
            unlocked_highlights: vec!["T1 Life".to_string()],
            missed_breakpoints: vec![],
            drop_tier_note: None,
            open_prefixes: 1,
            open_suffixes: 0,
            is_craftable: true,
            rarity: ItemRarity::Rare,
        }),
    };
    let cmp_json = serde_json::to_string(&cmp).expect("serialize ComparisonResult");
    let cmp_rt: ComparisonResult =
        serde_json::from_str(&cmp_json).expect("deserialize ComparisonResult");
    assert!(cmp_rt.ok);
    assert_eq!(cmp_rt.item_meta.rarity, ItemRarity::Rare);
    assert_eq!(cmp_rt.slots[0].decision, SlotDecision::Good);
    assert_eq!(cmp_rt.sell_strictness.as_deref(), Some("balanced"));
    assert_eq!(cmp_rt.base_craft_hint.as_ref().map(|h| h.ilvl), Some(82));

    // Legacy ComparisonResult JSON omitting optional #[serde(default)] fields
    let mut cmp_val = serde_json::to_value(&cmp).expect("ComparisonResult to_value");
    let obj = cmp_val.as_object_mut().unwrap();
    for opt_key in [
        "waystone",
        "price",
        "price_only",
        "sell_threshold_ex",
        "sell_hint",
        "sell_strictness",
        "archetype_report",
        "item_demand",
        "base_craft_hint",
    ] {
        obj.remove(opt_key);
    }
    let legacy_cmp: ComparisonResult =
        serde_json::from_value(cmp_val).expect("deserialize legacy ComparisonResult");
    assert!(legacy_cmp.ok);
    assert!(!legacy_cmp.price_only);
    assert!(legacy_cmp.sell_threshold_ex.is_none());
    assert!(legacy_cmp.base_craft_hint.is_none());

    // ComparisonEnvelope flattens ComparisonResult and conditionally includes `tablet_relic`
    cmp.slots.clear();
    let env_none = ComparisonEnvelope {
        result: cmp.clone(),
        tablet_relic: None,
    };
    let v_none = serde_json::to_value(&env_none).expect("serialize ComparisonEnvelope None");
    assert_eq!(v_none["ok"], true);
    assert_eq!(v_none["build_name"], "Titan");
    assert!(
        v_none.get("tablet_relic").is_none(),
        "tablet_relic must be omitted when None"
    );

    let env_some = ComparisonEnvelope {
        result: cmp,
        tablet_relic: Some(TabletRelicReport {
            kind: TabletRelicKind::PrecursorTablet,
            name: "Breach Precursor Tablet".to_string(),
            base: "Breach Precursor Tablet".to_string(),
            rarity: ItemRarity::Rare,
            mechanic: TabletMechanic::Breach,
            relic_shape: None,
            maps_in_range: Some(10),
            item_level: Some(80),
            unidentified: false,
            corrupted: false,
            tier: TabletTier::A,
            verdict: TabletVerdict::KeepJuice,
            juice_score: 78,
            synergies: vec!["Extra Splinters".to_string()],
            plain_summary: "Strong Breach tablet".to_string(),
            mods: vec![TabletRelicModScore {
                text: "20% increased Breach Splinters".to_string(),
                tag: "Splinters".to_string(),
                tier: TabletTier::A,
                rolled_value: Some(20.0),
                points: 25,
                note: "High value".to_string(),
            }],
            economy_price_ex: Some(15.0),
        }),
    };
    let v_some = serde_json::to_value(&env_some).expect("serialize ComparisonEnvelope Some");
    assert_eq!(v_some["ok"], true);
    assert_eq!(v_some["tablet_relic"]["verdict"], "KEEP / JUICE");
    assert_eq!(v_some["tablet_relic"]["tier"], "A");
    assert_eq!(v_some["tablet_relic"]["mods"][0]["tier"], "A");
    let env_rt: ComparisonEnvelope =
        serde_json::from_value(v_some).expect("deserialize ComparisonEnvelope");
    assert_eq!(
        env_rt.tablet_relic.as_ref().map(|t| t.verdict),
        Some(TabletVerdict::KeepJuice)
    );
}

#[test]
fn wire_all_domain_enums_exact_roundtrip_aliases_and_unknown_fallback() {
    fn assert_enum_wire<T>(cases: &[(T, &str)], fallback: T)
    where
        T: Copy + PartialEq + std::fmt::Debug + serde::Serialize + for<'de> serde::Deserialize<'de>,
    {
        for &(variant, expected_wire) in cases {
            let v = serde_json::to_value(variant).expect("serialize enum variant");
            assert_eq!(
                v,
                Value::String(expected_wire.to_string()),
                "serialize mismatch for {variant:?}"
            );
            let rt: T = serde_json::from_value(v).expect("deserialize enum variant");
            assert_eq!(
                rt, variant,
                "round-trip mismatch for wire {expected_wire:?}"
            );
        }
        let unknown: T = serde_json::from_value(Value::String("__future_wire_variant__".into()))
            .expect("unknown future wire string must fall back via #[serde(other)]");
        assert_eq!(unknown, fallback, "unexpected #[serde(other)] fallback");
    }

    assert_enum_wire(
        &[
            (ModKind::Implicit, "implicit"),
            (ModKind::Enchant, "enchant"),
            (ModKind::Rune, "rune"),
            (ModKind::Explicit, "explicit"),
            (ModKind::Fractured, "fractured"),
            (ModKind::Forgemarked, "forgemarked"),
            (ModKind::Crafted, "crafted"),
        ],
        ModKind::Explicit,
    );
    assert_enum_wire(
        &[
            (AffixType::Prefix, "PRE"),
            (AffixType::Suffix, "SUF"),
            (AffixType::Implicit, "IMP"),
            (AffixType::Rune, "RUNE"),
            (AffixType::Enchant, "ENC"),
            (AffixType::Fractured, "FRAC"),
            (AffixType::Crafted, "CRAFT"),
            (AffixType::Mod, "MOD"),
        ],
        AffixType::Mod,
    );
    assert_enum_wire(
        &[
            (AffixTier::Unique, "unique"),
            (AffixTier::Rare, "rare"),
            (AffixTier::Magic, "magic"),
            (AffixTier::Normal, "normal"),
        ],
        AffixTier::Normal,
    );
    assert_enum_wire(
        &[
            (ItemRarity::Normal, "Normal"),
            (ItemRarity::Magic, "Magic"),
            (ItemRarity::Rare, "Rare"),
            (ItemRarity::Unique, "Unique"),
            (ItemRarity::Relic, "Relic"),
            (ItemRarity::Currency, "Currency"),
            (ItemRarity::Gem, "Gem"),
            (ItemRarity::DivinationCard, "Divination Card"),
            (ItemRarity::Unknown, ""),
        ],
        ItemRarity::Unknown,
    );
    // ItemRarity Lua uppercase & lowercase deserialization aliases
    for (alias, expected) in [
        ("NORMAL", ItemRarity::Normal),
        ("normal", ItemRarity::Normal),
        ("MAGIC", ItemRarity::Magic),
        ("magic", ItemRarity::Magic),
        ("RARE", ItemRarity::Rare),
        ("rare", ItemRarity::Rare),
        ("UNIQUE", ItemRarity::Unique),
        ("unique", ItemRarity::Unique),
        ("RELIC", ItemRarity::Relic),
        ("relic", ItemRarity::Relic),
        ("CURRENCY", ItemRarity::Currency),
        ("currency", ItemRarity::Currency),
        ("GEM", ItemRarity::Gem),
        ("gem", ItemRarity::Gem),
        ("DIVINATION CARD", ItemRarity::DivinationCard),
        ("divination card", ItemRarity::DivinationCard),
    ] {
        let parsed: ItemRarity =
            serde_json::from_value(Value::String(alias.to_string())).expect("alias ItemRarity");
        assert_eq!(parsed, expected, "alias {alias:?}");
    }
    assert_enum_wire(
        &[
            (SlotDecision::Good, "good"),
            (SlotDecision::Analyze, "analyze"),
            (SlotDecision::Bad, "bad"),
            (SlotDecision::Unusable, "unusable"),
            (SlotDecision::Unspecified, ""),
        ],
        SlotDecision::Unspecified,
    );
    assert_enum_wire(
        &[
            (WaystoneVerdict::SafeToRun, "SAFE TO RUN"),
            (WaystoneVerdict::Caution, "CAUTION"),
            (WaystoneVerdict::BrickReroll, "BRICK / REROLL"),
            (WaystoneVerdict::Unidentified, "UNIDENTIFIED"),
        ],
        WaystoneVerdict::Unidentified,
    );
    assert_enum_wire(
        &[
            (SlotVerdict::Upgrade, "UPGRADE"),
            (SlotVerdict::MixedUp, "MIXED_UP"),
            (SlotVerdict::Sidegrade, "SIDEGRADE"),
            (SlotVerdict::MixedDown, "MIXED_DOWN"),
            (SlotVerdict::Downgrade, "DOWNGRADE"),
            (SlotVerdict::SafeToRun, "SAFE TO RUN"),
            (SlotVerdict::Caution, "CAUTION"),
            (SlotVerdict::BrickReroll, "BRICK / REROLL"),
            (SlotVerdict::Unidentified, "UNIDENTIFIED"),
            (SlotVerdict::ParseError, "PARSE ERROR"),
            (SlotVerdict::Unspecified, ""),
        ],
        SlotVerdict::Unspecified,
    );
    assert_enum_wire(
        &[
            (UpgradeTierCode::U4, "U4"),
            (UpgradeTierCode::U3, "U3"),
            (UpgradeTierCode::U2, "U2"),
            (UpgradeTierCode::U1, "U1"),
            (UpgradeTierCode::Side, "SIDE"),
            (UpgradeTierCode::D1, "D1"),
            (UpgradeTierCode::D2, "D2"),
            (UpgradeTierCode::D3, "D3"),
            (UpgradeTierCode::Blocked, "BLOCKED"),
            (UpgradeTierCode::Unspecified, ""),
        ],
        UpgradeTierCode::Unspecified,
    );
    assert_enum_wire(
        &[
            (PriceConfidence::High, "HIGH"),
            (PriceConfidence::Medium, "MEDIUM"),
            (PriceConfidence::Low, "LOW"),
            (PriceConfidence::None, ""),
        ],
        PriceConfidence::None,
    );
    assert_enum_wire(
        &[
            (PriceSource::PoeNinja, "poe.ninja"),
            (PriceSource::Poe2Scout, "poe2scout"),
            (PriceSource::Trade2Comps, "trade2-comps"),
            (PriceSource::Cache, "cache"),
            (PriceSource::OfflineModel, "offline-model"),
            (PriceSource::LegacyV3Offline, "v3-offline"),
            (PriceSource::Unknown, ""),
        ],
        PriceSource::Unknown,
    );
    assert_enum_wire(
        &[
            (WaystoneSeverity::Brick, "brick"),
            (WaystoneSeverity::Warn, "warn"),
            (WaystoneSeverity::Safe, "safe"),
        ],
        WaystoneSeverity::Safe,
    );
    assert_enum_wire(
        &[
            (BreakageKind::Attr, "attr"),
            (BreakageKind::Resist, "resist"),
            (BreakageKind::Spirit, "spirit"),
            (BreakageKind::Skill, "skill"),
        ],
        BreakageKind::Attr,
    );
    assert_enum_wire(
        &[
            (BreakageSeverity::Hard, "hard"),
            (BreakageSeverity::Soft, "soft"),
        ],
        BreakageSeverity::Soft,
    );
    assert_enum_wire(
        &[
            (DoctorSeverity::Critical, "critical"),
            (DoctorSeverity::Warn, "warn"),
            (DoctorSeverity::Good, "good"),
        ],
        DoctorSeverity::Good,
    );
    assert_enum_wire(
        &[
            (DoctorCategory::Defense, "defense"),
            (DoctorCategory::Resists, "resists"),
            (DoctorCategory::StunFreeze, "stun_freeze"),
            (DoctorCategory::Spirit, "spirit"),
            (DoctorCategory::Campaign, "campaign"),
            (DoctorCategory::Sockets, "sockets"),
        ],
        DoctorCategory::Defense,
    );
    assert_enum_wire(
        &[
            (RoiCategory::Slot, "slot"),
            (RoiCategory::Anoint, "anoint"),
            (RoiCategory::Gem, "gem"),
            (RoiCategory::Rune, "rune"),
            (RoiCategory::Jewel, "jewel"),
        ],
        RoiCategory::Slot,
    );
    assert_enum_wire(
        &[
            (TradeTier::God, "GOD"),
            (TradeTier::S, "S"),
            (TradeTier::A, "A"),
            (TradeTier::B, "B"),
            (TradeTier::C, "C"),
            (TradeTier::Skip, "SKIP"),
        ],
        TradeTier::Skip,
    );
    assert_enum_wire(
        &[
            (TabletTier::S, "S"),
            (TabletTier::A, "A"),
            (TabletTier::B, "B"),
            (TabletTier::C, "C"),
        ],
        TabletTier::C,
    );
    assert_enum_wire(
        &[
            (TabletVerdict::KeepJuice, "KEEP / JUICE"),
            (TabletVerdict::Sellable, "SELLABLE"),
            (TabletVerdict::Solid, "SOLID"),
            (TabletVerdict::Craft, "CRAFT"),
            (TabletVerdict::Reforge, "REFORGE 3:1"),
        ],
        TabletVerdict::Solid,
    );
}

#[test]
fn wire_craft_data_json_contracts_camel_case_and_variants() {
    // ModPoolKind lowercase + aliases + unknown fallback
    for (wire, expected) in [
        ("item", ModPoolKind::Item),
        ("veiled", ModPoolKind::Veiled),
        ("bloodmarked", ModPoolKind::Bloodmarked),
        ("jewel", ModPoolKind::Jewel),
        ("corrupted", ModPoolKind::Corrupted),
        ("flask", ModPoolKind::Flask),
        ("charm", ModPoolKind::Charm),
        ("assassincoin", ModPoolKind::AssassinCoin),
        ("assassin_coin", ModPoolKind::AssassinCoin),
        ("assassinCoin", ModPoolKind::AssassinCoin),
        ("future_league_pool", ModPoolKind::Unknown),
    ] {
        let parsed: ModPoolKind =
            serde_json::from_value(Value::String(wire.to_string())).expect("parse ModPoolKind");
        assert_eq!(parsed, expected, "pool={wire}");
    }

    // CraftMod camelCase wire contract & default level = 1
    let mod_prefix: CraftMod = serde_json::from_value(json!({
        "id": "IncreasedLife13",
        "pool": "item",
        "affix": "Prefix",
        "name": "Rapturous",
        "group": "IncreasedLife",
        "level": 80,
        "stats": ["+(225-250) to maximum Life"],
        "weightKeys": ["body_armour", "default"],
        "weightVals": [1000, 0],
        "modTags": ["resource", "life"],
        "addedTags": [],
        "tradeHashes": [3299347043u64]
    }))
    .expect("deserialize CraftMod Prefix");
    assert_eq!(mod_prefix.slot(), AffixSlot::Prefix);
    assert_eq!(mod_prefix.level, 80);
    assert_eq!(mod_prefix.weight_keys, vec!["body_armour", "default"]);
    assert_eq!(mod_prefix.trade_hashes, vec![3299347043u64]);

    let mod_suffix: CraftMod = serde_json::from_value(json!({
        "id": "FireResistance8",
        "pool": "item",
        "affix": "Suffix"
    }))
    .expect("deserialize partial CraftMod Suffix");
    assert_eq!(mod_suffix.slot(), AffixSlot::Suffix);
    assert_eq!(
        mod_suffix.level, 1,
        "omitted CraftMod.level must default to 1"
    );

    let mod_json = serde_json::to_value(&mod_prefix).expect("serialize CraftMod");
    assert!(mod_json.get("weightKeys").is_some());
    assert!(mod_json.get("weightVals").is_some());
    assert!(mod_json.get("modTags").is_some());
    assert!(mod_json.get("addedTags").is_some());
    assert!(mod_json.get("tradeHashes").is_some());

    // CraftEssence camelCase & EssenceTier contracts
    let ess: CraftEssence = serde_json::from_value(json!({
        "id": "PerfectEssenceOfBattle",
        "name": "Perfect Essence of Battle",
        "tier": "Perfect",
        "tierLevel": 75,
        "essenceType": "Attack",
        "mods": { "Two Hand Mace": "AttackSkillLevels6" }
    }))
    .expect("deserialize CraftEssence");
    assert_eq!(ess.tier_enum(), EssenceTier::Perfect);
    assert!(ess.tier_enum().is_rare_only());
    assert!(!ess.tier_enum().is_magic_only());
    assert_eq!(ess.tier_level, 75);
    assert_eq!(ess.essence_type, "Attack");
    let ess_val = serde_json::to_value(&ess).expect("serialize CraftEssence");
    assert_eq!(ess_val["tier"], "Perfect");
    assert_eq!(ess_val["tierLevel"], 75);
    assert_eq!(ess_val["essenceType"], "Attack");

    for (tier_str, magic_only, rare_only) in [
        ("Lesser", true, false),
        ("Normal", true, false),
        ("Greater", true, false),
        ("Perfect", false, true),
        ("Corrupted", false, true),
    ] {
        let t = EssenceTier::from_str_lossy(tier_str);
        assert_eq!(t.is_magic_only(), magic_only, "tier={tier_str}");
        assert_eq!(t.is_rare_only(), rare_only, "tier={tier_str}");
    }

    // CraftLiquidEmotion ("jewel" & "anoint") camelCase wire contracts
    let emo_jewel: CraftLiquidEmotion = serde_json::from_value(json!({
        "name": "Liquid Paranoia",
        "notable": "",
        "recipe": ["Liquid Paranoia"],
        "stats": ["Ruby Prefix: 10% increased Attack Damage"],
        "kind": "jewel",
        "tierLevel": 4,
        "radiusJewel": false,
        "mods": { "Ruby": { "Prefix": "JewelAttackDamage" } }
    }))
    .expect("deserialize CraftLiquidEmotion jewel");
    assert_eq!(emo_jewel.kind, "jewel");
    assert_eq!(emo_jewel.tier_level, 4);
    assert!(!emo_jewel.radius_jewel);

    let emo_anoint: CraftLiquidEmotion = serde_json::from_value(json!({
        "name": "Heavy Buffer",
        "notable": "Heavy Buffer",
        "recipe": ["Liquid Ire", "Liquid Guilt", "Liquid Greed"],
        "stats": ["40% increased maximum Energy Shield"],
        "kind": "anoint"
    }))
    .expect("deserialize CraftLiquidEmotion anoint");
    assert_eq!(emo_anoint.kind, "anoint");
    assert_eq!(emo_anoint.recipe.len(), 3);
    let emo_val = serde_json::to_value(&emo_jewel).expect("serialize CraftLiquidEmotion");
    assert_eq!(emo_val["tierLevel"], 4);
    assert_eq!(emo_val["radiusJewel"], false);

    // CraftRuneSlot ("Rune" / "Soul Core") & CraftRune camelCase + "type" rename
    let rune: CraftRune = serde_json::from_value(json!({
        "name": "Iron Rune",
        "slots": {
            "weapon": {
                "type": "Rune",
                "stats": ["20% increased Physical Damage"],
                "bonded": ["5% increased Attack Speed"],
                "levelReq": 1,
                "limit": 0,
                "localMod": true,
                "tradeHashes": [111u64]
            },
            "armour": {
                "type": "Soul Core",
                "stats": ["20% increased Armour, Evasion and Energy Shield"],
                "bonded": [],
                "levelReq": 52,
                "limit": 1,
                "localMod": false,
                "tradeHashes": [222u64]
            }
        }
    }))
    .expect("deserialize CraftRune");
    let weapon_slot: &CraftRuneSlot = &rune.slots["weapon"];
    assert_eq!(weapon_slot.rune_type, "Rune");
    assert!(weapon_slot.local_mod);
    assert_eq!(weapon_slot.level_req, 1);
    let armour_slot: &CraftRuneSlot = &rune.slots["armour"];
    assert_eq!(armour_slot.rune_type, "Soul Core");
    assert_eq!(armour_slot.limit, 1);

    let rune_val = serde_json::to_value(&rune).expect("serialize CraftRune");
    assert_eq!(rune_val["slots"]["weapon"]["type"], "Rune");
    assert_eq!(rune_val["slots"]["weapon"]["localMod"], true);
    assert_eq!(rune_val["slots"]["armour"]["type"], "Soul Core");
    assert_eq!(rune_val["slots"]["armour"]["levelReq"], 52);

    // Full CraftPoolExport camelCase wire round-trip -> CraftPool::from_json
    let export = CraftPoolExport {
        pob_version: "0.9.0".to_string(),
        bases: vec![CraftBase {
            id: "BodyStr1".to_string(),
            name: "Plate Vest".to_string(),
            item_type: "Body Armour".to_string(),
            sub_type: "Armour".to_string(),
            tags: vec!["armour".to_string(), "body_armour".to_string()],
            implicit: String::new(),
            max_prefixes: 3,
            max_suffixes: 3,
            armour: 120.0,
            req_level: 1,
            socket_limit: 2,
            ..Default::default()
        }],
        renamed_bases: HashMap::from([("Old Vest".to_string(), "Plate Vest".to_string())]),
        mods: vec![mod_prefix, mod_suffix],
        essences: vec![ess],
        liquid_emotions: vec![emo_jewel, emo_anoint],
        runes: vec![rune],
    };
    let export_json = serde_json::to_string(&export).expect("serialize CraftPoolExport");
    let export_val: Value = serde_json::from_str(&export_json).expect("parse export JSON");
    assert_eq!(export_val["pobVersion"], "0.9.0");
    assert_eq!(export_val["bases"][0]["type"], "Body Armour");
    assert_eq!(export_val["bases"][0]["maxPrefixes"], 3);
    assert!(export_val.get("renamedBases").is_some());
    assert!(export_val.get("liquidEmotions").is_some());

    let pool = CraftPool::from_json(&export_json).expect("CraftPool::from_json");
    assert_eq!(pool.pob_version, "0.9.0");
    assert_eq!(pool.bases.len(), 1);
    assert_eq!(pool.mods.len(), 2);
    assert_eq!(pool.essences.len(), 1);
    assert_eq!(pool.liquid_emotions.len(), 2);
    assert_eq!(pool.runes.len(), 1);
}

// =============================================================================
// 2. Trade Ranker HTTP Wire Contract (`src/trade_http.rs` & `assets/trade_ranker.js`)
// =============================================================================

#[test]
fn trade_http_constants_port_and_rate_resolution_contract() {
    assert_eq!(DEFAULT_TRADE_HTTP_PORT, 47621);
    assert!((DEFAULT_DIVINE_EXALT_RATE - 100.0).abs() < 1e-9);
    assert!((DEFAULT_CHAOS_EXALT_RATE - 3.0).abs() < 1e-9);
    assert_eq!(BOOKMARKLET_VER, 9);

    // Port resolution with env override & privileged-port floor (> 1024)
    {
        let _lock = test_env_lock();
        let _clear = ScopedEnvVar::remove("POE2_OVERLAY_HTTP_PORT");

        let mut cfg = AppConfig::default();
        assert_eq!(resolve_port(&cfg), 47621);

        cfg.trade.port = 48123;
        assert_eq!(resolve_port(&cfg), 48123);

        // Privileged ports (<= 1024) fall back to DEFAULT_TRADE_HTTP_PORT
        cfg.trade.port = 1024;
        assert_eq!(resolve_port(&cfg), 47621);
        cfg.trade.port = 80;
        assert_eq!(resolve_port(&cfg), 47621);

        // Env override > 1024 takes precedence over config
        cfg.trade.port = 48123;
        {
            let _env = ScopedEnvVar::set("POE2_OVERLAY_HTTP_PORT", "49000");
            assert_eq!(resolve_port(&cfg), 49000);
        }
        // Invalid or privileged env override falls back to config port
        {
            let _env = ScopedEnvVar::set("POE2_OVERLAY_HTTP_PORT", "80");
            assert_eq!(resolve_port(&cfg), 48123);
        }
        {
            let _env = ScopedEnvVar::set("POE2_OVERLAY_HTTP_PORT", "not-a-port");
            assert_eq!(resolve_port(&cfg), 48123);
        }
    }

    // Divine & Chaos rate resolution fallback for non-positive / non-finite values
    let mut cfg = AppConfig::default();
    cfg.trade.divine_exalt_rate = 240.0;
    cfg.trade.chaos_exalt_rate = 8.5;
    assert!((resolve_divine_exalt_rate(&cfg) - 240.0).abs() < 1e-9);
    assert!((resolve_chaos_exalt_rate(&cfg) - 8.5).abs() < 1e-9);

    for bad in [0.0, -5.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        cfg.trade.divine_exalt_rate = bad;
        cfg.trade.chaos_exalt_rate = bad;
        assert!((resolve_divine_exalt_rate(&cfg) - DEFAULT_DIVINE_EXALT_RATE).abs() < 1e-9);
        assert!((resolve_chaos_exalt_rate(&cfg) - DEFAULT_CHAOS_EXALT_RATE).abs() < 1e-9);
    }
}

#[test]
fn trade_http_price_and_freshness_wire_parsers_cover_all_tokens() {
    // Currency conversions, fractions, European commas, shards, and Gold fee suffixes
    assert_eq!(
        parse_price_exalt_with_rates("25× Exalted Orb", 150.0, 5.0),
        (Some(25.0), None)
    );
    assert_eq!(
        parse_price_exalt_with_rates("2× Divine Orb", 150.0, 5.0),
        (Some(300.0), Some(2.0))
    );
    assert_eq!(
        parse_price_exalt_with_rates("10× Divine Shards", 100.0, 3.0),
        (Some(50.0), Some(0.5))
    );
    assert_eq!(
        parse_price_exalt_with_rates("3/4 div", 120.0, 3.0),
        (Some(90.0), Some(0.75))
    );
    assert_eq!(
        parse_price_exalt_with_rates("1,5 div", 100.0, 3.0),
        (Some(150.0), Some(1.5))
    );
    assert_eq!(
        parse_price_exalt_with_rates(".5 div", 120.0, 3.0),
        (Some(60.0), Some(0.5))
    );
    assert_eq!(
        parse_price_exalt_with_rates("1,250 Exalted Orb", 100.0, 3.0),
        (Some(1250.0), None)
    );
    assert_eq!(
        parse_price_exalt_with_rates("4× Chaos Orb", 100.0, 6.0),
        (Some(24.0), None)
    );
    assert_eq!(
        parse_price_exalt_with_rates("1× Orb of Annulment", 100.0, 3.0),
        (Some(15.0), None)
    );
    assert_eq!(
        parse_price_exalt_with_rates("20× Exalted Orb Fee: 2,500 Gold", 120.0, 3.0),
        (Some(20.0), None)
    );
    assert_eq!(
        parse_price_exalt_with_rates("2,500 Gold", 120.0, 3.0),
        (None, None)
    );
    // Invalid rates safely fall back to DEFAULT_DIVINE_EXALT_RATE / DEFAULT_CHAOS_EXALT_RATE
    assert_eq!(
        parse_price_exalt_with_rates("1 div", f64::NAN, f64::NAN),
        (Some(DEFAULT_DIVINE_EXALT_RATE), Some(1.0))
    );
    assert_eq!(
        parse_price_exalt_with_rates("1 chaos", -1.0, 0.0),
        (Some(DEFAULT_CHAOS_EXALT_RATE), None)
    );

    // Every wire freshness token expected by `assets/trade_ranker.js`'s `safeFresh` allowlist
    let valid_fresh_tokens: HashSet<&str> = HashSet::from([
        "INSTANT", "HOT", "FRESH", "RECENT", "STALE", "AFK", "DND", "OFFLINE",
    ]);
    let cases = [
        ("listed 5 days ago", "Instant Buyout (AFK)", "INSTANT"),
        ("listed 10 minutes ago", "Offline", "OFFLINE"),
        ("listed 10 minutes ago", "DND", "DND"),
        ("listed 10 minutes ago", "Online (Do Not Disturb)", "DND"),
        ("listed 10 minutes ago", "Online (AFK)", "AFK"),
        ("listed just now", "Online", "HOT"),
        ("listed 3 hours ago", "Online", "HOT"),
        ("listed 4 hours ago", "Online", "FRESH"),
        ("listed 24 hours ago", "Online", "FRESH"),
        ("listed yesterday", "Online", "FRESH"),
        ("listed 25 hours ago", "Online", "RECENT"),
        ("listed 72 hours ago", "Online", "RECENT"),
        ("", "Online", "RECENT"),
        ("listed 4 days ago", "Online", "STALE"),
        ("listed last week", "Online", "STALE"),
        ("listed a year ago", "Online", "STALE"),
    ];
    let mut seen = HashSet::new();
    for (age, status, expected_tag) in cases {
        let (_hours, tag) = parse_age_hours(age, status);
        assert_eq!(tag, expected_tag, "age={age:?}, status={status:?}");
        assert!(
            valid_fresh_tokens.contains(tag.as_str()),
            "tag '{tag}' must be in trade_ranker.js safeFresh set"
        );
        seen.insert(tag);
    }
    assert_eq!(
        seen.len(),
        valid_fresh_tokens.len(),
        "all 8 freshness wire tokens must be exercised"
    );
}

#[test]
fn trade_ranker_js_and_setup_html_wire_schema_contract() {
    // Exact tier and freshness validation regexes in assets/trade_ranker.js
    assert!(
        TRADE_RANKER_JS
            .contains("const safeTier = t => /^(?:GOD|[SABC]|SKIP)$/.test(t) ? t : 'C';"),
        "trade_ranker.js must lock safeTier regex to GOD/S/A/B/C/SKIP"
    );
    assert!(
        TRADE_RANKER_JS.contains(
            "const safeFresh = f => /^(?:INSTANT|HOT|FRESH|RECENT|STALE|AFK|DND|OFFLINE)$/.test(f) ? f : 'RECENT';"
        ),
        "trade_ranker.js must lock safeFresh regex to INSTANT/HOT/FRESH/RECENT/STALE/AFK/DND/OFFLINE"
    );

    // Exact /rank and /inspect request JSON wire fields & headers
    for req_token in [
        "API + '/rank'",
        "API + '/inspect'",
        "'Content-Type': 'application/json'",
        "client_id: CLIENT_ID",
        "focus_skill: state.focus",
        "sort_by: state.sort",
        "fresh_only: false",
        "normalize_q20: state.q20",
        "payload.divine_exalt_rate",
        "items: chunk",
        "price_text: priceText",
        "age_text:",
        "online_status: statusTxt",
        "raw_text: rawText",
    ] {
        assert!(
            TRADE_RANKER_JS.contains(req_token),
            "trade_ranker.js missing request wire contract token: {req_token}"
        );
    }

    // Exact /rank response & BaseScoreParts fields consumed by client-side re-ranking
    for resp_token in [
        "data.build_name",
        "data.character_class",
        "data.level",
        "data.main_skill",
        "data.elapsed_ms",
        "data.bookmarklet_version",
        "data.live_divine_exalt_rate",
        "data.divine_exalt_rate",
        "data.available_skills",
        "data.items",
        "data.build_rev",
        "data?.cancelled",
        "data.reason === 'build_changed'",
        "opt.base_score_parts",
        "p.ehp_pct",
        "p.ehp_inf",
        "p.max_hit_pct",
        "p.res_bonus",
        "p.qol_bonus",
        "p.guide_bonus",
        "p.fresh_bonus",
        "p.blocker_penalty",
        "p.price_raw_divines",
        "p.price_exalt",
        "p.weights",
        "p.unusable",
        "p.hard_equip_blocked",
        "p0.freshness || raw.freshness",
        "p0.age_hours ?? raw.age_hours",
        "p.main_label",
        "p.main_dps_old",
        "p.main_dps_new",
        "p.main_dps_pct",
        "p.combo_dps_old",
        "p.combo_dps_new",
        "p.combo_dps_pct",
        "raw.slot_options",
        "it.value_score",
        "opt.decision || raw.decision",
        "opt.verdict || raw.verdict",
    ] {
        assert!(
            TRADE_RANKER_JS.contains(resp_token),
            "trade_ranker.js missing response wire contract token: {resp_token}"
        );
    }

    // Contract: RankedTradeItem omits `raw_text` on server serialize, so HUD inspect reads from local rowMap
    assert!(
        TRADE_RANKER_JS.contains("rowMap.get(it.id)?.raw_text"),
        "HUD inspect must source raw_text from local rowMap since RankedTradeItem omits raw_text"
    );
    assert!(
        !TRADE_RANKER_JS.contains("it.raw_text"),
        "trade_ranker.js must not expect raw_text back on server RankedTradeItem"
    );

    // Exact template placeholders expected by trade_http.rs
    for ph in ["__PORT__", "__BOOKMARKLET_VER__", "__DIV_RATE__"] {
        assert!(
            TRADE_RANKER_JS.contains(ph),
            "trade_ranker.js missing template placeholder {ph}"
        );
    }
    for ph in [
        "__PORT__",
        "__BUILD__",
        "__LEVEL__",
        "__CLASS__",
        "__HREF__",
        "__SYNC__",
        "__BOOKMARKLET_VER__",
        "__DIV_RATE__",
    ] {
        assert!(
            TRADE_SETUP_HTML.contains(ph),
            "trade_setup.html missing template placeholder {ph}"
        );
    }
}

// =============================================================================
// 3. Config TOML Round-Trip & Normalization (`src/config.rs`)
// =============================================================================

#[test]
fn config_toml_defaults_full_roundtrip_unknown_fields_and_legacy_migration() {
    // Exact default contract
    let def = AppConfig::default();
    assert_eq!(def.config_version, CURRENT_CONFIG_VERSION);
    assert_eq!(def.ui.theme, "t3");
    assert_eq!(def.ui.anchor, "top-right");
    assert_eq!(def.ui.margin_x, 18);
    assert_eq!(def.ui.margin_y, 42);
    assert_eq!(def.ui.pos_x, None);
    assert_eq!(def.ui.pos_y, None);
    assert_eq!(def.ui.width, 510);
    assert!((def.ui.scale - 1.0).abs() < 1e-9);
    assert!(def.ui.auto_scale);
    assert!(def.ui.hide_on_focus_loss);
    assert_eq!(def.ui.auto_hide_ms, 14_000);
    assert!(!def.ui.compact_default);
    assert!((def.ui.opacity - 0.96).abs() < 1e-9);
    assert_eq!(def.ui.monitor, None);
    assert_eq!(def.ui.renderer, "auto");
    assert!(def.sync.auto_sync);
    assert!(def.sync.sync_on_startup);
    assert_eq!(def.sync.cooldown_secs, 20);
    assert_eq!(def.sync.zone_settle_ms, 2500);
    assert!(def.sync.exit_when_game_closes);
    assert_eq!(def.trade.port, 47621);
    assert!((def.trade.divine_exalt_rate - 100.0).abs() < 1e-9);
    assert!((def.trade.chaos_exalt_rate - 3.0).abs() < 1e-9);
    assert!(def.waystone.danger_mods.is_empty());
    assert!(def.price.enabled);
    assert!(def.price.auto_price_rares);
    assert_eq!(def.price.rare_debounce_ms, 900);
    assert!((def.price.default_min_roll_ratio - 0.85).abs() < 1e-9);
    assert!(!def.price.instant_only_default);
    assert!(!def.price.same_base_default);
    assert!(!def.price.match_corrupted_default);
    assert_eq!(def.price.sell_strictness, "balanced");
    assert_eq!(def.default_profile.build_match, "*");
    assert_eq!(def.default_profile.preset, "balanced");
    assert_eq!(
        def.default_profile.pinned_stats,
        vec!["armour", "block", "spirit"]
    );

    // Full non-default TOML serialize -> deserialize round-trip
    let custom = AppConfig {
        config_version: CURRENT_CONFIG_VERSION,
        ui: UiConfig {
            theme: "poe2".to_string(),
            anchor: "bottom-left".to_string(),
            margin_x: 24,
            margin_y: 36,
            pos_x: Some(120),
            pos_y: Some(80),
            width: 580,
            scale: 1.25,
            auto_scale: false,
            hide_on_focus_loss: false,
            auto_hide_ms: 9500,
            compact_default: true,
            opacity: 0.88,
            monitor: Some("DP-1".to_string()),
            renderer: "vulkan".to_string(),
        },
        sync: SyncConfig {
            auto_sync: false,
            sync_on_startup: false,
            cooldown_secs: 45,
            zone_settle_ms: 4000,
            client_log_path: Some("~/logs/Client.txt".to_string()),
            exit_when_game_closes: false,
        },
        paths: PathsConfig {
            pob_install_dir: Some("~/pob2".to_string()),
            pob_builds_dir: Some("~/builds".to_string()),
            pob_settings_xml: Some("~/Settings.xml".to_string()),
            bridge_lua: Some("~/lua/pob_bridge.lua".to_string()),
            luajit: Some("/usr/bin/luajit".to_string()),
            zlib_path: Some("/usr/lib/libz.so.1".to_string()),
        },
        trade: TradeConfig {
            port: 48200,
            divine_exalt_rate: 180.5,
            chaos_exalt_rate: 7.25,
        },
        waystone: WaystoneConfig {
            danger_mods: vec!["no regen".to_string(), "temporal chains".to_string()],
        },
        price: PriceConfig {
            enabled: true,
            auto_price_rares: false,
            rare_debounce_ms: 1400,
            default_min_roll_ratio: 0.78,
            instant_only_default: true,
            same_base_default: true,
            match_corrupted_default: true,
            league: Some("Dawn of the Hunt".to_string()),
            sell_strictness: "strict".to_string(),
            sell_strictness_mult: Some(2.5),
            min_sell_ex: Some(10.0),
            max_sell_ex: Some(250.0),
            fixed_sell_threshold_ex: Some(50.0),
        },
        default_profile: BuildProfile {
            build_match: "*".to_string(),
            character_name: Some("DefaultChar".to_string()),
            guide_source: Some("https://pobb.in/base".to_string()),
            guide_stage: Some(2),
            preset: "tank".to_string(),
            weights: Some(ScoringWeights::for_preset("tank")),
            pinned_stats: vec!["life".to_string(), "spirit".to_string()],
        },
        profiles: vec![BuildProfile {
            build_match: "Stormweaver".to_string(),
            character_name: Some("Sparky".to_string()),
            guide_source: Some("https://maxroll.gg/poe2/planner/abc".to_string()),
            guide_stage: None,
            preset: "dps".to_string(),
            weights: None,
            pinned_stats: vec!["es".to_string(), "crit".to_string()],
        }],
    };
    let serialized = toml::to_string_pretty(&custom).expect("serialize AppConfig TOML");
    let rt: AppConfig = toml::from_str(&serialized).expect("deserialize AppConfig TOML");
    assert_eq!(rt.config_version, CURRENT_CONFIG_VERSION);
    assert_eq!(rt.ui, custom.ui);
    assert_eq!(rt.sync.cooldown_secs, 45);
    assert!(!rt.sync.exit_when_game_closes);
    assert_eq!(rt.paths.pob_install_dir.as_deref(), Some("~/pob2"));
    assert_eq!(rt.trade.port, 48200);
    assert!((rt.trade.divine_exalt_rate - 180.5).abs() < 1e-9);
    assert!((rt.trade.chaos_exalt_rate - 7.25).abs() < 1e-9);
    assert_eq!(rt.waystone.danger_mods, custom.waystone.danger_mods);
    assert_eq!(rt.price.league.as_deref(), Some("Dawn of the Hunt"));
    assert_eq!(rt.price.sell_strictness, "strict");
    assert_eq!(rt.price.sell_strictness_mult, Some(2.5));
    assert_eq!(rt.price.min_sell_ex, Some(10.0));
    assert_eq!(rt.price.max_sell_ex, Some(250.0));
    assert_eq!(rt.price.fixed_sell_threshold_ex, Some(50.0));
    assert_eq!(rt.default_profile.guide_stage, Some(2));
    assert_eq!(rt.profiles.len(), 1);
    assert_eq!(rt.profiles[0].build_match, "Stormweaver");

    // Partial & unknown TOML keys deserialize cleanly without error
    let partial_with_unknown = r#"
unknown_root_key = "ignored"

[ui]
theme = "obsidian"
future_ui_flag = true

[price]
league = "Standard"
experimental_pricing_mode = 42

[unknown_section]
nested = [1, 2, 3]
"#;
    let parsed: AppConfig =
        toml::from_str(partial_with_unknown).expect("partial TOML with unknown fields");
    assert_eq!(
        parsed.config_version, 0,
        "omitted config_version marks legacy v0"
    );
    assert_eq!(parsed.ui.theme, "obsidian");
    assert_eq!(parsed.ui.anchor, "top-right");
    assert_eq!(parsed.ui.renderer, "auto");
    assert_eq!(parsed.price.league.as_deref(), Some("Standard"));
    assert!((parsed.price.default_min_roll_ratio - 0.85).abs() < 1e-9);
    assert_eq!(parsed.trade.port, 47621);

    // One-time legacy migration: v0 cairo -> v1 auto; v1 cairo preserved; v0 vulkan preserved
    let mut legacy_cairo: AppConfig =
        toml::from_str("[ui]\nrenderer = \"cairo\"\n").expect("legacy cairo");
    assert_eq!(legacy_cairo.config_version, 0);
    assert!(legacy_cairo.migrate_legacy());
    assert_eq!(legacy_cairo.config_version, CURRENT_CONFIG_VERSION);
    assert_eq!(legacy_cairo.ui.renderer, "auto");
    assert!(
        !legacy_cairo.migrate_legacy(),
        "second migration must be a no-op"
    );

    let mut opt_in_cairo: AppConfig =
        toml::from_str("config_version = 1\n[ui]\nrenderer = \"cairo\"\n").expect("v1 cairo");
    assert!(!opt_in_cairo.migrate_legacy());
    assert_eq!(opt_in_cairo.ui.renderer, "cairo");

    let mut legacy_vk: AppConfig =
        toml::from_str("[ui]\nrenderer = \"vulkan\"\n").expect("legacy vulkan");
    assert!(legacy_vk.migrate_legacy());
    assert_eq!(legacy_vk.ui.renderer, "vulkan");
}

#[test]
fn config_aliases_and_clamping_contracts() {
    // 1. Theme aliases (`t3`, `poe2`, `obsidian`, `noctalia`)
    for alias in ["t3", "T3-CODE", " mono ", "Minimal"] {
        let cfg = UiConfig {
            theme: alias.to_string(),
            ..Default::default()
        };
        assert!(is_t3_theme(&cfg), "expected T3 alias: {alias:?}");
        assert!(!is_poe2_theme(&cfg));
    }
    for alias in ["poe2", " POE-GOLD ", "PoE"] {
        let cfg = UiConfig {
            theme: alias.to_string(),
            ..Default::default()
        };
        assert!(is_poe2_theme(&cfg), "expected PoE2 alias: {alias:?}");
        assert!(!is_t3_theme(&cfg));
    }
    for non_t3_poe2 in ["noctalia", "obsidian", "unknown-theme"] {
        let cfg = UiConfig {
            theme: non_t3_poe2.to_string(),
            ..Default::default()
        };
        assert!(!is_t3_theme(&cfg));
        assert!(!is_poe2_theme(&cfg));
    }

    // 2. Anchor validation (`is_valid_anchor`)
    for good in ["top-right", "top-left", "bottom-right", "bottom-left"] {
        assert!(is_valid_anchor(good), "expected valid anchor: {good}");
    }
    for bad in ["", "center", "TOP-RIGHT", "top-center", "left"] {
        assert!(!is_valid_anchor(bad), "expected invalid anchor: {bad}");
    }

    // 3. Renderer aliases (`opengl` -> `gl`, case-insensitive, unknown -> `auto`)
    for (raw, norm, ov) in [
        ("auto", "auto", None),
        (" AUTO ", "auto", None),
        ("vulkan", "vulkan", Some("vulkan")),
        ("NGL", "ngl", Some("ngl")),
        ("gl", "gl", Some("gl")),
        ("OpenGL", "gl", Some("gl")),
        ("cairo", "cairo", Some("cairo")),
        ("", "auto", None),
        ("metal", "auto", None),
    ] {
        let cfg = UiConfig {
            renderer: raw.to_string(),
            ..Default::default()
        };
        assert_eq!(cfg.normalized_renderer(), norm, "renderer={raw:?}");
        assert_eq!(cfg.gsk_renderer_override(), ov, "renderer={raw:?}");
    }

    // 4. Preset aliases, cycle order & ScoringWeights
    for (raw, norm) in [
        ("tank", "tank"),
        ("HC", "tank"),
        ("hardcore", "tank"),
        ("dps", "dps"),
        ("BOSS", "dps"),
        ("glass", "dps"),
        ("speed", "speed"),
        ("mapper", "speed"),
        ("RF", "speed"),
        ("balanced", "balanced"),
        ("unknown", "balanced"),
    ] {
        assert_eq!(AppConfig::normalize_preset_name(raw), norm, "preset={raw}");
    }
    assert_eq!(AppConfig::next_preset_name("balanced"), "tank");
    assert_eq!(AppConfig::next_preset_name("tank"), "dps");
    assert_eq!(AppConfig::next_preset_name("dps"), "speed");
    assert_eq!(AppConfig::next_preset_name("speed"), "balanced");

    let w_tank = ScoringWeights::for_preset("hc");
    let w_dps = ScoringWeights::for_preset("boss");
    let w_speed = ScoringWeights::for_preset("mapper");
    let w_bal = ScoringWeights::for_preset("balanced");
    assert!(
        w_tank.ehp > w_bal.ehp && w_dps.dps > w_bal.dps && w_speed.move_speed > w_bal.move_speed
    );

    let custom_prof = BuildProfile {
        preset: "balanced".to_string(),
        weights: Some(w_dps.clone()),
        ..Default::default()
    };
    assert!((custom_prof.effective_weights().dps - w_dps.dps).abs() < 1e-9);

    // 5. SellStrictness aliases & custom_mult clamping (`0.15..=20.0`)
    for (preset, expected_key, expected_mult) in [
        ("relaxed", "relaxed", 0.50),
        ("loose", "relaxed", 0.50),
        ("low", "relaxed", 0.50),
        ("balanced", "balanced", 1.00),
        ("unknown", "balanced", 1.00),
        ("strict", "strict", 2.20),
        ("HIGH", "strict", 2.20),
        ("uber_strict", "uber_strict", 5.00),
        ("uber-strict", "uber_strict", 5.00),
        ("uber strict", "uber_strict", 5.00),
        ("uberstrict", "uber_strict", 5.00),
        ("uber", "uber_strict", 5.00),
        ("custom", "custom", 1.00),
    ] {
        let s = SellStrictness::from_config(preset, None);
        assert_eq!(s.preset_key(), expected_key, "preset={preset}");
        assert!(
            (s.multiplier() - expected_mult).abs() < 1e-9,
            "preset={preset}"
        );
    }
    assert!((SellStrictness::from_config("balanced", Some(0.01)).multiplier() - 0.15).abs() < 1e-9);
    assert!((SellStrictness::from_config("balanced", Some(99.0)).multiplier() - 20.0).abs() < 1e-9);
    assert!(
        (SellStrictness::from_config("strict", Some(f64::NAN)).multiplier() - 2.20).abs() < 1e-9
    );
    assert!((SellStrictness::from_config("strict", Some(-3.0)).multiplier() - 2.20).abs() < 1e-9);

    // 6. Clamping contracts: `default_min_roll_ratio`, `scale`, `opacity`, `width`
    assert!((PriceConfig::clamp_min_roll_ratio(0.10) - 0.50).abs() < 1e-9);
    assert!((PriceConfig::clamp_min_roll_ratio(0.85) - 0.85).abs() < 1e-9);
    assert!((PriceConfig::clamp_min_roll_ratio(1.50) - 0.95).abs() < 1e-9);
    assert!((PriceConfig::clamp_min_roll_ratio(f64::NAN) - 0.75).abs() < 1e-9);
    assert!((PriceConfig::clamp_min_roll_ratio(f64::INFINITY) - 0.75).abs() < 1e-9);

    let clamped_opts = default_price_options(&PriceConfig {
        default_min_roll_ratio: 1.9,
        same_base_default: true,
        instant_only_default: true,
        match_corrupted_default: true,
        ..Default::default()
    });
    assert!((clamped_opts.min_roll_ratio - 0.95).abs() < 1e-9);
    assert!(clamped_opts.same_base && clamped_opts.instant_only && clamped_opts.match_corrupted);

    assert!((UiConfig::clamp_scale(0.20) - 0.65).abs() < 1e-9);
    assert!((UiConfig::clamp_scale(1.40) - 1.40).abs() < 1e-9);
    assert!((UiConfig::clamp_scale(4.00) - 2.25).abs() < 1e-9);
    assert!((UiConfig::clamp_scale(f64::NAN) - 1.0).abs() < 1e-9);
    assert!((UiConfig::clamp_scale(f64::INFINITY) - 1.0).abs() < 1e-9);

    // Opacity clamping (`0.40..=1.00`, non-finite -> `0.94`) & css_cache_key normalization
    let mut op_cfg = UiConfig {
        theme: "  PoE2 ".to_string(),
        opacity: 0.05,
        ..Default::default()
    };
    assert_eq!(base_css_cache_key(&op_cfg).0, "poe2");
    assert_eq!(base_css_cache_key(&op_cfg).1, 40);
    assert_eq!(css_cache_key(&op_cfg, 1.25), ("poe2".to_string(), 40, 125));
    assert!(build_css(&op_cfg).contains("rgba(6, 6, 8, 0.40)"));

    op_cfg.opacity = 2.5;
    assert_eq!(base_css_cache_key(&op_cfg).1, 100);
    assert_eq!(
        css_cache_key(&op_cfg, f64::NAN),
        ("poe2".to_string(), 100, 100)
    );
    assert!(build_css(&op_cfg).contains("rgba(6, 6, 8, 1.00)"));

    op_cfg.opacity = f64::NAN;
    assert_eq!(base_css_cache_key(&op_cfg).1, 94);
    assert!(build_css(&op_cfg).contains("rgba(6, 6, 8, 0.94)"));

    // Scaled CSS preserves balanced braces across scale bounds
    let scaled_css = build_css_scaled(&op_cfg, 1.25);
    assert_eq!(
        scaled_css.matches('{').count(),
        scaled_css.matches('}').count()
    );

    // Atomic config persistence round-trip in an isolated temp file (anchor, position, scale,
    // width preservation, price prefs, and sell_strictness alias/bound normalization)
    {
        let _lock = test_env_lock();
        let _tmp_cfg = ScopedTempConfig::new("cfg_clamp");

        let mut seed = AppConfig::default();
        seed.ui.width = 575;
        seed.ui.theme = "poe2".to_string();
        seed.save().expect("save seed config");

        assert!(AppConfig::persist_ui_position(-20, 95).unwrap());
        assert!(AppConfig::persist_ui_scale(9.0).unwrap());
        assert!(AppConfig::persist_price_prefs(true, true, false, 0.12).unwrap());
        seed.persist_sell_strictness(
            "uber-strict",
            Some(99.0),
            Some(300.0),
            Some(40.0),
            Some(60.0),
        )
        .unwrap();

        let (reloaded, _) = AppConfig::try_load().expect("reload persisted config");
        assert_eq!(
            reloaded.ui.width, 575,
            "unrelated ui.width must be preserved"
        );
        assert_eq!(reloaded.ui.pos_x, Some(0), "negative pos_x clamped to 0");
        assert_eq!(reloaded.ui.pos_y, Some(95));
        assert!(
            (reloaded.ui.scale - 2.25).abs() < 1e-6,
            "scale clamped to 2.25"
        );
        assert!(
            (reloaded.price.default_min_roll_ratio - 0.50).abs() < 1e-6,
            "default_min_roll_ratio clamped to 0.50"
        );
        assert_eq!(reloaded.price.sell_strictness, "uber_strict");
        assert_eq!(reloaded.price.sell_strictness_mult, Some(20.0));
        assert_eq!(reloaded.price.min_sell_ex, Some(40.0));
        assert_eq!(reloaded.price.max_sell_ex, Some(300.0));
        assert_eq!(reloaded.price.fixed_sell_threshold_ex, Some(60.0));

        // Docking anchor clears pos_x/pos_y and rejects invalid anchors
        assert!(AppConfig::persist_ui_anchor("bottom-left").unwrap());
        assert!(AppConfig::persist_ui_anchor("center").is_err());
        let (docked, _) = AppConfig::try_load().expect("reload docked config");
        assert_eq!(docked.ui.anchor, "bottom-left");
        assert_eq!(docked.ui.pos_x, None);
        assert_eq!(docked.ui.pos_y, None);
    }
}

// =============================================================================
// 4. Control Socket & CLI Validation (`src/daemon.rs`, `src/cli.rs`)
// =============================================================================

#[test]
fn control_socket_drawer_name_exact_allowlist() {
    let allowed = [
        "none", "close", "compact", "craft", "doctor", "guide", "queue", "price", "maps",
    ];
    for name in allowed {
        assert!(is_valid_drawer_name(name), "must accept '{name}'");
        assert!(
            is_valid_drawer_name(&name.to_uppercase()),
            "must accept uppercase '{name}'"
        );
        assert!(
            is_valid_drawer_name(&format!("  {name}\t")),
            "must accept trimmed '{name}'"
        );
    }

    let rejected = [
        "",
        "   ",
        "summary",
        "affixes",
        "settings",
        "bench",
        "trade",
        "all",
        "../craft",
        "craft/sub",
        "craft\0",
        "craft;id",
        "price_check",
    ];
    for bad in rejected {
        assert!(!is_valid_drawer_name(bad), "must reject '{bad:?}'");
    }
}

#[test]
fn cli_parse_daemon_args_flags_precedence_subcommands_and_errors() {
    let mk = |parts: &[&str]| parts.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();

    assert_eq!(
        parse_daemon_args(&[]).unwrap(),
        Some(DaemonLaunchOpts::default())
    );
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
    // `--always-on` unconditionally overrides `--follow-game` regardless of flag ordering
    for combo in [
        &["poe2-pob-overlay", "--follow-game", "--always-on"][..],
        &["poe2-pob-overlay", "--always-on", "--follow-game"][..],
        &["poe2-pob-overlay", "daemon", "--always-on", "--follow-game"][..],
    ] {
        assert_eq!(
            parse_daemon_args(&mk(combo)).unwrap(),
            Some(DaemonLaunchOpts {
                follow_game: false,
                always_on: true,
            }),
            "combo={combo:?}"
        );
    }

    // All non-daemon subcommands return Ok(None)
    for sub in [
        "help",
        "-h",
        "--help",
        "status",
        "sync",
        "price",
        "doctor",
        "set-drawer",
        "set-guide",
        "clear-guide",
        "preset",
        "theme",
        "anchor",
        "trade-setup",
        "is-game-running",
        "config-path",
    ] {
        assert_eq!(
            parse_daemon_args(&mk(&["poe2-pob-overlay", sub])).unwrap(),
            None,
            "subcommand '{sub}' must not parse as daemon launch"
        );
    }

    // Unknown daemon options return Err naming the bad flag
    for bad_args in [
        &["poe2-pob-overlay", "daemon", "--invalid"][..],
        &["poe2-pob-overlay", "--follow-game", "--invalid"][..],
        &["poe2-pob-overlay", "--always-on", "extra"][..],
    ] {
        let err = parse_daemon_args(&mk(bad_args)).unwrap_err();
        assert!(err.contains("Unknown daemon option"), "err={err}");
    }
}

#[test]
fn cli_url_allowlists_stateless_base64_padding_and_exact_query_urls() {
    // 1. Standard Trade2 URLs + stateless PoE 2 `H4sI...=` / `==` base64 query-ID at segment idx >= 3
    for good_trade in [
        "https://www.pathofexile.com/trade2/search/poe2/Standard/abc123",
        "https://www.pathofexile.com/trade2/search/poe2/Dawn%20of%20the%20Hunt/H4sIAAAAAAAA_6tWKkktLlGyUlAqS8wpTtVRKi1OLfJMUbJSMjQ0NTBWAgA=",
        "https://www.pathofexile.com/trade2/search/poe2/Standard/H4sIAAAAAAAAA6tWKg==",
        "https://www.pathofexile.com/trade2/search/poe2/Standard/abc-123_XYZ=",
    ] {
        assert!(
            is_safe_trade_url(good_trade),
            "must allow trade URL: {good_trade}"
        );
        assert!(
            is_safe_open_url(good_trade),
            "must allow open URL: {good_trade}"
        );
    }

    // `=` base64 padding is ONLY permitted at path segment index >= 3 (after search/poe2/<league>/)
    for bad_eq_pos in [
        "https://www.pathofexile.com/trade2/search=/poe2/Standard/abc",
        "https://www.pathofexile.com/trade2/search/poe2=/Standard/abc",
        "https://www.pathofexile.com/trade2/search/poe2/Standard=",
    ] {
        assert!(
            !is_safe_trade_url(bad_eq_pos),
            "must reject '=' before query-ID segment: {bad_eq_pos}"
        );
        assert!(!is_safe_open_url(bad_eq_pos));
    }

    // 2. Exact `?q=` weighted-sum / JSON object URLs (uppercase %7B/%7D and lowercase %7b/%7d)
    for good_q in [
        "https://www.pathofexile.com/trade2/search/poe2/Standard?q=%7B%22query%22%3A%7B%7D%7D",
        "https://www.pathofexile.com/trade2/search/poe2/Dawn%20of%20the%20Hunt?q=%7b%22query%22%3a%7b%22status%22%3a%7b%22option%22%3a%22online%22%7d%7d%7d",
    ] {
        assert!(
            is_safe_weighted_trade_url(good_q),
            "must allow exact ?q= JSON object URL: {good_q}"
        );
        assert!(is_safe_open_url(good_q), "must allow open URL: {good_q}");
        assert!(
            !is_safe_trade_url(good_q),
            "plain path validator must reject ?q= query strings"
        );
    }

    // Reject non-JSON, non-object JSON, trailing query params, unencoded braces, path traversal, control chars
    for bad_q in [
        "https://www.pathofexile.com/trade2/search/poe2/Standard?q=1",
        "https://www.pathofexile.com/trade2/search/poe2/Standard?q=%5B1,2%5D",
        "https://www.pathofexile.com/trade2/search/poe2/Standard?q=%7B%7D&extra=1",
        "https://www.pathofexile.com/trade2/search/poe2/Standard?q={\"query\":{}}",
        "https://www.pathofexile.com/trade2/search/poe2/Standard?q=%7Bbad%7D",
        "https://www.pathofexile.com/trade2/search/poe2/..%2f?q=%7B%7D",
        "https://www.pathofexile.com/trade2/search/poe2/Standard?q=%7B%22k%22%3A%22%0a%22%7D",
    ] {
        assert!(
            !is_safe_weighted_trade_url(bad_q),
            "must reject invalid ?q= URL: {bad_q}"
        );
        assert!(!is_safe_open_url(bad_q));
    }

    // 3. Wiki & Forum allowlists + open URL disjunction
    assert!(is_safe_wiki_url("https://www.poe2wiki.net/wiki/Spirit"));
    assert!(is_safe_open_url("https://www.poe2wiki.net/wiki/Spirit"));
    assert!(is_safe_forum_url(
        "https://www.pathofexile.com/forum/view-thread/3650000"
    ));
    assert!(is_safe_open_url(
        "https://www.pathofexile.com/forum/view-thread/3650000"
    ));
    assert!(!is_safe_open_url(
        "http://www.pathofexile.com/trade2/search/poe2/Standard/abc"
    ));
    assert!(!is_safe_open_url(
        "https://evil.example/trade2/search/poe2/Standard/abc"
    ));
    assert!(!is_safe_open_url("javascript:alert(1)"));
    assert!(!is_safe_open_url("file:///etc/passwd"));

    // Max length bounds
    let over_trade = format!(
        "https://www.pathofexile.com/trade2/search/poe2/{}",
        "a".repeat(MAX_TRADE_PATH_URL_LEN)
    );
    assert!(!is_safe_trade_url(&over_trade));
    let over_wiki = format!(
        "https://www.poe2wiki.net/wiki/{}",
        "a".repeat(MAX_WIKI_URL_LEN)
    );
    assert!(!is_safe_wiki_url(&over_wiki));

    // Companion CLI helpers: pasted guide normalization & league resolution
    assert_eq!(
        normalize_pasted_guide_source(" 'file:///tmp/My%20Guide.xml'\nfile:///ignored "),
        "/tmp/My Guide.xml"
    );
    assert_eq!(
        normalize_pasted_guide_source("<PathOfBuilding>\n  <Build/>\n</PathOfBuilding>"),
        "<PathOfBuilding>\n  <Build/>\n</PathOfBuilding>"
    );
    let unset_cfg = PriceConfig::default();
    assert_eq!(
        resolve_league_with_hint(&unset_cfg, "  Standard  "),
        "Standard"
    );
    assert_eq!(
        resolve_cli_price_league(&unset_cfg, || Ok(" Dawn of the Hunt ".to_string())),
        "Dawn of the Hunt"
    );
}

// =============================================================================
// 5. Worker Concurrency, Generation Cancellation & Shutdown
// =============================================================================

#[test]
fn worker_generation_tokens_advance_strictly_monotonically_under_contention() {
    let gens = DaemonGenerations::default();

    // Single-threaded monotonicity + backing atomic synchronization across all 8 typed counters
    let p1 = gens.price.next();
    let p2 = gens.price.next();
    assert!(p1.get() >= 1 && p2 > p1 && gens.price.is_current(p2) && !gens.price.is_current(p1));

    let c1 = gens.craft.next();
    let c2 = gens.craft.next();
    assert!(c2 > c1 && gens.craft.current() == c2);

    let pv1 = gens.profit_verify.next();
    let pv2 = gens.profit_verify.next();
    assert!(pv2 > pv1 && gens.profit_verify.current() == pv2);

    let sp1 = gens.summary_profit.next();
    let sp2 = gens.summary_profit.next();
    assert!(sp2 > sp1 && gens.summary_profit.current() == sp2);

    let cp1 = gens.craft_plan.next();
    let cp2 = gens.craft_plan.next();
    assert!(cp2 > cp1 && gens.craft_plan.current() == cp2);

    let bp1 = gens.bench_pob.next();
    let bp2 = gens.bench_pob.next();
    assert!(bp2 > bp1 && gens.bench_pob.current() == bp2);

    let d1 = gens.doctor.next();
    let d2 = gens.doctor.next();
    assert!(d2 > d1 && gens.doctor.current() == d2);

    let gf1 = gens.guide_fetch.next();
    let gf2 = gens.guide_fetch.next();
    assert!(gf2 > gf1 && gens.guide_fetch.current() == gf2);

    // Multi-threaded uniqueness across all 8 generation counters (zero collisions)
    fn verify_contention<T: 'static>(name: &'static str, counter: GenerationCounter<T>) {
        let mut handles = Vec::new();
        for _ in 0..4 {
            let c = counter.clone();
            handles.push(thread::spawn(move || {
                let mut local = Vec::with_capacity(64);
                let mut prev = Generation::<T>::ZERO;
                for _ in 0..64 {
                    let g = c.next();
                    assert!(
                        g > prev,
                        "{name}: thread-local non-monotonic token {g} <= {prev}"
                    );
                    prev = g;
                    local.push(g);
                }
                local
            }));
        }
        let mut all = HashSet::with_capacity(256);
        for h in handles {
            for g in h.join().expect("generator thread joined") {
                assert!(all.insert(g), "{name}: duplicate generation token {g}");
            }
        }
        assert_eq!(all.len(), 256, "{name}: expected 256 unique tokens");
    }

    verify_contention("price", gens.price);
    verify_contention("craft", gens.craft);
    verify_contention("profit_verify", gens.profit_verify);
    verify_contention("summary_profit", gens.summary_profit);
    verify_contention("craft_plan", gens.craft_plan);
    verify_contention("bench_pob", gens.bench_pob);
    verify_contention("doctor", gens.doctor);
    verify_contention("guide_fetch", gens.guide_fetch);
}

#[test]
fn price_dispatcher_rapid_supersede_a_b_c_drain_and_cancellation() {
    let (tx, rx) = mpsc::channel::<PriceJob>();
    let state = Arc::new(Mutex::new(ActivePriceState::default()));
    let disp = PriceDispatcher {
        tx,
        state: Arc::clone(&state),
        wakeup: Arc::new(Condvar::new()),
        gen_counter: GenerationCounter::new(),
        ui: UiDispatcher::noop(),
    };

    // Rapid superseding A -> B -> C preserves newest generation C, drains obsolete A & B
    let ga = disp.reserve_generation("item_A");
    assert_eq!(
        disp.enqueue_reserved_inner(
            ga,
            "item_A".to_string(),
            "Standard".to_string(),
            PriceQueryOptions::default(),
            50,
        ),
        None
    );

    let gb = disp.reserve_generation("item_B");
    assert!(gb > ga);
    assert_eq!(
        disp.enqueue_reserved_inner(
            gb,
            "item_B".to_string(),
            "Standard".to_string(),
            PriceQueryOptions::default(),
            50,
        ),
        None
    );

    let gc = disp.reserve_generation("item_C");
    assert!(gc > gb);
    assert_eq!(
        disp.enqueue_reserved_inner(
            gc,
            "item_C".to_string(),
            "Standard".to_string(),
            PriceQueryOptions::default(),
            50,
        ),
        None
    );

    let first = rx.try_recv().expect("job A enqueued first");
    assert_eq!(first.candidate_raw, "item_A");
    let (winner, drained) = drain_latest_price_job(first, &rx);
    assert_eq!(winner.generation, gc);
    assert_eq!(winner.candidate_raw, "item_C");
    assert_eq!(
        drained,
        vec![("item_A".to_string(), ga), ("item_B".to_string(), gb)]
    );
    assert!(rx.try_recv().is_err(), "channel must be fully drained");

    // `check_price_superseded`: current C -> None, obsolete A/B -> Some(true)
    assert_eq!(check_price_superseded(&state, gc, "item_C"), None);
    assert_eq!(check_price_superseded(&state, ga, "item_A"), Some(true));
    assert_eq!(check_price_superseded(&state, gb, "item_B"), Some(true));

    // Re-checking the SAME item C supersedes gc with gc2 -> Some(false) (keep active spinner)
    let gc2 = disp.reserve_generation("item_C");
    assert!(gc2 > gc);
    assert_eq!(check_price_superseded(&state, gc, "item_C"), Some(false));
    assert_eq!(check_price_superseded(&state, gc2, "item_C"), None);

    // Explicit `cancel_pending()` clears active_raw -> old C now returns Some(true)
    disp.cancel_pending();
    assert_eq!(check_price_superseded(&state, gc2, "item_C"), Some(true));

    // Equal-generation tie-break in `drain_latest_price_job`: newer message wins
    let (tx2, rx2) = mpsc::channel::<PriceJob>();
    let mk = |raw: &str, generation: u64| PriceJob {
        candidate_raw: raw.to_string(),
        league: "Standard".to_string(),
        options: PriceQueryOptions::default(),
        debounce_ms: 0,
        generation: Generation::from_raw(generation),
    };
    tx2.send(mk("first_same_gen", 42)).unwrap();
    tx2.send(mk("second_same_gen", 42)).unwrap();
    tx2.send(mk("older_stale", 10)).unwrap();
    let f = rx2.recv().unwrap();
    let (w, d) = drain_latest_price_job(f, &rx2);
    assert_eq!(w.candidate_raw, "second_same_gen");
    assert_eq!(w.generation, Generation::from_raw(42));
    assert_eq!(
        d,
        vec![
            ("first_same_gen".to_string(), Generation::from_raw(42)),
            ("older_stale".to_string(), Generation::from_raw(10)),
        ]
    );

    // `InFlightFlag` & `panic_payload_message` concurrency hygiene
    let in_flight = InFlightFlag::new();
    {
        let _g = in_flight.try_enter().expect("enter in-flight flag");
        assert!(in_flight.is_in_flight());
        assert!(in_flight.try_enter().is_none());
    }
    assert!(
        !in_flight.is_in_flight(),
        "InFlightGuard must clear flag on normal scope exit"
    );
    assert_eq!(panic_payload_message(&"static msg"), "static msg");
    assert_eq!(panic_payload_message(&"owned msg".to_string()), "owned msg");
    assert_eq!(panic_payload_message(&123u32), "unexpected worker panic");
}

#[test]
fn shutdown_signal_permit_counter_and_trade_http_state_invariants() {
    let shutdown = ShutdownSignal::new();
    assert!(!shutdown.is_requested());

    // Zero duration returns false immediately
    let t0 = Instant::now();
    assert!(!shutdown.wait_timeout(Duration::ZERO));
    assert!(t0.elapsed() < Duration::from_millis(50));

    // Non-zero timeout sleeps cleanly and returns false once elapsed
    let t1 = Instant::now();
    assert!(!shutdown.wait_timeout(Duration::from_millis(35)));
    assert!(
        t1.elapsed() >= Duration::from_millis(25),
        "ShutdownSignal::wait_timeout returned prematurely after {:?}",
        t1.elapsed()
    );

    // Requesting shutdown immediately wakes a blocked waiter (< 500ms)
    let bg_shutdown = shutdown.clone();
    let handle = thread::spawn(move || {
        thread::sleep(Duration::from_millis(20));
        bg_shutdown.request();
    });
    let t2 = Instant::now();
    assert!(shutdown.wait_timeout(Duration::from_secs(10)));
    assert!(t2.elapsed() < Duration::from_millis(500));
    handle.join().expect("notifier joined");
    assert!(shutdown.is_requested());

    // PermitCounter caps cleanly and releases permits on drop
    let permits = PermitCounter::new();
    let p1 = permits.try_acquire(2).expect("permit 1");
    let p2 = permits.try_acquire(2).expect("permit 2");
    assert!(permits.try_acquire(2).is_none());
    drop(p1);
    let p3 = permits.try_acquire(2).expect("permit 3");
    drop(p2);
    drop(p3);
    assert_eq!(permits.active(), 0);

    // TradeHttpState isolates per-client rank generations with zero shared process globals
    let http_a = TradeHttpState::new();
    let http_b = TradeHttpState::new();
    let g_a = http_a.next_rank_gen("tab-1");
    let g_b = http_b.next_rank_gen("tab-1");
    assert!(http_a.is_rank_gen_current("tab-1", g_a));
    assert!(http_b.is_rank_gen_current("tab-1", g_b));
    let g_a2 = http_a.next_rank_gen("tab-1");
    assert!(!http_a.is_rank_gen_current("tab-1", g_a));
    assert!(http_a.is_rank_gen_current("tab-1", g_a2));
    assert!(http_b.is_rank_gen_current("tab-1", g_b));
}
