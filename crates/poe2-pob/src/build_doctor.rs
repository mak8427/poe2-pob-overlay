//! Live PoB 2 Build Doctor, Upgrade ROI Advisor & Liquid Emotion Amulet Instill Optimizer.
//!
//! Pure-Rust (`< 5 ms`, zero Lua calls). Consumes the live `PobEngine` snapshot,
//! `StatSensitivity` derivatives, Leave-One-Out `SlotLeverage`, `EconomySnapshot`, and
//! `CraftPool` (958 PoB 2 passive notable recipes) to produce:
//! 1. 8 real T15 survivability, Spirit, accuracy/mana, and PoE 2 campaign permanent-bonus checks.
//! 2. Top 8 live-priced unallocated Liquid Emotion Amulet Anoints ranked by build relevance/Ex.
//! 3. Ranked "Next Best Upgrade per Divine" ROI list with 1-click PoB Weighted-Sum Trade2 URLs.

use crate::archetypes::{BuildDetectionInput, StatSensitivity};
use crate::breakage::price_resist_socketable;
use crate::trade_gen::{TradeUrlContext, build_weighted_sum_trade_url_with_context};
use poe2_core::craft_pool::{CraftLiquidEmotion, CraftPool};
use poe2_core::text::{lowercase_into, round1, round2};
use poe2_core::types::{
    AnointOption, BuildDoctorReport, CharacterInfo, DoctorCategory, DoctorFinding, DoctorSeverity,
    RoiCategory, SlotLeverage, SlotTradeLink, UpgradeRoiItem,
};
use poe2_price::economy::EconomySnapshot;
use std::collections::{HashMap, HashSet};

const INF_SENTINEL: f64 = 1e14;

/// Borrowed snapshot fed into [`build_doctor_report`].
#[derive(Debug)]
pub struct BuildDoctorInput<'a> {
    pub build_name: &'a str,
    pub character: &'a CharacterInfo,
    pub base_stats: &'a HashMap<String, f64>,
    pub sensitivities: &'a [StatSensitivity],
    pub slot_leverage: &'a HashMap<String, SlotLeverage>,
    pub equipped_items: &'a HashMap<String, (String, String)>,
    pub equipped_item_subtypes: Option<&'a HashMap<String, String>>,
    pub allocated_node_count: usize,
    pub passive_points_used: Option<usize>,
    pub allocated_notable_names: &'a HashSet<String>,
    pub equipped_amulet_anoint: Option<&'a str>,
    pub archetype_input: &'a BuildDetectionInput,
    pub main_gem_name: Option<&'a str>,
    pub main_gem_level: Option<i64>,
    pub main_gem_quality: Option<i64>,
    pub economy: Option<&'a EconomySnapshot>,
    pub craft_pool: Option<&'a CraftPool>,
    pub league: &'a str,
}

#[inline]
fn stat(map: &HashMap<String, f64>, key: &str) -> f64 {
    map.get(key)
        .copied()
        .filter(|v| v.is_finite())
        .unwrap_or(0.0)
}

#[inline]
fn stat_cap(map: &HashMap<String, f64>, key: &str) -> f64 {
    map.get(key)
        .copied()
        .filter(|v| v.is_finite() && *v > 1.0)
        .unwrap_or(75.0)
}

#[inline]
fn is_ci(base_stats: &HashMap<String, f64>, keystones: &[String]) -> bool {
    if keystones
        .iter()
        .any(|k| k.eq_ignore_ascii_case("chaos inoculation"))
        || stat(base_stats, "ChaosInoculation") > 0.5
        || stat(base_stats, "ChaosMaximumHitTaken") >= INF_SENTINEL
    {
        return true;
    }
    let life = stat(base_stats, "Life");
    let es = stat(base_stats, "EnergyShield");
    (life > 0.0 && life <= 5.0 && es > 100.0) || stat(base_stats, "ChaosResist") >= 99.5
}

fn live_price(economy: Option<&EconomySnapshot>, key_lower: &str) -> Option<f64> {
    economy
        .and_then(|e| e.exchange_items.get(key_lower))
        .map(|entry| entry.price_ex)
        .filter(|p| p.is_finite() && *p > 0.0)
}

fn price_liquid_emotion_lower(low: &str, economy: Option<&EconomySnapshot>) -> f64 {
    if let Some(p) = live_price(economy, low) {
        return p;
    }
    // Never let `Ancient ...` Liquid Emotions collide with regular emotion suffix aliases.
    if low.starts_with("ancient ") {
        return 5.0;
    }
    // Extract canonical emotion suffix ("ire", "guilt", ..., "isolation") for alias + fallback lookup
    let word = low.split_whitespace().last().unwrap_or("");
    const ALIAS_TABLE: &[(&str, &str, &str, f64)] = &[
        ("ire", "diluted liquid ire", "distilled ire", 0.5),
        ("guilt", "diluted liquid guilt", "distilled guilt", 1.0),
        ("greed", "diluted liquid greed", "distilled greed", 2.0),
        ("paranoia", "liquid paranoia", "distilled paranoia", 8.0),
        ("envy", "liquid envy", "distilled envy", 8.0),
        ("disgust", "liquid disgust", "distilled disgust", 24.0),
        ("despair", "liquid despair", "distilled despair", 75.0),
        ("fear", "concentrated liquid fear", "distilled fear", 230.0),
        (
            "suffering",
            "concentrated liquid suffering",
            "distilled suffering",
            700.0,
        ),
        (
            "isolation",
            "concentrated liquid isolation",
            "distilled isolation",
            2200.0,
        ),
        (
            "melancholy",
            "potent liquid melancholy",
            "distilled melancholy",
            12.0,
        ),
        (
            "contempt",
            "potent liquid contempt",
            "distilled contempt",
            42.0,
        ),
        (
            "ferocity",
            "potent liquid ferocity",
            "distilled ferocity",
            550.0,
        ),
    ];
    for &(w, modern, legacy, fallback) in ALIAS_TABLE {
        if word == w {
            if let Some(p) = live_price(economy, modern).or_else(|| live_price(economy, legacy)) {
                return p;
            }
            return fallback;
        }
    }
    5.0
}

/// Prices a single PoE 2 Liquid Emotion (or legacy Distilled Emotion name) live via
/// `EconomySnapshot`, with realistic PoE 2 tier fallbacks when offline.
#[cfg(test)]
pub(crate) fn price_liquid_emotion(name: &str, economy: Option<&EconomySnapshot>) -> f64 {
    let low = name.trim().to_ascii_lowercase();
    price_liquid_emotion_lower(&low, economy)
}

fn has_negative_number(s: &str) -> bool {
    let bytes = s.as_bytes();
    for i in 0..bytes.len() {
        if bytes[i] == b'-'
            && i + 1 < bytes.len()
            && bytes[i + 1].is_ascii_digit()
            && (i == 0 || !bytes[i - 1].is_ascii_digit())
        {
            return true;
        }
    }
    false
}

fn first_positive_number(s: &str) -> f64 {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                i += 1;
            }
            if let Ok(v) = s[start..i].parse::<f64>()
                && v.is_finite()
                && v > 0.0
            {
                return v;
            }
        }
        i += 1;
    }
    10.0
}

/// Runs all 8 real PoE 2 T15 survivability, Spirit, accuracy/mana, and campaign audits,
/// plus live-priced Liquid Emotion Amulet Anoint ranking, per-slot Weighted-Sum Trade2 URLs,
/// and the ranked "Next Best Upgrade per Divine" ROI advisor.
pub fn build_doctor_report(input: &BuildDoctorInput<'_>) -> BuildDoctorReport {
    let bs = input.base_stats;
    let level = input.character.level.max(0);
    let div_rate = input
        .economy
        .map(|e| e.divine_ex_rate)
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(100.0);
    let league = if !input.league.trim().is_empty() {
        input.league.trim().to_string()
    } else if !input.character.last_league.trim().is_empty() {
        input.character.last_league.trim().to_string()
    } else {
        "Standard".to_string()
    };

    let asc_or_cls = input
        .character
        .ascend_class_name
        .as_deref()
        .filter(|s| !s.is_empty() && *s != "None")
        .unwrap_or(if input.character.class_name.is_empty() {
            "Exile"
        } else {
            input.character.class_name.as_str()
        });
    let life = stat(bs, "Life");
    let es = stat(bs, "EnergyShield");
    let character_summary = format!(
        "{} · Lv {} {} · {:.0} Life / {:.0} ES",
        if input.build_name.is_empty() {
            "Build"
        } else {
            input.build_name
        },
        level,
        asc_or_cls,
        life,
        es
    );

    let ci = is_ci(bs, &input.archetype_input.allocated_keystones);
    let equipped_anoint_low = input
        .equipped_amulet_anoint
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    let has_notable = |name_low: &str| -> bool {
        input.allocated_notable_names.contains(name_low)
            || equipped_anoint_low.as_deref() == Some(name_low)
            || input
                .archetype_input
                .allocated_keystones
                .iter()
                .any(|k| k.eq_ignore_ascii_case(name_low))
    };
    const ES_STUN_NOTABLES: &[&str] = &[
        "abasement",
        "asceticism",
        "eldritch will",
        "hallowed",
        "self mortification",
        "self-mortification",
    ];
    const ES_AILMENT_NOTABLES: &[&str] = &[
        "icebreaker",
        "hallowed",
        "eldritch will",
        "shimmering mirage",
    ];
    let has_es_stun_notable = ES_STUN_NOTABLES.iter().any(|&n| has_notable(n));
    let has_es_ailment_notable = ES_AILMENT_NOTABLES.iter().any(|&n| has_notable(n));
    let has_stun_immune = has_notable("unwavering stance")
        || stat(bs, "StunAvoidChance") >= 99.5
        || stat(bs, "StunImmune") > 0.5
        || stat(bs, "CannotBeStunned") > 0.5
        || stat(bs, "AvoidStun") >= 99.5;
    let has_ailment_immune = stat(bs, "FreezeAvoidChance") >= 99.5
        || stat(bs, "FreezeImmune") > 0.5
        || stat(bs, "AilmentImmune") > 0.5
        || stat(bs, "AvoidFreeze") >= 99.5
        || input
            .archetype_input
            .equipped_uniques
            .iter()
            .any(|u| u.eq_ignore_ascii_case("dream fragments"));

    let es_dominated = ci || (es > 2.5 * life.max(1.0) && es >= 500.0);
    let low_stun_trap = es_dominated
        && !has_es_stun_notable
        && !has_stun_immune
        && bs.contains_key("StunThreshold")
        && {
            let st = stat(bs, "StunThreshold");
            st < 0.35 * es && st < 1500.0
        };
    let low_ailment_trap = es_dominated
        && !has_es_ailment_notable
        && !has_ailment_immune
        && bs.contains_key("AilmentThreshold")
        && {
            let at = stat(bs, "AilmentThreshold");
            at < 0.35 * es && at < 1500.0
        };

    // 1. Live-priced Liquid Emotion Amulet Instill Optimizer (compute first so findings can reference Icebreaker/etc.!)
    let anoint_options = rank_anoint_options(input, ci, low_stun_trap, low_ailment_trap);

    // 2. 8 Real T15 Survivability & Campaign Diagnostic Checks
    let findings = run_diagnostic_checks(
        input,
        ci,
        low_stun_trap,
        low_ailment_trap,
        has_es_stun_notable,
        has_es_ailment_notable,
        &anoint_options,
    );

    // 3. Per-Slot Weighted-Sum Trade2 Shopping Links
    let weighted_trade_links = build_slot_trade_links(input, &league, div_rate);

    // 4. Ranked "Next Best Upgrade per Divine" ROI List
    let upgrade_roi = build_upgrade_roi(
        input,
        &findings,
        &anoint_options,
        &weighted_trade_links,
        div_rate,
    );

    BuildDoctorReport {
        character_summary,
        league,
        divine_ex_rate: round1(div_rate),
        findings,
        upgrade_roi,
        anoint_options,
        weighted_trade_links,
    }
}

struct EsThresholdState {
    ci: bool,
    low_stun_trap: bool,
    low_ailment_trap: bool,
    has_es_stun_notable: bool,
    has_es_ailment_notable: bool,
}

fn push_uncapped_elemental_finding(
    uncapped_elems: &[(&'static str, f64, f64, i64)],
    level: i64,
    economy: Option<&EconomySnapshot>,
    findings: &mut Vec<DoctorFinding>,
) {
    let summary_parts: Vec<String> = uncapped_elems
        .iter()
        .map(|(e, cur, cap, _)| format!("{e} {cur:.0}%/{cap:.0}%"))
        .collect();
    let mut fix_parts = Vec::new();
    let mut fix_cost = 0.0;
    let mut fix_sockets = 0i64;
    for &(elem, _, _, need) in uncapped_elems {
        let (rname, cnt, grant, cost) = price_resist_socketable(elem, need, economy);
        let short_e = if elem == "Lightning" { "Light" } else { elem };
        fix_parts.push(format!("{cnt}× {rname} (+{grant}% {short_e})"));
        fix_cost += cost;
        fix_sockets += cnt;
    }
    let cap_note = if fix_sockets > 6 {
        " (exceeds 6 max armour sockets; cover with gear suffixes too)"
    } else {
        ""
    };
    let worst = uncapped_elems.iter().max_by_key(|x| x.3).copied().unwrap();
    let extra_dmg_pct = ((100.0 - worst.1) / (100.0 - worst.2).max(1.0) - 1.0) * 100.0;
    // Soften early-campaign leveling builds (Lv 1..44) from critical to warn
    let severity = if level > 0 && level < 45 {
        DoctorSeverity::Warn
    } else {
        DoctorSeverity::Critical
    };
    findings.push(DoctorFinding {
        severity,
        category: DoctorCategory::Resists,
        title: format!(
            "Uncapped Elemental Resistances ({})",
            summary_parts.join(", ")
        ),
        detail: format!(
            "Taking {:.0}% more {} hit damage ({:.0}% vs {:.0}% cap).",
            extra_dmg_pct.max(0.0),
            worst.0,
            worst.1,
            worst.2
        ),
        cheapest_fix: Some(format!("{}{cap_note}", fix_parts.join(" + "))),
        fix_cost_ex: Some(round1(fix_cost)),
    });
}

fn check_elemental_resists(
    bs: &HashMap<String, f64>,
    level: i64,
    economy: Option<&EconomySnapshot>,
    findings: &mut Vec<DoctorFinding>,
) -> Vec<(&'static str, f64, f64, i64)> {
    let fire_r = stat(bs, "FireResist");
    let cold_r = stat(bs, "ColdResist");
    let light_r = stat(bs, "LightningResist");
    let fire_cap = stat_cap(bs, "FireResistMax");
    let cold_cap = stat_cap(bs, "ColdResistMax");
    let light_cap = stat_cap(bs, "LightningResistMax");
    let has_ele_stats = bs.contains_key("FireResist")
        || bs.contains_key("ColdResist")
        || bs.contains_key("LightningResist");

    let mut uncapped_elems: Vec<(&'static str, f64, f64, i64)> = Vec::new();
    if !has_ele_stats {
        return uncapped_elems;
    }

    for (elem, cur, cap) in [
        ("Fire", fire_r, fire_cap),
        ("Cold", cold_r, cold_cap),
        ("Lightning", light_r, light_cap),
    ] {
        if cur < cap - 0.5 {
            uncapped_elems.push((elem, cur, cap, (cap - cur).ceil() as i64));
        }
    }
    if !uncapped_elems.is_empty() {
        push_uncapped_elemental_finding(&uncapped_elems, level, economy, findings);
    } else {
        let has_overcap = bs.contains_key("FireResistOverCap")
            || bs.contains_key("ColdResistOverCap")
            || bs.contains_key("LightningResistOverCap");
        let f_oc = stat(bs, "FireResistOverCap");
        let c_oc = stat(bs, "ColdResistOverCap");
        let l_oc = stat(bs, "LightningResistOverCap");
        let min_oc = f_oc.min(c_oc).min(l_oc);
        if level >= 65 && has_overcap && min_oc < 15.0 {
            let low_elem = if f_oc <= c_oc && f_oc <= l_oc {
                "Fire"
            } else if c_oc <= l_oc {
                "Cold"
            } else {
                "Lightning"
            };
            let (rname, cnt, grant, cost) =
                price_resist_socketable(low_elem, (15.0 - min_oc).ceil() as i64, economy);
            findings.push(DoctorFinding {
                severity: DoctorSeverity::Warn,
                category: DoctorCategory::Resists,
                title: format!("Low Elemental Overcap ({low_elem} +{min_oc:.0}% / 15%+ target)"),
                detail: format!(
                    "Exposure and Elemental Weakness strip 15–20% resist in T15 maps. Overcaps: Fire +{f_oc:.0}% · Cold +{c_oc:.0}% · Light +{l_oc:.0}%."
                ),
                cheapest_fix: Some(format!(
                    "{cnt}× {rname} (+{grant}% {low_elem}) or swap 1 ring suffix"
                )),
                fix_cost_ex: Some(round1(cost)),
            });
        } else {
            findings.push(DoctorFinding {
                severity: DoctorSeverity::Good,
                category: DoctorCategory::Resists,
                title: "Elemental Resistances Capped".to_string(),
                detail: if has_overcap {
                    format!(
                        "Fire {fire_r:.0}% (+{f_oc:.0}%) · Cold {cold_r:.0}% (+{c_oc:.0}%) · Light {light_r:.0}% (+{l_oc:.0}%)."
                    )
                } else {
                    format!("Fire {fire_r:.0}% · Cold {cold_r:.0}% · Light {light_r:.0}%.")
                },
                cheapest_fix: None,
                fix_cost_ex: None,
            });
        }
    }
    uncapped_elems
}

fn check_chaos_resist(
    bs: &HashMap<String, f64>,
    level: i64,
    ci: bool,
    economy: Option<&EconomySnapshot>,
    findings: &mut Vec<DoctorFinding>,
) {
    if ci {
        findings.push(DoctorFinding {
            severity: DoctorSeverity::Good,
            category: DoctorCategory::Resists,
            title: "Chaos Immune (Chaos Inoculation)".to_string(),
            detail: "Full immunity to Chaos hits and Poison via Chaos Inoculation.".to_string(),
            cheapest_fix: None,
            fix_cost_ex: None,
        });
    } else if bs.contains_key("ChaosResist") {
        let chaos_r = stat(bs, "ChaosResist");
        if level >= 65 && chaos_r < 0.0 {
            let need = (25.0 - chaos_r).ceil() as i64;
            let (cname, cnt, grant, cost) = price_resist_socketable("Chaos", need.min(22), economy);
            findings.push(DoctorFinding {
                severity: DoctorSeverity::Critical,
                category: DoctorCategory::Resists,
                title: format!("Negative Chaos Resistance ({chaos_r:.0}%)"),
                detail: "Instant-death risk: Ritual, Delirium, and Volatile Plants hit with heavy Chaos bursts.".to_string(),
                cheapest_fix: Some(format!(
                    "Amethyst Ring base (+13% Chaos) or {cnt}× {cname} (+{grant}% Chaos)"
                )),
                fix_cost_ex: Some(round1(cost)),
            });
        } else if level >= 75 && chaos_r < 35.0 {
            let (cname, cnt, grant, cost) =
                price_resist_socketable("Chaos", (35.0 - chaos_r).ceil() as i64, economy);
            findings.push(DoctorFinding {
                severity: DoctorSeverity::Warn,
                category: DoctorCategory::Resists,
                title: format!("Low Chaos Resistance ({chaos_r:.0}% / 35%+ target)"),
                detail: "T15 maps and Pinnacle bosses mix Chaos into ground pools and projectiles."
                    .to_string(),
                cheapest_fix: Some(format!(
                    "Add Chaos Res suffix on Ring/Belt or {cnt}× {cname} (+{grant}% Chaos)"
                )),
                fix_cost_ex: Some(round1(cost)),
            });
        } else if chaos_r >= 35.0 {
            findings.push(DoctorFinding {
                severity: DoctorSeverity::Good,
                category: DoctorCategory::Resists,
                title: format!("Solid Chaos Resistance ({chaos_r:.0}%)"),
                detail: "Above the 35% T15 floor for Chaos volatiles and ground pools.".to_string(),
                cheapest_fix: None,
                fix_cost_ex: None,
            });
        }
    }
}

fn check_es_stun_ailment_traps(
    bs: &HashMap<String, f64>,
    es_state: &EsThresholdState,
    anoint_options: &[AnointOption],
    findings: &mut Vec<DoctorFinding>,
) {
    let life = stat(bs, "Life");
    let es = stat(bs, "EnergyShield");
    let stun_th = stat(bs, "StunThreshold");
    let ail_th = stat(bs, "AilmentThreshold");
    if es_state.low_stun_trap || es_state.low_ailment_trap {
        let suggested = anoint_options.iter().find(|a| {
            let low = a.stats_summary.to_ascii_lowercase();
            let covers_stun = low.contains("stun threshold") && low.contains("energy shield");
            let covers_ail = (low.contains("freeze threshold")
                || low.contains("ailment threshold"))
                && low.contains("energy shield");
            (es_state.low_stun_trap && covers_stun)
                || (es_state.low_ailment_trap
                    && (covers_ail || a.notable.eq_ignore_ascii_case("icebreaker")))
        });
        let (title, fallback_fix) = match (es_state.low_stun_trap, es_state.low_ailment_trap) {
            (true, true) => (
                "CI / Energy Shield Stun & Freeze Threshold Trap",
                "Anoint Icebreaker / Abasement / Hallowed or equip Stone + Thawing Charms",
            ),
            (true, false) => (
                "CI / Energy Shield Stun Threshold Trap",
                "Anoint Abasement / Asceticism / Hallowed or equip a Stone Charm",
            ),
            (false, true) => (
                "CI / Energy Shield Freeze & Ailment Threshold Trap",
                "Anoint Icebreaker / Shimmering Mirage / Hallowed or equip a Thawing Charm",
            ),
            (false, false) => unreachable!(),
        };
        let (fix_txt, fix_cost) = if let Some(an) = suggested {
            (
                format!(
                    "Anoint {} ({}) or run Stone / Thawing Charms",
                    an.notable,
                    an.recipe.join(" + ")
                ),
                Some(an.cost_ex),
            )
        } else {
            (fallback_fix.to_string(), Some(12.0))
        };
        // Compute min only over trapped present threshold keys so an absent or covered key
        // never falsely escalates a partial-coverage or non-CI warn into critical.
        let min_trapped_th = [
            (es_state.low_stun_trap && bs.contains_key("StunThreshold")).then_some(stun_th),
            (es_state.low_ailment_trap && bs.contains_key("AilmentThreshold")).then_some(ail_th),
        ]
        .into_iter()
        .flatten()
        .reduce(f64::min);
        let neither_notable = !es_state.has_es_stun_notable && !es_state.has_es_ailment_notable;
        let is_critical = (es_state.low_stun_trap && es_state.low_ailment_trap && es_state.ci)
            || (neither_notable && (es_state.ci || min_trapped_th.is_some_and(|m| m < 400.0)));
        findings.push(DoctorFinding {
            severity: if is_critical {
                DoctorSeverity::Critical
            } else {
                DoctorSeverity::Warn
            },
            category: DoctorCategory::StunFreeze,
            title: title.to_string(),
            detail: format!(
                "Micro-stun and Freeze lock risk: Stun ({stun_th:.0}) and Ailment ({ail_th:.0}) thresholds scale off Life, not your {es:.0} ES. Convert ES via Abasement, Icebreaker, Hallowed, or Eldritch Will, or run Stone + Thawing Charms."
            ),
            cheapest_fix: Some(fix_txt),
            fix_cost_ex: fix_cost,
        });
    } else if (es_state.ci || es > 2.5 * life.max(1.0)) && es >= 500.0 {
        findings.push(DoctorFinding {
            severity: DoctorSeverity::Good,
            category: DoctorCategory::StunFreeze,
            title: "ES Stun & Ailment Thresholds Covered".to_string(),
            detail: format!(
                "Stun {stun_th:.0} · Ailment {ail_th:.0} scales cleanly with {es:.0} ES."
            ),
            cheapest_fix: None,
            fix_cost_ex: None,
        });
    }
}

fn check_ele_max_hit_imbalance(
    ele_hits: &[(&'static str, f64)],
    uncapped_elems: &[(&'static str, f64, f64, i64)],
    findings: &mut Vec<DoctorFinding>,
) -> bool {
    if ele_hits.len() < 2 {
        return false;
    }
    let min_h = ele_hits
        .iter()
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .copied()
        .unwrap();
    let max_h = ele_hits
        .iter()
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .copied()
        .unwrap();
    let min_already_uncapped = uncapped_elems.iter().any(|(e, _, _, _)| *e == min_h.0);
    if max_h.1 > 0.0 && min_h.1 < max_h.1 * 0.55 && !min_already_uncapped {
        findings.push(DoctorFinding {
            severity: DoctorSeverity::Warn,
            category: DoctorCategory::Defense,
            title: format!(
                "{} Max Hit Lags Behind ({:.0} vs {:.0} {})",
                min_h.0, min_h.1, max_h.1, max_h.0
            ),
            detail: format!(
                "Biggest one-shot risk: {} Max Hit ({:.0}) is only {:.0}% of your {} Max Hit ({:.0}).",
                min_h.0,
                min_h.1,
                (min_h.1 / max_h.1) * 100.0,
                max_h.0,
                max_h.1
            ),
            cheapest_fix: Some(
                "Add +Max Elemental Res or Armour-applies-to-Elemental rolls".to_string(),
            ),
            fix_cost_ex: None,
        });
        return true;
    }
    false
}

fn check_endgame_max_hits(
    bs: &HashMap<String, f64>,
    level: i64,
    uncapped_elems: &[(&'static str, f64, f64, i64)],
    findings: &mut Vec<DoctorFinding>,
) {
    if level < 65 {
        return;
    }
    let phys_max = stat(bs, "PhysicalMaximumHitTaken");
    let fire_max = stat(bs, "FireMaximumHitTaken");
    let cold_max = stat(bs, "ColdMaximumHitTaken");
    let light_max = stat(bs, "LightningMaximumHitTaken");
    let ele_hits: Vec<(&'static str, f64)> = [
        ("Fire", fire_max),
        ("Cold", cold_max),
        ("Lightning", light_max),
    ]
    .into_iter()
    .filter(|(_, v)| *v > 0.0 && *v < INF_SENTINEL)
    .collect();
    let min_ele = ele_hits
        .iter()
        .map(|(_, v)| *v)
        .reduce(f64::min)
        .unwrap_or(0.0);

    let (phys_warn_floor, phys_crit_floor) = if level >= 75 {
        (3500.0, 2200.0)
    } else {
        (2500.0, 1600.0)
    };

    let mut flagged_max_hit = false;
    if phys_max > 0.0 && phys_max < phys_warn_floor {
        flagged_max_hit = true;
        findings.push(DoctorFinding {
            severity: if phys_max < phys_crit_floor {
                DoctorSeverity::Critical
            } else {
                DoctorSeverity::Warn
            },
            category: DoctorCategory::Defense,
            title: format!("Low Physical Max Hit ({phys_max:.0})"),
            detail: format!(
                "Boss slam one-shot risk ({phys_max:.0} Phys Max Hit): Armour falls off against giant hits. Stack Life/ES, Block, or Phys taken as Ele."
            ),
            cheapest_fix: Some(
                "Upgrade Body Armour / Shield base or stack flat Life/ES + Phys-taken-as-Ele"
                    .to_string(),
            ),
            fix_cost_ex: Some(30.0),
        });
    }
    if check_ele_max_hit_imbalance(&ele_hits, uncapped_elems, findings) {
        flagged_max_hit = true;
    }
    // Compare Physical vs min-Elemental with a realistic PoE 2 ratio (0.28, since 75% Ele Res
    // naturally makes Ele Max Hit ~4× raw pool before Phys mitigation).
    if !flagged_max_hit
        && phys_max > 0.0
        && phys_max < INF_SENTINEL
        && min_ele > 0.0
        && phys_max < min_ele * 0.28
    {
        flagged_max_hit = true;
        findings.push(DoctorFinding {
            severity: DoctorSeverity::Warn,
            category: DoctorCategory::Defense,
            title: format!("Physical Max Hit Lags Behind ({phys_max:.0} vs {min_ele:.0} Ele)"),
            detail: format!(
                "Biggest one-shot risk: Physical Max Hit ({phys_max:.0}) is only {:.0}% of your Elemental Max Hit ({min_ele:.0}).",
                (phys_max / min_ele) * 100.0
            ),
            cheapest_fix: Some(
                "Add flat Life/ES, Armour, Block, or Phys-taken-as-Ele".to_string(),
            ),
            fix_cost_ex: None,
        });
    }
    if !flagged_max_hit && level >= 75 && phys_max >= 5000.0 && min_ele >= 8000.0 {
        findings.push(DoctorFinding {
            severity: DoctorSeverity::Good,
            category: DoctorCategory::Defense,
            title: format!("Balanced Endgame Max Hits (Phys {phys_max:.0}, Ele {min_ele:.0})"),
            detail: format!(
                "Phys ({phys_max:.0}) and Elemental ({min_ele:.0}) Max Hits are well balanced for T15 maps."
            ),
            cheapest_fix: None,
            fix_cost_ex: None,
        });
    }
}

fn check_spirit_and_campaign_bonuses(
    bs: &HashMap<String, f64>,
    level: i64,
    input: &BuildDoctorInput<'_>,
    findings: &mut Vec<DoctorFinding>,
) {
    let has_spirit = bs.contains_key("Spirit") || bs.contains_key("SpiritUnreserved");
    let spirit_total = stat(bs, "Spirit");
    let spirit_unres = stat(bs, "SpiritUnreserved");
    if has_spirit {
        if spirit_unres < -0.5 {
            findings.push(DoctorFinding {
                severity: DoctorSeverity::Critical,
                category: DoctorCategory::Spirit,
                title: format!("Spirit Deficit ({spirit_unres:.0} Unreserved)"),
                detail: format!(
                    "Persistent aura or Herald turned off: reservations exceed total Spirit by {:.0}.",
                    spirit_unres.abs()
                ),
                cheapest_fix: Some(
                    "Add +Spirit on Amulet / Body Armour or turn off lowest-priority buff"
                        .to_string(),
                ),
                fix_cost_ex: Some(15.0),
            });
        } else if spirit_unres >= 30.0 {
            findings.push(DoctorFinding {
                severity: DoctorSeverity::Warn,
                category: DoctorCategory::Spirit,
                title: format!("{spirit_unres:.0} Unused Spirit"),
                detail: format!(
                    "{spirit_unres:.0} free Spirit sitting idle. Add a Herald, Wind Dancer, Ghost Dance, or Scavenged Plating."
                ),
                cheapest_fix: Some(
                    "Socket a 30-Spirit buff gem or Vitality / Clarity support".to_string(),
                ),
                fix_cost_ex: Some(1.0),
            });
        } else if spirit_total > 0.0 {
            findings.push(DoctorFinding {
                severity: DoctorSeverity::Good,
                category: DoctorCategory::Spirit,
                title: format!(
                    "Spirit Efficiently Used ({:.0}/{:.0})",
                    (spirit_total - spirit_unres).max(0.0),
                    spirit_total
                ),
                detail: "No Spirit overflow and under 30 unused Spirit.".to_string(),
                cheapest_fix: None,
                fix_cost_ex: None,
            });
        }
    }

    if level < 45 {
        return;
    }
    let expected_spirit = if level >= 65 { 100.0 } else { 60.0 };
    if bs.contains_key("Spirit") && spirit_total > 0.0 && spirit_total < expected_spirit {
        findings.push(DoctorFinding {
            severity: DoctorSeverity::Warn,
            category: DoctorCategory::Campaign,
            title: format!("Missed Spirit? ({spirit_total:.0}/{expected_spirit:.0})"),
            detail: if level >= 65 {
                "Campaign bosses grant 100 base Spirit: Act 1 King in the Mists (+30), Act 3 Ignagduk in Azak Bog (+30), and Acts 4–6 Spirit bosses (+40). Gear or uniques can shift this total.".to_string()
            } else {
                "Campaign bosses grant 60 base Spirit through Act 3: Act 1 King in the Mists (+30) and Act 3 Ignagduk (+30), plus +40 in Acts 4–6.".to_string()
            },
            cheapest_fix: Some(
                "Check World Map skull icons across Acts 1–6 for campaign Spirit bosses (0 Ex)"
                    .to_string(),
            ),
            fix_cost_ex: Some(0.0),
        });
    }
    let points_used = input
        .passive_points_used
        .unwrap_or(input.allocated_node_count);
    if points_used > 0 {
        let expected_quest: i64 = if level >= 65 {
            24
        } else if level >= 55 {
            18
        } else {
            12
        };
        let expected_passives = (level - 1 + expected_quest).max(0) as usize;
        if points_used + 4 < expected_passives {
            findings.push(DoctorFinding {
                severity: DoctorSeverity::Warn,
                category: DoctorCategory::Campaign,
                title: format!("Missed Passives? ({points_used}/~{expected_passives})"),
                detail: "PoE 2 has no /passives command. Check Acts 1–6 World Map skull icons for missed Book of Specialisation bosses (+2 Passives each).".to_string(),
                cheapest_fix: Some(
                    "Complete remaining skull boss quests for +2 Passive books (0 Ex)".to_string(),
                ),
                fix_cost_ex: Some(0.0),
            });
        }
    }
}

fn detect_main_skill_kind<'a>(
    input: &'a BuildDoctorInput<'a>,
) -> (Option<&'a crate::archetypes::LiveSkill>, bool, bool) {
    let main_live = input
        .archetype_input
        .live_skills
        .iter()
        .find(|s| s.is_main)
        .or_else(|| input.archetype_input.live_skills.first());
    let main_is_spell = match main_live {
        Some(sk) if !sk.skill_types.is_empty() => sk
            .skill_types
            .iter()
            .any(|t| t.eq_ignore_ascii_case("Spell")),
        _ => {
            let has_spell_sens = input
                .sensitivities
                .iter()
                .any(|s| (s.key == "spell_dmg" || s.key == "cast_spd") && s.dps_pct > 0.5);
            let has_atk_sens = input
                .sensitivities
                .iter()
                .any(|s| s.key == "atk_spd" && s.dps_pct > 0.5);
            has_spell_sens && !has_atk_sens
        }
    };
    let main_is_attack = match main_live {
        Some(sk) if !sk.skill_types.is_empty() => sk
            .skill_types
            .iter()
            .any(|t| t.eq_ignore_ascii_case("Attack")),
        _ => !main_is_spell,
    };
    (main_live, main_is_spell, main_is_attack)
}

fn check_attack_hit_chance(
    bs: &HashMap<String, f64>,
    main_is_attack: bool,
    findings: &mut Vec<DoctorFinding>,
) {
    let hit_chance = stat(bs, "HitChance");
    if !main_is_attack || !bs.contains_key("HitChance") || hit_chance <= 0.0 {
        return;
    }
    if hit_chance < 90.0 {
        findings.push(DoctorFinding {
            severity: if hit_chance < 80.0 {
                DoctorSeverity::Critical
            } else {
                DoctorSeverity::Warn
            },
            category: DoctorCategory::Sockets,
            title: format!("Low Attack Hit Chance ({hit_chance:.1}%)"),
            detail: format!(
                "Missing attacks cuts DPS, leech, and ailment buildup ({hit_chance:.1}% vs 95–100% target)."
            ),
            cheapest_fix: Some(
                "Add flat Accuracy on Gloves/Ring/Helmet or socket Precision support".to_string(),
            ),
            fix_cost_ex: Some(5.0),
        });
    } else if hit_chance >= 95.0 {
        findings.push(DoctorFinding {
            severity: DoctorSeverity::Good,
            category: DoctorCategory::Sockets,
            title: format!("Accuracy Solid ({hit_chance:.1}% Hit)"),
            detail: format!("Main attack Hit Chance is at or near cap ({hit_chance:.1}%)."),
            cheapest_fix: None,
            fix_cost_ex: None,
        });
    }
}

fn check_mana_sustain(
    bs: &HashMap<String, f64>,
    input: &BuildDoctorInput<'_>,
    main_live: Option<&crate::archetypes::LiveSkill>,
    main_is_spell: bool,
    main_is_attack: bool,
    findings: &mut Vec<DoctorFinding>,
) {
    let has_blood_magic = stat(bs, "BloodMagic") > 0.5
        || input
            .archetype_input
            .allocated_keystones
            .iter()
            .any(|k| k.eq_ignore_ascii_case("blood magic"));
    let has_es_protects_mana = stat(bs, "EnergyShieldProtectsMana") > 0.5;
    let is_cooldown_or_triggered = main_live.is_some_and(|sk| {
        sk.triggered_by.is_some()
            || sk.skill_types.iter().any(|t| {
                t.eq_ignore_ascii_case("Cooldown")
                    || t.eq_ignore_ascii_case("HasCooldown")
                    || t.eq_ignore_ascii_case("Triggered")
            })
    }) || stat(bs, "Cooldown") > 0.5;
    if has_blood_magic || has_es_protects_mana || is_cooldown_or_triggered {
        return;
    }

    let mana_cost_ps = match bs
        .get("ManaPerSecondCost")
        .copied()
        .filter(|v| v.is_finite() && *v >= 0.0)
    {
        Some(mps) => mps,
        None => stat(bs, "ManaCost") * stat(bs, "Speed"),
    };
    let mana_recovery =
        stat(bs, "ManaRegenRecovery") + stat(bs, "ManaLeechRateTotal") + stat(bs, "ManaOnHitRate");
    let mana_pool = stat(bs, "Mana");
    if mana_cost_ps > 10.0
        && mana_pool > 0.0
        && mana_cost_ps > mana_recovery * 1.8
        && (mana_cost_ps - mana_recovery) > mana_pool * 0.25
    {
        let spell_only = main_is_spell && !main_is_attack;
        findings.push(DoctorFinding {
            severity: DoctorSeverity::Warn,
            category: DoctorCategory::Sockets,
            title: format!(
                "Mana Sustain Deficit ({mana_cost_ps:.0}/s cost vs {mana_recovery:.0}/s recovery)"
            ),
            detail: if spell_only {
                format!(
                    "Continuous casting empties your Mana pool in under 4s ({mana_cost_ps:.0}/s spent vs {mana_recovery:.0}/s recovered)."
                )
            } else {
                format!(
                    "Continuous attacking empties your Mana pool in under 4s ({mana_cost_ps:.0}/s spent vs {mana_recovery:.0}/s recovered)."
                )
            },
            cheapest_fix: Some(if spell_only {
                "Add % Mana Regeneration / Mana on Kill on Rings/Amulet or link Inspiration / Clarity support".to_string()
            } else {
                "Add Mana Leech / Mana on Kill on Ring/Gloves or link Inspiration support"
                    .to_string()
            }),
            fix_cost_ex: Some(5.0),
        });
    }
}

fn check_accuracy_and_mana_sustain(
    bs: &HashMap<String, f64>,
    input: &BuildDoctorInput<'_>,
    findings: &mut Vec<DoctorFinding>,
) {
    let (main_live, main_is_spell, main_is_attack) = detect_main_skill_kind(input);
    check_attack_hit_chance(bs, main_is_attack, findings);
    check_mana_sustain(
        bs,
        input,
        main_live,
        main_is_spell,
        main_is_attack,
        findings,
    );
}

fn run_diagnostic_checks(
    input: &BuildDoctorInput<'_>,
    ci: bool,
    low_stun_trap: bool,
    low_ailment_trap: bool,
    has_es_stun_notable: bool,
    has_es_ailment_notable: bool,
    anoint_options: &[AnointOption],
) -> Vec<DoctorFinding> {
    let bs = input.base_stats;
    let level = input.character.level;
    let mut findings: Vec<DoctorFinding> = Vec::new();
    let es_state = EsThresholdState {
        ci,
        low_stun_trap,
        low_ailment_trap,
        has_es_stun_notable,
        has_es_ailment_notable,
    };

    let uncapped_elems = check_elemental_resists(bs, level, input.economy, &mut findings);
    check_chaos_resist(bs, level, ci, input.economy, &mut findings);
    check_es_stun_ailment_traps(bs, &es_state, anoint_options, &mut findings);
    check_endgame_max_hits(bs, level, &uncapped_elems, &mut findings);
    check_spirit_and_campaign_bonuses(bs, level, input, &mut findings);
    check_accuracy_and_mana_sustain(bs, input, &mut findings);

    // Order: critical -> warn -> good
    findings.sort_by_key(|f| match f.severity {
        DoctorSeverity::Critical => 0u8,
        DoctorSeverity::Warn => 1u8,
        DoctorSeverity::Good => 2u8,
    });
    findings
}

struct AnointScoringContext {
    life_s: f64,
    es_s: f64,
    arm_s: f64,
    eva_s: f64,
    blk_s: f64,
    block_chance: f64,
    crit_s: f64,
    cdmg_s: f64,
    aspd_s: f64,
    cspd_s: f64,
    phys_s: f64,
    ele_s: f64,
    spell_s: f64,
    minion_s: f64,
    dot_s: f64,
    ele_uncapped: bool,
    chaos_low: bool,
    ci: bool,
    low_stun_trap: bool,
    low_ailment_trap: bool,
}

impl AnointScoringContext {
    fn new(
        sens_map: &HashMap<&str, &StatSensitivity>,
        base_stats: &HashMap<String, f64>,
        ci: bool,
        low_stun_trap: bool,
        low_ailment_trap: bool,
    ) -> Self {
        let val = |k: &str| -> f64 {
            sens_map
                .get(k)
                .map(|s| {
                    s.dps_pct.max(0.0) * 1.15
                        + s.ehp_pct.max(0.0) * 0.90
                        + s.max_hit_pct.max(0.0) * 0.65
                })
                .unwrap_or(0.0)
        };
        let ele_uncapped = ["FireResist", "ColdResist", "LightningResist"]
            .iter()
            .zip(["FireResistMax", "ColdResistMax", "LightningResistMax"])
            .any(|(r, c)| {
                base_stats.contains_key(*r) && stat(base_stats, r) < stat_cap(base_stats, c) - 0.5
            });
        let chaos_low =
            !ci && base_stats.contains_key("ChaosResist") && stat(base_stats, "ChaosResist") < 35.0;
        Self {
            life_s: if ci { 0.0 } else { val("life").max(2.0) },
            es_s: val("es").max(if ci { 10.0 } else { 0.0 }),
            arm_s: val("armour"),
            eva_s: val("evasion"),
            blk_s: val("block"),
            block_chance: stat(base_stats, "BlockChance"),
            crit_s: val("crit"),
            cdmg_s: val("crit_dmg"),
            aspd_s: val("atk_spd"),
            cspd_s: val("cast_spd"),
            phys_s: val("phys_dmg"),
            ele_s: val("ele_dmg"),
            spell_s: val("spell_dmg"),
            minion_s: val("minion_dmg"),
            dot_s: val("dot_dmg"),
            ele_uncapped,
            chaos_low,
            ci,
            low_stun_trap,
            low_ailment_trap,
        }
    }
}

struct AnointTagAcc {
    tags: [&'static str; 3],
    len: usize,
}

impl AnointTagAcc {
    #[inline]
    fn new() -> Self {
        Self {
            tags: [""; 3],
            len: 0,
        }
    }

    #[inline]
    fn push(&mut self, t: &'static str) {
        if self.len < 3 && !self.tags[..self.len].contains(&t) {
            self.tags[self.len] = t;
            self.len += 1;
        }
    }
}

#[inline]
fn is_non_player_anoint_line(low: &str) -> bool {
    low.contains("companion")
        || low.contains("shades")
        || low.contains("shade ")
        || low.contains("shade's")
        || low.ends_with("shade")
        || low.contains("totem")
        || low.contains("banner")
        || (low.contains("enemies")
            && (low.contains(" have ")
                || low.contains(" gain ")
                || low.contains(" deal ")
                || low.contains(" explode")
                || low.contains(" maximum life")))
}

#[inline]
fn score_special_polarity_anoint_line(
    low: &str,
    mag: f64,
    total: &mut f64,
    tags: &mut AnointTagAcc,
) -> bool {
    // Handle "Hits against you ..." explicitly:
    // - reduced/less critical damage/chance on hits against you is BENEFICIAL defensive Crit DR
    // - increased/more critical on hits against you is a downside
    // - never let "Hits against you" score as player offense!
    if low.contains("hits against you") {
        if low.contains("critical") {
            if low.contains("reduced ") || low.contains("less ") {
                *total += mag.min(50.0) * 0.14;
                tags.push("Crit DR");
            } else if low.contains("increased ") || low.contains("more ") {
                *total -= mag.min(50.0) * 0.15;
            }
        }
        return true;
    }

    // Handle "Movement Speed Penalty" explicitly (inverted polarity vs Movement Speed!)
    if low.contains("movement speed penalty") {
        if low.contains("reduced ") || low.contains("less ") {
            *total += mag.min(25.0) * 0.25;
            tags.push("Move Speed");
        } else if low.contains("increased ") || low.contains("more ") {
            *total -= mag.min(25.0) * 0.35;
        }
        return true;
    }

    false
}

#[inline]
fn score_es_threshold_anoint_line(
    low: &str,
    mag: f64,
    sign: f64,
    ctx: &AnointScoringContext,
    total: &mut f64,
    tags: &mut AnointTagAcc,
) -> bool {
    // CI / High-ES Stun & Freeze threshold conversion (massive priority when trapped!)
    let is_es_stun = (low.contains("energy shield to your stun threshold")
        || low.contains("energy shield instead of life")
        || (low.contains("stun threshold") && low.contains("energy shield")))
        && (ctx.low_stun_trap || ctx.es_s > 2.0);
    let is_es_ailment = (low.contains("energy shield to your ailment threshold")
        || low.contains("energy shield to your freeze threshold")
        || ((low.contains("freeze threshold") || low.contains("ailment threshold"))
            && low.contains("energy shield")))
        && (ctx.low_ailment_trap || ctx.es_s > 2.0);
    if is_es_stun || is_es_ailment {
        let trapped_match =
            (is_es_stun && ctx.low_stun_trap) || (is_es_ailment && ctx.low_ailment_trap);
        let mult = if trapped_match { 0.95 } else { 0.25 };
        *total += sign * (mag.min(100.0) * mult);
        if sign > 0.0 {
            tags.push("ES Threshold");
        }
        return true;
    }
    if (low.contains("stun threshold") && ctx.low_stun_trap)
        || ((low.contains("freeze threshold") || low.contains("ailment threshold"))
            && ctx.low_ailment_trap)
    {
        *total += sign * (mag.min(100.0) * 0.25);
        if sign > 0.0 {
            tags.push("Stun/Freeze");
        }
    }
    false
}

#[inline]
fn score_core_defense_anoint_line(
    low: &str,
    mag: f64,
    sign: f64,
    ctx: &AnointScoringContext,
    total: &mut f64,
    tags: &mut AnointTagAcc,
) -> bool {
    // Evaluate core defensive layers independently so hybrid notables credit every matching layer.
    let mut matched_def = false;
    let is_max_life_stat = (low.contains("increased maximum life")
        || low.contains("to maximum life")
        || low.contains("reduced maximum life")
        || low.contains("less maximum life"))
        && !low.contains("recover")
        && !low.contains("regenerate")
        && !low.contains("lose")
        && !low.contains("explode");
    if is_max_life_stat {
        matched_def = true;
        if !ctx.ci && ctx.life_s > 0.5 {
            let scale = if low.contains('%') { 4.0 } else { 40.0 };
            *total += sign * (mag.min(120.0) / scale) * ctx.life_s * 0.6;
            if sign > 0.0 {
                tags.push("Life");
            }
        }
    }
    if low.contains("maximum energy shield")
        || low.contains("increased energy shield")
        || (low.contains("increased ")
            && low.contains("energy shield")
            && !low.contains("recharge")
            && !low.contains("delay")
            && !low.contains("faster start"))
    {
        matched_def = true;
        if ctx.es_s > 0.5 {
            let scale = if low.contains('%') { 18.0 } else { 60.0 };
            *total += sign * (mag.min(100.0) / scale) * ctx.es_s * 0.85;
            if sign > 0.0 {
                tags.push("ES");
            }
        }
    }
    if low.contains("increased armour")
        || low.contains("armour also applies")
        || (low.contains("increased ") && low.contains("armour") && !low.contains("break"))
    {
        matched_def = true;
        if ctx.arm_s > 0.5 {
            *total += sign * (mag.min(80.0) / 25.0) * ctx.arm_s * 0.8;
            if sign > 0.0 {
                tags.push("Armour");
            }
        }
    }
    if low.contains("increased evasion") || (low.contains("increased ") && low.contains("evasion"))
    {
        matched_def = true;
        if ctx.eva_s > 0.5 {
            *total += sign * (mag.min(80.0) / 25.0) * ctx.eva_s * 0.8;
            if sign > 0.0 {
                tags.push("Evasion");
            }
        }
    }
    if low.contains("block chance") {
        matched_def = true;
        if ctx.blk_s > 0.5 || ctx.block_chance > 10.0 {
            *total += sign * (mag.min(30.0) / 8.0) * ctx.blk_s.max(3.0);
            if sign > 0.0 {
                tags.push("Block");
            }
        }
    }
    matched_def
}

#[inline]
fn score_resist_anoint_line(
    low: &str,
    mag: f64,
    sign: f64,
    ctx: &AnointScoringContext,
    total: &mut f64,
    tags: &mut AnointTagAcc,
) -> bool {
    let res_rejected = low.contains("penetrat")
        || low.contains("enemies")
        || low.contains("enemy")
        || low.contains("exposure");
    let neg_res = has_negative_number(low) || sign < 0.0;

    if low.contains("all elemental resistances") {
        if !res_rejected {
            if neg_res {
                *total -= mag.min(25.0) * 0.45;
            } else {
                let w = if ctx.ele_uncapped { 1.1 } else { 0.35 };
                *total += mag.min(25.0) * w;
                tags.push("All Res");
            }
        }
        return true;
    }
    if low.contains("chaos resistance") {
        if !res_rejected && !ctx.ci {
            if neg_res {
                *total -= mag.min(35.0) * 0.30;
            } else {
                let w = if ctx.chaos_low { 0.85 } else { 0.25 };
                *total += mag.min(35.0) * w;
                tags.push("Chaos Res");
            }
        }
        return true;
    }
    if low.contains("fire resistance")
        || low.contains("cold resistance")
        || low.contains("lightning resistance")
    {
        if !res_rejected {
            if neg_res {
                *total -= mag.min(35.0) * 0.30;
            } else if ctx.ele_uncapped {
                *total += mag.min(35.0) * 0.45;
                tags.push("Ele Res");
            }
        }
        return true;
    }
    false
}

#[inline]
fn score_offense_and_speed_anoint_line(
    low: &str,
    mag: f64,
    sign: f64,
    ctx: &AnointScoringContext,
    total: &mut f64,
    tags: &mut AnointTagAcc,
) {
    if low.contains("movement speed") {
        *total += sign * mag.min(15.0) * 1.1;
        if sign > 0.0 {
            tags.push("Move Speed");
        }
    } else if low.contains("critical damage bonus") || low.contains("critical strike multiplier") {
        if ctx.cdmg_s > 0.5 {
            *total += sign * (mag.min(60.0) / 20.0) * ctx.cdmg_s;
            if sign > 0.0 {
                tags.push("Crit Dmg");
            }
        }
    } else if low.contains("critical hit chance") || low.contains("critical strike chance") {
        if ctx.crit_s > 0.5 {
            *total += sign * (mag.min(60.0) / 25.0) * ctx.crit_s;
            if sign > 0.0 {
                tags.push("Crit");
            }
        }
    } else if low.contains("attack speed") {
        if ctx.aspd_s > 0.5 {
            *total += sign * (mag.min(25.0) / 8.0) * ctx.aspd_s;
            if sign > 0.0 {
                tags.push("Atk Spd");
            }
        }
    } else if low.contains("cast speed") {
        if ctx.cspd_s > 0.5 {
            *total += sign * (mag.min(25.0) / 8.0) * ctx.cspd_s;
            if sign > 0.0 {
                tags.push("Cast Spd");
            }
        }
    } else if low.contains("spell damage") {
        if ctx.spell_s > 0.5 {
            *total += sign * (mag.min(60.0) / 22.0) * ctx.spell_s;
            if sign > 0.0 {
                tags.push("Spell Dmg");
            }
        }
    } else if (low.contains("damage over time")
        || low.contains("ignite")
        || low.contains("bleed")
        || low.contains("poison"))
        && !low.contains("duration on you")
        && !low.contains("on you")
        && !low.contains("avoid")
        && !low.contains("immune")
        && !low.contains("taken")
    {
        if ctx.dot_s > 0.5 {
            *total += sign * (mag.min(60.0) / 22.0) * ctx.dot_s;
            if sign > 0.0 {
                tags.push("DoT");
            }
        }
    } else if low.contains("physical damage") {
        if ctx.phys_s > 0.5 {
            *total += sign * (mag.min(60.0) / 22.0) * ctx.phys_s;
            if sign > 0.0 {
                tags.push("Phys Dmg");
            }
        }
    } else if low.contains("elemental damage")
        || low.contains("fire damage")
        || low.contains("cold damage")
        || low.contains("lightning damage")
    {
        if ctx.ele_s > 0.5 {
            *total += sign * (mag.min(60.0) / 22.0) * ctx.ele_s;
            if sign > 0.0 {
                tags.push("Ele Dmg");
            }
        }
    } else if low.contains("attack damage")
        && (ctx.phys_s > 0.5 || ctx.ele_s > 0.5 || ctx.aspd_s > 0.5)
    {
        *total += sign * (mag.min(60.0) / 24.0) * ctx.phys_s.max(ctx.ele_s).max(ctx.aspd_s);
        if sign > 0.0 {
            tags.push("Attack Dmg");
        }
    }
}

fn score_anoint_notable_fast(
    emo: &CraftLiquidEmotion,
    ctx: &AnointScoringContext,
    low_buf: &mut String,
) -> (f64, [&'static str; 3], usize) {
    let mut total = 0.0;
    let mut tags = AnointTagAcc::new();

    for line in &emo.stats {
        lowercase_into(line, low_buf);
        let low = low_buf.as_str();
        let mag = first_positive_number(low);

        if is_non_player_anoint_line(low)
            || score_special_polarity_anoint_line(low, mag, &mut total, &mut tags)
        {
            continue;
        }

        // Penalize downside lines slightly, but exempt beneficial defensive/cost/debuff reductions.
        let is_beneficial_reduction = low.contains("on you")
            || low.contains("mana cost")
            || low.contains("chill")
            || low.contains("freeze")
            || low.contains("shock")
            || low.contains("ignite")
            || low.contains("curse")
            || (low.contains("crit") && (low.contains("extra damage") || low.contains("taken")))
            || low.contains("damage taken")
            || low.contains("attribute requirement");
        let sign =
            if (low.contains("reduced ") || low.contains("less ")) && !is_beneficial_reduction {
                -0.35
            } else {
                1.0
            };

        if score_es_threshold_anoint_line(low, mag, sign, ctx, &mut total, &mut tags) {
            continue;
        }
        if low.contains("minion") {
            if ctx.minion_s > 0.5 {
                total += sign * (mag.min(80.0) / 20.0) * ctx.minion_s;
                if sign > 0.0 {
                    tags.push("Minions");
                }
            }
            continue;
        }
        if score_core_defense_anoint_line(low, mag, sign, ctx, &mut total, &mut tags) {
            continue;
        }
        if !score_resist_anoint_line(low, mag, sign, ctx, &mut total, &mut tags) {
            score_offense_and_speed_anoint_line(low, mag, sign, ctx, &mut total, &mut tags);
        }
    }

    (total.max(0.0), tags.tags, tags.len)
}

#[cfg(test)]
fn score_anoint_notable(
    emo: &CraftLiquidEmotion,
    sens_map: &HashMap<&str, &StatSensitivity>,
    base_stats: &HashMap<String, f64>,
    ci: bool,
    es_stun_trap: bool,
) -> (f64, Vec<&'static str>) {
    let ctx = AnointScoringContext::new(sens_map, base_stats, ci, es_stun_trap, es_stun_trap);
    let mut buf = String::new();
    let (score, tags, tag_len) = score_anoint_notable_fast(emo, &ctx, &mut buf);
    (score, tags[..tag_len].to_vec())
}

fn rank_anoint_options(
    input: &BuildDoctorInput<'_>,
    ci: bool,
    low_stun_trap: bool,
    low_ailment_trap: bool,
) -> Vec<AnointOption> {
    let Some(pool) = input.craft_pool else {
        return Vec::new();
    };
    let sens_map: HashMap<&str, &StatSensitivity> = input
        .sensitivities
        .iter()
        .map(|s| (s.key.as_str(), s))
        .collect();
    let ctx = AnointScoringContext::new(
        &sens_map,
        input.base_stats,
        ci,
        low_stun_trap,
        low_ailment_trap,
    );

    let equipped_anoint_low = input
        .equipped_amulet_anoint
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());

    // Pre-price each distinct Liquid Emotion (~13 unique strings) once instead of 2,874 times,
    // reuse a single lowercase scratch buffer, and materialize AnointOption strings only for top 8.
    struct ScoredAnointCandidate {
        value_per_ex: f64,
        rel: f64,
        cost_ex: f64,
        idx: usize,
        tags: [&'static str; 3],
        tag_len: usize,
    }
    let mut emo_prices: HashMap<&str, f64> = HashMap::with_capacity(16);
    let mut low_buf = String::with_capacity(128);
    let mut scored: Vec<ScoredAnointCandidate> = Vec::with_capacity(128);

    for (idx, emo) in pool.liquid_emotions.iter().enumerate() {
        if !emo.kind.eq_ignore_ascii_case("anoint")
            || emo.notable.trim().is_empty()
            || emo.recipe.is_empty()
        {
            continue;
        }
        lowercase_into(emo.notable.trim(), &mut low_buf);
        let already_allocated = input.allocated_notable_names.contains(low_buf.as_str())
            || equipped_anoint_low.as_deref() == Some(low_buf.as_str());
        // Skip notables already pathed on the passive tree, granted by gear, or currently anointed!
        if already_allocated {
            continue;
        }
        let (rel, tags, tag_len) = score_anoint_notable_fast(emo, &ctx, &mut low_buf);
        if rel <= 0.5 {
            continue;
        }
        let mut recipe_sum = 0.0;
        for ingredient in &emo.recipe {
            let price = *emo_prices.entry(ingredient.as_str()).or_insert_with(|| {
                lowercase_into(ingredient.trim(), &mut low_buf);
                price_liquid_emotion_lower(&low_buf, input.economy)
            });
            recipe_sum += price;
        }
        let cost_ex = round1(recipe_sum.max(0.1));
        let value_per_ex = rel / (cost_ex + 3.0).powf(0.55);
        scored.push(ScoredAnointCandidate {
            value_per_ex,
            rel,
            cost_ex,
            idx,
            tags,
            tag_len,
        });
    }

    scored.sort_by(|a, b| {
        b.value_per_ex
            .total_cmp(&a.value_per_ex)
            .then_with(|| b.rel.total_cmp(&a.rel))
            .then_with(|| {
                pool.liquid_emotions[a.idx]
                    .notable
                    .cmp(&pool.liquid_emotions[b.idx].notable)
            })
    });

    scored
        .into_iter()
        .take(8)
        .map(|cand| {
            let emo = &pool.liquid_emotions[cand.idx];
            let cost_ex = cand.cost_ex;
            let raw_stats = emo.stats.join(" · ");
            let stats_summary = if raw_stats.len() > 140 {
                let cut = raw_stats.floor_char_boundary(139);
                format!("{}…", raw_stats[..cut].trim_end())
            } else {
                raw_stats
            };
            let why = if cand.tag_len == 0 {
                "Build synergy".to_string()
            } else {
                cand.tags[..cand.tag_len].join(" + ")
            };
            let note = if cost_ex <= 10.0 {
                format!("Budget pick ({why}) · {cost_ex:.1} Ex")
            } else if cost_ex <= 80.0 {
                format!("Strong value ({why}) · {cost_ex:.1} Ex")
            } else {
                format!("Endgame BiS ({why}) · {cost_ex:.0} Ex")
            };
            AnointOption {
                notable: emo.notable.clone(),
                recipe: emo.recipe.clone(),
                cost_ex,
                stats_summary,
                already_allocated: false,
                note,
            }
        })
        .collect()
}

fn is_two_hand_weapon_type(itype: &str) -> bool {
    let low = itype.to_ascii_lowercase();
    low.contains("two hand")
        || low.contains("crossbow")
        || low.contains("quarterstaff")
        || low.contains("warstaff")
        || (low.contains("staff") && !low.contains("sceptre"))
        || low.contains("bow")
        || low.contains("talisman")
}

fn display_slot_target<'a>(target: &'a str, sub_type: Option<&str>) -> &'a str {
    if let Some(st) = sub_type.map(str::trim) {
        let t_low = target.trim().to_ascii_lowercase();
        let st_low = st.to_ascii_lowercase();
        if (t_low == "staff" || t_low == "staves")
            && (st_low.contains("warstaff") || st_low.contains("quarterstaff"))
        {
            return "Quarterstaff";
        }
        if (t_low == "shield" || t_low == "shields")
            && (st_low == "evasion" || st_low.contains("buckler"))
        {
            return "Buckler";
        }
    }
    target
}

fn lookup_equipped_slot<'a, T>(map: &'a HashMap<String, T>, slot: &str) -> Option<&'a T> {
    map.get(slot).or_else(|| match slot {
        "Weapon 1" => map
            .get("Weapon 1 Swap")
            .or_else(|| map.get("Weapon 1 Set 3")),
        "Weapon 2" => map
            .get("Weapon 2 Swap")
            .or_else(|| map.get("Weapon 2 Set 3")),
        _ => None,
    })
}

fn resolve_slot_trade_target<'a>(
    slot: &'a str,
    equipped_items: &'a HashMap<String, (String, String)>,
) -> &'a str {
    if (slot == "Weapon 1" || slot == "Weapon 2")
        && let Some((_, itype)) = lookup_equipped_slot(equipped_items, slot)
        && !itype.trim().is_empty()
    {
        return itype.as_str();
    }
    slot
}

fn build_slot_trade_links(
    input: &BuildDoctorInput<'_>,
    league: &str,
    div_rate: f64,
) -> Vec<SlotTradeLink> {
    let level = input.character.level;
    let base_budget = if level >= 75 {
        (div_rate * 1.0).clamp(50.0, 500.0)
    } else if level >= 50 {
        (div_rate * 0.35).clamp(15.0, 150.0)
    } else {
        20.0
    };

    let wep1_type = lookup_equipped_slot(input.equipped_items, "Weapon 1")
        .map(|(_, t)| t.as_str())
        .unwrap_or("");
    let wep1_low = wep1_type.to_ascii_lowercase();
    let wep1_is_bow = wep1_low.contains("bow") && !wep1_low.contains("crossbow");
    let wep2_empty = lookup_equipped_slot(input.equipped_items, "Weapon 2")
        .is_none_or(|(n, _)| n.trim().is_empty());
    let skip_wep2 = wep2_empty && is_two_hand_weapon_type(wep1_type) && !wep1_is_bow;

    const SLOTS: &[&str] = &[
        "Weapon 1",
        "Weapon 2",
        "Body Armour",
        "Helmet",
        "Gloves",
        "Boots",
        "Amulet",
        "Ring 1",
        "Belt",
    ];

    let mut weapon_types = input.archetype_input.weapon_set1_types.clone();
    if weapon_types.is_empty() {
        for wslot in ["Weapon 1", "Weapon 2"] {
            if let Some((_, wt)) = lookup_equipped_slot(input.equipped_items, wslot)
                && !wt.trim().is_empty()
            {
                let st = input
                    .equipped_item_subtypes
                    .and_then(|m| lookup_equipped_slot(m, wslot))
                    .map(String::as_str);
                weapon_types.push(display_slot_target(wt, st).to_string());
            }
        }
    }
    let main_skill_types: &[String] = input
        .archetype_input
        .live_skills
        .iter()
        .find(|s| s.is_main)
        .or_else(|| input.archetype_input.live_skills.first())
        .map(|s| s.skill_types.as_slice())
        .unwrap_or(&[]);

    let mut links = Vec::with_capacity(SLOTS.len());
    for &slot in SLOTS {
        if slot == "Weapon 2" && skip_wep2 {
            continue;
        }
        let budget = match slot {
            "Weapon 1" | "Body Armour" => base_budget,
            "Amulet" | "Weapon 2" => (base_budget * 0.8).max(15.0),
            _ => (base_budget * 0.5).max(10.0),
        };
        let target = if slot == "Weapon 2" && wep2_empty && wep1_is_bow {
            "Quiver"
        } else {
            resolve_slot_trade_target(slot, input.equipped_items)
        };
        let sub_type = input
            .equipped_item_subtypes
            .and_then(|m| lookup_equipped_slot(m, slot))
            .map(String::as_str);
        let mut link = build_weighted_sum_trade_url_with_context(
            target,
            league,
            input.sensitivities,
            input.base_stats,
            budget,
            div_rate,
            input.craft_pool,
            &TradeUrlContext {
                sub_type,
                weapon_types: &weapon_types,
                main_skill_types,
            },
        );
        // Preserve user-facing PoB slot name while keeping the exact Trade2 category inside trade_url
        link.slot = slot.to_string();
        let disp_target = display_slot_target(target, sub_type);
        if disp_target != slot {
            let suffix = link
                .label
                .split_once('(')
                .map(|(_, rest)| format!("({rest}"))
                .unwrap_or_default();
            link.label = format!("{slot} · {disp_target} {suffix}")
                .trim()
                .to_string();
        }
        links.push(link);
    }
    links
}

fn push_top_finding_roi(findings: &[DoctorFinding], eff_div: f64, items: &mut Vec<UpgradeRoiItem>) {
    let Some(top_fix) = findings.iter().find(|f| {
        matches!(f.severity, DoctorSeverity::Critical | DoctorSeverity::Warn)
            && f.cheapest_fix.is_some()
    }) else {
        return;
    };
    let cost = top_fix.fix_cost_ex.unwrap_or(2.0).max(0.5);
    let base_power = if top_fix.severity == DoctorSeverity::Critical {
        42.0
    } else {
        22.0
    };
    let roi = round2(base_power / (cost / eff_div + 0.08));
    items.push(UpgradeRoiItem {
        rank: 0,
        category: RoiCategory::Rune,
        title: format!("Fix: {}", top_fix.title),
        impact_label: if top_fix.severity == DoctorSeverity::Critical {
            "Critical survivability fix".to_string()
        } else {
            "High-value survivability fix".to_string()
        },
        est_cost_ex: round1(cost),
        roi_score: roi,
        detail: top_fix
            .cheapest_fix
            .clone()
            .unwrap_or_else(|| top_fix.detail.clone()),
        trade_url: None,
    });
}

fn push_top_anoint_roi(
    input: &BuildDoctorInput<'_>,
    anoint_options: &[AnointOption],
    eff_div: f64,
    items: &mut Vec<UpgradeRoiItem>,
) {
    let Some(top_anoint) = anoint_options.first() else {
        return;
    };
    let cost = top_anoint.cost_ex.max(0.5);
    let cur_anoint = input
        .equipped_amulet_anoint
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let (base_power, detail) = if let Some(cur) = cur_anoint {
        (
            10.0,
            format!(
                "Replaces {cur} · Recipe: {} · {}",
                top_anoint.recipe.join(" + "),
                top_anoint.stats_summary
            ),
        )
    } else {
        (
            28.0,
            format!(
                "Recipe: {} · {}",
                top_anoint.recipe.join(" + "),
                top_anoint.stats_summary
            ),
        )
    };
    let roi = round2(base_power / (cost / eff_div + 0.12));
    items.push(UpgradeRoiItem {
        rank: 0,
        category: RoiCategory::Anoint,
        title: format!("Anoint: {}", top_anoint.notable),
        impact_label: top_anoint.note.clone(),
        est_cost_ex: round1(cost),
        roi_score: roi,
        detail,
        trade_url: None,
    });
}

fn push_main_gem_roi(input: &BuildDoctorInput<'_>, eff_div: f64, items: &mut Vec<UpgradeRoiItem>) {
    if input.character.level < 65 {
        return;
    }
    let live_main_name = input
        .archetype_input
        .live_skills
        .iter()
        .find(|s| s.is_main)
        .map(|s| s.name.as_str());
    let gem_name = input
        .main_gem_name
        .or(live_main_name)
        .unwrap_or("Main Skill");
    let target_gem_lvl: i64 = match input.character.level {
        l if l >= 90 => 20,
        l if l >= 84 => 19,
        l if l >= 78 => 18,
        l if l >= 72 => 17,
        l if l >= 66 => 16,
        _ => 15,
    };
    let gem_lvl = input.main_gem_level.unwrap_or(target_gem_lvl);
    let gem_qual = input.main_gem_quality.unwrap_or(20);
    if gem_lvl >= target_gem_lvl && gem_qual >= 20 {
        return;
    }

    let gcp_ex = live_price(input.economy, "gemcutter's prism").unwrap_or(3.0);
    let missing_q = (20 - gem_qual).max(0);
    // PoE 2 Gemcutter's Prisms grant +5% quality per prism.
    let gcps_needed = (missing_q + 4) / 5;
    let q_cost = (gcps_needed as f64) * gcp_ex;
    let lvl_cost = if gem_lvl < target_gem_lvl {
        let uncut_key = format!("uncut skill gem (level {target_gem_lvl})");
        let fallback = if target_gem_lvl >= 20 {
            eff_div * 0.4
        } else if target_gem_lvl == 19 {
            eff_div * 0.1
        } else {
            3.0
        };
        live_price(input.economy, &uncut_key).unwrap_or(fallback)
    } else {
        0.0
    };
    let est_cost = (q_cost + lvl_cost).max(2.0);
    let roi = round2(24.0 / (est_cost / eff_div + 0.15));
    let missing_lvls = (target_gem_lvl - gem_lvl).max(0);
    items.push(UpgradeRoiItem {
        rank: 0,
        category: RoiCategory::Gem,
        title: format!("{gem_name} (Lv {gem_lvl}→{target_gem_lvl}, {gem_qual}%Q)"),
        impact_label: "Guaranteed skill scaling".to_string(),
        est_cost_ex: round1(est_cost),
        roi_score: roi,
        detail: format!(
            "Missing {missing_lvls} gem {} and {missing_q}% quality ({gcps_needed} GCP{}, ~{est_cost:.0} Ex total).",
            if missing_lvls == 1 { "level" } else { "levels" },
            if gcps_needed == 1 { "" } else { "s" },
        ),
        trade_url: None,
    });
}

fn push_weakest_slot_rois(
    input: &BuildDoctorInput<'_>,
    trade_links: &[SlotTradeLink],
    eff_div: f64,
    items: &mut Vec<UpgradeRoiItem>,
) {
    // Lua outputs `SlotLeverage` shares as fractions in `[0.05, 1.0]` (e.g. `0.47` = 47% share).
    let mut slot_rows: Vec<(&str, f64, f64, f64)> = Vec::new();
    for (slot, lev) in input.slot_leverage {
        if slot.contains("Flask") || slot.contains("Charm") || slot.contains("Jewel") {
            continue;
        }
        let dps_pct = (lev.dps_share.max(0.0) * 100.0).min(100.0);
        let ehp_pct = (lev.ehp_share.max(0.0) * 100.0).min(100.0);
        let mh_pct = (lev.max_hit_share.max(0.0) * 100.0).min(100.0);
        let combined = dps_pct + ehp_pct * 0.85 + mh_pct * 0.65;
        slot_rows.push((slot.as_str(), combined, dps_pct, ehp_pct));
    }
    // Sort ascending by current contribution so weakest / easiest-to-upgrade slots appear first
    slot_rows.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(b.0)));

    let mut seen_norm_slot = HashSet::new();
    for (slot, combined, dps_pct, ehp_pct) in slot_rows {
        let lookup_slot = match slot {
            "Ring 2" | "Ring 3" => "Ring 1",
            s if s.starts_with("Weapon 1") => "Weapon 1",
            s if s.starts_with("Weapon 2") => "Weapon 2",
            other => other,
        };
        let Some(link) = trade_links.iter().find(|l| l.slot == lookup_slot) else {
            continue;
        };
        if !seen_norm_slot.insert(slot) {
            continue;
        }
        if seen_norm_slot.len() > 4 {
            break;
        }
        let headroom = (28.0 - combined).clamp(6.0, 26.0);
        let cost = link.budget_ex.max(10.0);
        let roi = round2(headroom / (cost / eff_div + 0.25));
        let cur_name = input
            .equipped_items
            .get(slot)
            .map(|(n, _)| n.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("(empty)");
        let impact_label = if dps_pct <= 5.5 && ehp_pct <= 5.5 {
            format!("Weak slot · {}", link.top_weights_summary)
        } else {
            format!("~{dps_pct:.0}% DPS · ~{ehp_pct:.0}% EHP")
        };
        items.push(UpgradeRoiItem {
            rank: 0,
            category: RoiCategory::Slot,
            title: format!("Upgrade {slot}"),
            impact_label,
            est_cost_ex: round1(cost),
            roi_score: roi,
            detail: format!(
                "Replacing {cur_name} · Target weights: {}",
                link.top_weights_summary
            ),
            trade_url: Some(link.trade_url.clone()),
        });
    }

    // Fallback: if slot_leverage wasn't populated yet, include top 2 trade link slots
    if !items.iter().any(|i| i.category == RoiCategory::Slot) {
        for link in trade_links.iter().take(2) {
            let cost = link.budget_ex.max(10.0);
            let roi = round2(15.0 / (cost / eff_div + 0.25));
            items.push(UpgradeRoiItem {
                rank: 0,
                category: RoiCategory::Slot,
                title: format!("Upgrade {}", link.slot),
                impact_label: "Weighted-sum Trade2 search ready".to_string(),
                est_cost_ex: round1(cost),
                roi_score: roi,
                detail: format!("Target weights: {}", link.top_weights_summary),
                trade_url: Some(link.trade_url.clone()),
            });
        }
    }
}

fn build_upgrade_roi(
    input: &BuildDoctorInput<'_>,
    findings: &[DoctorFinding],
    anoint_options: &[AnointOption],
    trade_links: &[SlotTradeLink],
    div_rate: f64,
) -> Vec<UpgradeRoiItem> {
    let mut items: Vec<UpgradeRoiItem> = Vec::new();
    let eff_div = div_rate.max(1.0);

    push_top_finding_roi(findings, eff_div, &mut items);
    push_top_anoint_roi(input, anoint_options, eff_div, &mut items);
    push_main_gem_roi(input, eff_div, &mut items);
    push_weakest_slot_rois(input, trade_links, eff_div, &mut items);

    items.sort_by(|a, b| {
        b.roi_score
            .total_cmp(&a.roi_score)
            .then_with(|| a.est_cost_ex.total_cmp(&b.est_cost_ex))
    });
    for (i, item) in items.iter_mut().enumerate() {
        item.rank = i + 1;
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;
    use poe2_core::craft_pool::CraftPoolExport;
    use poe2_price::economy::ExchangeItemEntry;

    fn mk_economy() -> EconomySnapshot {
        let mut e = EconomySnapshot {
            league: "Conquerors of Wraeclast".into(),
            divine_ex_rate: 120.0,
            chaos_ex_rate: 3.0,
            ..Default::default()
        };
        for (name, price) in [
            ("Diluted Liquid Ire", 0.4),
            ("Diluted Liquid Guilt", 1.0),
            ("Diluted Liquid Greed", 2.0),
            ("Liquid Paranoia", 8.0),
            ("Liquid Despair", 75.0),
            ("Concentrated Liquid Isolation", 2200.0),
            ("Glacial Rune", 1.2),
            ("Soul Core of Tacati", 85.0),
            ("Gemcutter's Prism", 3.0),
        ] {
            e.exchange_items.insert(
                name.to_ascii_lowercase(),
                ExchangeItemEntry {
                    name: name.into(),
                    price_ex: price,
                    trend_7d_pct: None,
                    volume: 100.0,
                    category: "Delirium".into(),
                    image_url: None,
                },
            );
        }
        e
    }

    fn mk_anoint_pool() -> CraftPool {
        let export = CraftPoolExport {
            liquid_emotions: vec![
                CraftLiquidEmotion {
                    name: "Icebreaker".into(),
                    notable: "Icebreaker".into(),
                    recipe: vec![
                        "Diluted Liquid Greed".into(),
                        "Diluted Liquid Guilt".into(),
                        "Liquid Paranoia".into(),
                    ],
                    stats: vec![
                        "Gain Freeze Threshold equal to 100% of your Maximum Energy Shield".into(),
                        "Add 50% of maximum Energy Shield to your Ailment Threshold".into(),
                    ],
                    kind: "anoint".into(),
                    ..Default::default()
                },
                CraftLiquidEmotion {
                    name: "Already Pathed Notable".into(),
                    notable: "Already Pathed Notable".into(),
                    recipe: vec![
                        "Diluted Liquid Ire".into(),
                        "Diluted Liquid Ire".into(),
                        "Diluted Liquid Ire".into(),
                    ],
                    stats: vec![
                        "50% increased Energy Shield".into(),
                        "40% increased Critical Damage Bonus".into(),
                    ],
                    kind: "anoint".into(),
                    ..Default::default()
                },
                CraftLiquidEmotion {
                    name: "Budget Crit".into(),
                    notable: "Budget Crit".into(),
                    recipe: vec![
                        "Diluted Liquid Ire".into(),
                        "Diluted Liquid Guilt".into(),
                        "Diluted Liquid Greed".into(),
                    ],
                    stats: vec![
                        "35% increased Critical Hit Chance".into(),
                        "25% increased Critical Damage Bonus".into(),
                    ],
                    kind: "anoint".into(),
                    ..Default::default()
                },
                CraftLiquidEmotion {
                    name: "Hyper Expensive Crit".into(),
                    notable: "Hyper Expensive Crit".into(),
                    recipe: vec![
                        "Concentrated Liquid Isolation".into(),
                        "Concentrated Liquid Isolation".into(),
                        "Concentrated Liquid Isolation".into(),
                    ],
                    stats: vec!["35% increased Critical Hit Chance".into()],
                    kind: "anoint".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        CraftPool::from_export(export)
    }

    #[test]
    fn detects_ci_stun_freeze_trap_and_skips_chaos_res_warning() {
        let mut bs = HashMap::new();
        bs.insert("Life".into(), 1.0);
        bs.insert("EnergyShield".into(), 6500.0);
        bs.insert("StunThreshold".into(), 1.0);
        bs.insert("AilmentThreshold".into(), 1.0);
        bs.insert("FireResist".into(), 75.0);
        bs.insert("ColdResist".into(), 75.0);
        bs.insert("LightningResist".into(), 75.0);
        bs.insert("ChaosResist".into(), 100.0);
        bs.insert("Spirit".into(), 100.0);
        bs.insert("SpiritUnreserved".into(), 10.0);

        let ch = CharacterInfo {
            level: 88,
            class_name: "Witch".into(),
            ascend_class_name: Some("Stormweaver".into()),
            ..Default::default()
        };
        let pool = mk_anoint_pool();
        let econ = mk_economy();
        let alloc = HashSet::from(["already pathed notable".to_string()]);
        let arch = BuildDetectionInput {
            allocated_keystones: vec!["Chaos Inoculation".into()],
            ..Default::default()
        };
        let rep = build_doctor_report(&BuildDoctorInput {
            build_name: "CI Spark",
            character: &ch,
            base_stats: &bs,
            sensitivities: &[StatSensitivity {
                key: "es".into(),
                ehp_pct: 6.0,
                ..Default::default()
            }],
            slot_leverage: &HashMap::new(),
            equipped_items: &HashMap::new(),
            equipped_item_subtypes: None,
            allocated_node_count: 112,
            passive_points_used: Some(112),
            allocated_notable_names: &alloc,
            equipped_amulet_anoint: None,
            archetype_input: &arch,
            main_gem_name: Some("Spark"),
            main_gem_level: Some(20),
            main_gem_quality: Some(20),
            economy: Some(&econ),
            craft_pool: Some(&pool),
            league: "Conquerors of Wraeclast",
        });

        // Must flag CI Stun/Freeze Trap critically and mark Chaos Immune as good
        assert!(
            rep.findings
                .iter()
                .any(|f| f.category == DoctorCategory::StunFreeze
                    && f.severity == DoctorSeverity::Critical),
            "CI build with 1 StunThreshold must trigger critical stun_freeze finding: {:?}",
            rep.findings
        );
        assert!(
            rep.findings
                .iter()
                .any(|f| f.category == DoctorCategory::Resists
                    && f.severity == DoctorSeverity::Good
                    && f.title.contains("Chaos Immune")),
            "CI build must not warn on Chaos Res"
        );
        // Must exclude already-allocated notable and rank Icebreaker #1 with exact 11.0 Ex recipe cost
        assert!(
            !rep.anoint_options
                .iter()
                .any(|a| a.notable == "Already Pathed Notable")
        );
        assert_eq!(rep.anoint_options[0].notable, "Icebreaker");
        assert_eq!(rep.anoint_options[0].cost_ex, 11.0);
    }

    #[test]
    fn flags_uncapped_ele_chaos_campaign_spirit_and_orders_upgrade_roi() {
        let mut bs = HashMap::new();
        bs.insert("Life".into(), 2600.0);
        bs.insert("EnergyShield".into(), 100.0);
        bs.insert("FireResist".into(), 75.0);
        bs.insert("ColdResist".into(), 57.0); // uncapped!
        bs.insert("LightningResist".into(), 75.0);
        bs.insert("ChaosResist".into(), -15.0); // negative Chaos Res!
        bs.insert("Spirit".into(), 60.0); // < 100 base on Lv 80 -> missed campaign boss!
        bs.insert("SpiritUnreserved".into(), 35.0); // >= 30 unused Spirit!
        bs.insert("PhysicalMaximumHitTaken".into(), 2800.0); // < 3500 at Lv 80!
        bs.insert("FireMaximumHitTaken".into(), 9000.0);
        bs.insert("ColdMaximumHitTaken".into(), 5000.0);
        bs.insert("LightningMaximumHitTaken".into(), 9000.0);
        bs.insert("HitChance".into(), 84.0); // < 90%

        let ch = CharacterInfo {
            level: 80,
            class_name: "Warrior".into(),
            ascend_class_name: Some("Titan".into()),
            ..Default::default()
        };
        let sens = vec![
            StatSensitivity {
                key: "crit".into(),
                dps_pct: 8.0,
                ..Default::default()
            },
            StatSensitivity {
                key: "crit_dmg".into(),
                dps_pct: 9.0,
                ..Default::default()
            },
            StatSensitivity {
                key: "life".into(),
                ehp_pct: 5.0,
                ..Default::default()
            },
        ];
        let mut lev = HashMap::new();
        lev.insert(
            "Ring 1".into(),
            SlotLeverage {
                dps_share: 0.05,
                ehp_share: 0.05,
                max_hit_share: 0.05,
                sustain_share: 0.05,
            },
        );
        lev.insert(
            "Weapon 1".into(),
            SlotLeverage {
                dps_share: 0.58,
                ehp_share: 0.05,
                max_hit_share: 0.05,
                sustain_share: 0.05,
            },
        );
        let mut equipped = HashMap::new();
        equipped.insert(
            "Weapon 1".into(),
            ("Doom Maul".into(), "Two Hand Mace".into()),
        );
        equipped.insert("Ring 1".into(), ("Iron Band".into(), "Ring".into()));

        let econ = mk_economy();
        let pool = mk_anoint_pool();
        let alloc = HashSet::from(["already pathed notable".to_string()]);
        let arch = BuildDetectionInput::default();

        let rep = build_doctor_report(&BuildDoctorInput {
            build_name: "Titan Slam",
            character: &ch,
            base_stats: &bs,
            sensitivities: &sens,
            slot_leverage: &lev,
            equipped_items: &equipped,
            equipped_item_subtypes: None,
            allocated_node_count: 88, // expected ~103 -> missed passives
            passive_points_used: Some(88),
            allocated_notable_names: &alloc,
            equipped_amulet_anoint: None,
            archetype_input: &arch,
            main_gem_name: Some("Earthshatter"),
            main_gem_level: Some(18),
            main_gem_quality: Some(10),
            economy: Some(&econ),
            craft_pool: Some(&pool),
            league: "Conquerors of Wraeclast",
        });

        assert!(
            rep.findings
                .iter()
                .any(|f| f.category == DoctorCategory::Resists
                    && f.severity == DoctorSeverity::Critical
                    && f.title.contains("Cold 57%"))
        );
        assert!(
            rep.findings
                .iter()
                .any(|f| f.category == DoctorCategory::Resists
                    && f.severity == DoctorSeverity::Critical
                    && f.title.contains("Negative Chaos"))
        );
        assert!(
            rep.findings
                .iter()
                .any(|f| f.category == DoctorCategory::Campaign
                    && f.title.contains("Missed Spirit?"))
        );
        assert!(rep.findings.iter().any(
            |f| f.category == DoctorCategory::Campaign && f.title.contains("Missed Passives?")
        ));
        assert!(
            rep.findings
                .iter()
                .any(|f| f.category == DoctorCategory::Spirit && f.title.contains("Unused Spirit"))
        );
        assert!(
            rep.findings
                .iter()
                .any(|f| f.category == DoctorCategory::Defense
                    && f.title.contains("Physical Max Hit"))
        );
        assert!(
            rep.findings
                .iter()
                .any(|f| f.category == DoctorCategory::Sockets && f.title.contains("Hit Chance"))
        );

        // Live-priced anoint ranking: Budget Crit (3.4 Ex) must outrank Hyper Expensive Crit (6600 Ex)
        assert_eq!(rep.anoint_options[0].notable, "Budget Crit");
        assert_eq!(rep.anoint_options[0].cost_ex, 3.4);

        // Upgrade ROI must be strictly descending by roi_score with 1-based rank, include rune fix, anoint, gem, and Ring 1 Trade2 URL
        assert!(rep.upgrade_roi.len() >= 4);
        for w in rep.upgrade_roi.windows(2) {
            assert!(w[0].roi_score >= w[1].roi_score);
        }
        assert_eq!(rep.upgrade_roi[0].rank, 1);
        assert!(
            rep.upgrade_roi
                .iter()
                .any(|u| u.category == RoiCategory::Rune)
        );
        assert!(
            rep.upgrade_roi
                .iter()
                .any(|u| u.category == RoiCategory::Anoint)
        );
        assert!(
            rep.upgrade_roi
                .iter()
                .any(|u| u.category == RoiCategory::Gem)
        );
        let ring_roi = rep
            .upgrade_roi
            .iter()
            .find(|u| u.category == RoiCategory::Slot && u.title.contains("Ring 1"))
            .expect("weakest slot Ring 1 must be in Upgrade ROI");
        assert!(
            ring_roi
                .trade_url
                .as_deref()
                .is_some_and(|u| u.contains("trade2/search/poe2/"))
        );
        // Weapon 2 omitted for 2H Mace with empty offhand
        assert!(
            !rep.weighted_trade_links
                .iter()
                .any(|l| l.slot == "Weapon 2")
        );
    }

    #[test]
    fn flags_low_ele_overcap_and_mana_sustain_deficit_and_healthy_build_emits_good_checks() {
        let mut bs = HashMap::new();
        bs.insert("Life".into(), 3200.0);
        bs.insert("EnergyShield".into(), 400.0);
        bs.insert("FireResist".into(), 75.0);
        bs.insert("FireResistOverCap".into(), 5.0); // < 15% overcap!
        bs.insert("ColdResist".into(), 75.0);
        bs.insert("ColdResistOverCap".into(), 22.0);
        bs.insert("LightningResist".into(), 75.0);
        bs.insert("LightningResistOverCap".into(), 20.0);
        bs.insert("ChaosResist".into(), 50.0);
        bs.insert("Spirit".into(), 100.0);
        bs.insert("SpiritUnreserved".into(), 10.0);
        bs.insert("PhysicalMaximumHitTaken".into(), 6000.0);
        bs.insert("FireMaximumHitTaken".into(), 12000.0);
        bs.insert("ColdMaximumHitTaken".into(), 12000.0);
        bs.insert("LightningMaximumHitTaken".into(), 12000.0);
        bs.insert("HitChance".into(), 98.0);
        bs.insert("Mana".into(), 500.0);
        bs.insert("ManaPerSecondCost".into(), 220.0);
        bs.insert("ManaRegenRecovery".into(), 35.0);

        let ch = CharacterInfo {
            level: 85,
            class_name: "Ranger".into(),
            ascend_class_name: Some("Deadeye".into()),
            ..Default::default()
        };
        let alloc = HashSet::new();
        let arch = BuildDetectionInput::default();
        let rep = build_doctor_report(&BuildDoctorInput {
            build_name: "Lightning Arrow",
            character: &ch,
            base_stats: &bs,
            sensitivities: &[],
            slot_leverage: &HashMap::new(),
            equipped_items: &HashMap::new(),
            equipped_item_subtypes: None,
            allocated_node_count: 108,
            passive_points_used: Some(108),
            allocated_notable_names: &alloc,
            equipped_amulet_anoint: None,
            archetype_input: &arch,
            main_gem_name: Some("Lightning Arrow"),
            main_gem_level: Some(20),
            main_gem_quality: Some(20),
            economy: None,
            craft_pool: None,
            league: "Standard",
        });

        assert!(
            rep.findings
                .iter()
                .any(|f| f.category == DoctorCategory::Resists
                    && f.severity == DoctorSeverity::Warn
                    && f.title.contains("Overcap"))
        );
        assert!(
            rep.findings
                .iter()
                .any(|f| f.category == DoctorCategory::Sockets
                    && f.severity == DoctorSeverity::Warn
                    && f.title.contains("Mana Sustain"))
        );
        assert!(rep.findings.iter().any(|f| f.severity == DoctorSeverity::Good && f.title.contains("Chaos Resistance")));
        assert!(
            rep.findings
                .iter()
                .any(|f| f.severity == DoctorSeverity::Good
                    && f.title.contains("Spirit Efficiently"))
        );
        assert!(
            rep.findings
                .iter()
                .any(|f| f.severity == DoctorSeverity::Good && f.title.contains("Accuracy Solid"))
        );
        assert!(
            rep.findings
                .iter()
                .any(|f| f.severity == DoctorSeverity::Good
                    && f.title.contains("Balanced Endgame Max Hits")),
            "Healthy 6000 Phys / 12000 Ele build must emit Balanced Endgame Max Hits, got: {:?}",
            rep.findings
        );
    }

    #[test]
    fn equipped_anoint_exempts_es_trap_excludes_current_and_scales_down_roi() {
        let mut bs = HashMap::new();
        bs.insert("Life".into(), 1.0);
        bs.insert("EnergyShield".into(), 6500.0);
        bs.insert("StunThreshold".into(), 1.0);
        bs.insert("AilmentThreshold".into(), 1.0);
        bs.insert("FireResist".into(), 75.0);
        bs.insert("ColdResist".into(), 75.0);
        bs.insert("LightningResist".into(), 75.0);
        bs.insert("ChaosResist".into(), 100.0);

        let ch = CharacterInfo {
            level: 88,
            class_name: "Witch".into(),
            ..Default::default()
        };
        let pool = mk_anoint_pool();
        let econ = mk_economy();
        let alloc = HashSet::new();
        let arch = BuildDetectionInput {
            allocated_keystones: vec!["Chaos Inoculation".into()],
            ..Default::default()
        };
        let sens = vec![
            StatSensitivity {
                key: "es".into(),
                ehp_pct: 6.0,
                ..Default::default()
            },
            StatSensitivity {
                key: "crit".into(),
                dps_pct: 8.0,
                ..Default::default()
            },
        ];

        let rep_unanointed = build_doctor_report(&BuildDoctorInput {
            build_name: "CI Spark",
            character: &ch,
            base_stats: &bs,
            sensitivities: &sens,
            slot_leverage: &HashMap::new(),
            equipped_items: &HashMap::new(),
            equipped_item_subtypes: None,
            allocated_node_count: 112,
            passive_points_used: Some(112),
            allocated_notable_names: &alloc,
            equipped_amulet_anoint: None,
            archetype_input: &arch,
            main_gem_name: Some("Spark"),
            main_gem_level: Some(20),
            main_gem_quality: Some(20),
            economy: Some(&econ),
            craft_pool: Some(&pool),
            league: "Standard",
        });

        let rep_anointed = build_doctor_report(&BuildDoctorInput {
            build_name: "CI Spark",
            character: &ch,
            base_stats: &bs,
            sensitivities: &sens,
            slot_leverage: &HashMap::new(),
            equipped_items: &HashMap::new(),
            equipped_item_subtypes: None,
            allocated_node_count: 112,
            passive_points_used: Some(112),
            allocated_notable_names: &alloc,
            equipped_amulet_anoint: Some("Icebreaker"),
            archetype_input: &arch,
            main_gem_name: Some("Spark"),
            main_gem_level: Some(20),
            main_gem_quality: Some(20),
            economy: Some(&econ),
            craft_pool: Some(&pool),
            league: "Standard",
        });

        // Icebreaker equipped exempts CI Stun & Freeze trap and excludes Icebreaker from suggestions
        assert!(
            !rep_anointed
                .findings
                .iter()
                .any(|f| f.category == DoctorCategory::StunFreeze
                    && f.severity == DoctorSeverity::Critical)
        );
        assert!(
            !rep_anointed
                .anoint_options
                .iter()
                .any(|a| a.notable == "Icebreaker")
        );
        // ROI for swapping an already-equipped anoint must be significantly lower than un-anointed
        let roi_un = rep_unanointed
            .upgrade_roi
            .iter()
            .find(|u| u.category == RoiCategory::Anoint)
            .unwrap()
            .roi_score;
        let roi_an = rep_anointed
            .upgrade_roi
            .iter()
            .find(|u| u.category == RoiCategory::Anoint)
            .unwrap()
            .roi_score;
        assert!(
            roi_an < roi_un * 0.6,
            "already-anointed ROI ({roi_an}) must be scaled down vs un-anointed ({roi_un})"
        );
    }

    #[test]
    fn checks_gate_spell_hit_chance_blood_magic_level_tiers_overcap_count_and_talisman() {
        // 1. Spell build with HitChance < 90% must NOT trigger Attack Hit Chance warning,
        //    and Blood Magic / EnergyShieldProtectsMana must NOT trigger Mana Sustain warning.
        let mut bs = HashMap::new();
        bs.insert("Life".into(), 3000.0);
        bs.insert("EnergyShield".into(), 8000.0);
        bs.insert("StunThreshold".into(), 900.0); // present, < 0.35*8000 -> warn, NOT critical (AilmentThreshold absent!)
        bs.insert("FireResist".into(), 75.0);
        bs.insert("FireResistOverCap".into(), 0.0); // needs 15% -> 2× Desert Rune (not hardcoded 1×!)
        bs.insert("ColdResist".into(), 75.0);
        bs.insert("ColdResistOverCap".into(), 20.0);
        bs.insert("LightningResist".into(), 75.0);
        bs.insert("LightningResistOverCap".into(), 20.0);
        bs.insert("Spirit".into(), 60.0);
        bs.insert("HitChance".into(), 72.0);
        bs.insert("Mana".into(), 400.0);
        bs.insert("ManaCost".into(), 120.0);
        bs.insert("Speed".into(), 3.0);

        let ch_lv50 = CharacterInfo {
            level: 50,
            class_name: "Witch".into(),
            ..Default::default()
        };
        let mut arch_spell = BuildDetectionInput::default();
        arch_spell.live_skills.push(crate::archetypes::LiveSkill {
            name: "Spark".into(),
            is_main: true,
            skill_types: vec!["Spell".into(), "Projectile".into()],
            ..Default::default()
        });
        arch_spell.allocated_keystones.push("Blood Magic".into());

        let mut equipped = HashMap::new();
        equipped.insert(
            "Weapon 1".into(),
            ("Feral Talisman".into(), "Talisman".into()),
        );
        let alloc = HashSet::new();

        let rep50 = build_doctor_report(&BuildDoctorInput {
            build_name: "Spark",
            character: &ch_lv50,
            base_stats: &bs,
            sensitivities: &[],
            slot_leverage: &HashMap::new(),
            equipped_items: &equipped,
            equipped_item_subtypes: None,
            allocated_node_count: 65,
            passive_points_used: Some(61),
            allocated_notable_names: &alloc,
            equipped_amulet_anoint: None,
            archetype_input: &arch_spell,
            main_gem_name: Some("Spark"),
            main_gem_level: Some(15),
            main_gem_quality: Some(0),
            economy: None,
            craft_pool: None,
            league: "Standard",
        });
        // Lv 50 with 60 Spirit must NOT trigger Campaign Spirit warning (tier is 60 for Lv 45..64)
        assert!(
            !rep50
                .findings
                .iter()
                .any(|f| f.title.contains("Missed Spirit?"))
        );
        // Absent AilmentThreshold must NOT escalate non-CI StunThreshold=900 to critical
        let stun_f = rep50
            .findings
            .iter()
            .find(|f| f.category == DoctorCategory::StunFreeze)
            .unwrap();
        assert_eq!(stun_f.severity, DoctorSeverity::Warn);
        // Pure spell build skips HitChance check; Blood Magic skips Mana Sustain check
        assert!(
            !rep50
                .findings
                .iter()
                .any(|f| f.title.contains("Hit Chance"))
        );
        assert!(
            !rep50
                .findings
                .iter()
                .any(|f| f.title.contains("Mana Sustain"))
        );
        // 2H Talisman omits Weapon 2 link
        assert!(
            !rep50
                .weighted_trade_links
                .iter()
                .any(|l| l.slot == "Weapon 2")
        );

        // At Lv 80, 0% overcap needs 15% -> 2× Desert Rune (NOT hardcoded 1×!)
        let ch_lv80 = CharacterInfo {
            level: 80,
            class_name: "Witch".into(),
            ..Default::default()
        };
        let rep80 = build_doctor_report(&BuildDoctorInput {
            build_name: "Spark",
            character: &ch_lv80,
            base_stats: &bs,
            sensitivities: &[],
            slot_leverage: &HashMap::new(),
            equipped_items: &equipped,
            equipped_item_subtypes: None,
            allocated_node_count: 110,
            passive_points_used: Some(90), // true points < ~103 -> catches missed campaign passives!
            allocated_notable_names: &alloc,
            equipped_amulet_anoint: None,
            archetype_input: &arch_spell,
            main_gem_name: Some("Spark"),
            main_gem_level: Some(20),
            main_gem_quality: Some(20),
            economy: None,
            craft_pool: None,
            league: "Standard",
        });
        let oc_f = rep80
            .findings
            .iter()
            .find(|f| f.title.contains("Overcap"))
            .unwrap();
        assert!(
            oc_f.cheapest_fix
                .as_deref()
                .unwrap_or("")
                .starts_with("2× Desert Rune"),
            "0% overcap needs 15% -> 2× Desert Rune, got {:?}",
            oc_f.cheapest_fix
        );
        assert!(
            rep80
                .findings
                .iter()
                .any(|f| f.title.contains("Missed Passives? (90/"))
        );

        // Ancient Liquid Emotion does not collide with Isolation's 2200 Ex fallback
        assert_eq!(price_liquid_emotion("Ancient Liquid Isolation", None), 5.0);
        assert!(price_liquid_emotion("Concentrated Liquid Isolation", None) > 1000.0);

        // score_anoint_notable: independent Life/ES/Armour/Evasion, beneficial reductions, no DoT false match on "duration on you", matches "energy shield instead of life"
        let sens = [
            StatSensitivity {
                key: "es".into(),
                ehp_pct: 6.0,
                ..Default::default()
            },
            StatSensitivity {
                key: "armour".into(),
                ehp_pct: 5.0,
                ..Default::default()
            },
            StatSensitivity {
                key: "dot_dmg".into(),
                dps_pct: 8.0,
                ..Default::default()
            },
        ];
        let sens_map: HashMap<&str, &StatSensitivity> =
            sens.iter().map(|s| (s.key.as_str(), s)).collect();
        let hybrid_emo = CraftLiquidEmotion {
            name: "Hybrid".into(),
            notable: "Hybrid".into(),
            stats: vec![
                "30% increased Armour and Energy Shield".into(),
                "30% reduced Ignite Duration on you".into(),
                "Stun Threshold is based on 60% of your Energy Shield instead of Life".into(),
            ],
            ..Default::default()
        };
        let (score, tags) = score_anoint_notable(&hybrid_emo, &sens_map, &bs, true, true);
        assert!(
            score > 50.0,
            "expected high score with ES instead of Life + Armour/ES, got {score}"
        );
        assert!(tags.contains(&"ES Threshold"));
        assert!(
            !tags.contains(&"DoT"),
            "reduced Ignite Duration on you must never score as offensive DoT"
        );
    }

    #[test]
    fn slot_leverage_fraction_scaling_weapon_set_swap_ring3_and_stun_freeze_avoid() {
        // 1. SlotLeverage fractions [0.05, 1.0] scale to 5..100%, differentiating weak Ring 3
        //    vs carry Weapon 1 Swap, resolving Weapon Set II Quarterstaff & skipping bogus Weapon 2.
        let mut bs = HashMap::new();
        bs.insert("Life".into(), 1.0);
        bs.insert("EnergyShield".into(), 7000.0);
        bs.insert("StunThreshold".into(), 1.0);
        bs.insert("AilmentThreshold".into(), 1.0);
        bs.insert("StunAvoidChance".into(), 100.0);
        bs.insert("FreezeAvoidChance".into(), 100.0);
        bs.insert("FireResist".into(), 75.0);
        bs.insert("ColdResist".into(), 75.0);
        bs.insert("LightningResist".into(), 75.0);
        bs.insert("ChaosResist".into(), 100.0);

        let ch = CharacterInfo {
            level: 88,
            class_name: "Monk".into(),
            ascend_class_name: Some("Invoker".into()),
            ..Default::default()
        };
        let mut equipped = HashMap::new();
        equipped.insert(
            "Weapon 1 Swap".into(),
            ("Storm Pillar".into(), "Staff".into()),
        );
        equipped.insert("Ring 3".into(), ("Weak Band".into(), "Ring".into()));
        let mut subtypes = HashMap::new();
        subtypes.insert("Weapon 1 Swap".into(), "Warstaff".into());

        let mut lev = HashMap::new();
        lev.insert(
            "Weapon 1 Swap".into(),
            SlotLeverage {
                dps_share: 0.62,
                ehp_share: 0.05,
                max_hit_share: 0.05,
                sustain_share: 0.05,
            },
        );
        lev.insert(
            "Ring 3".into(),
            SlotLeverage {
                dps_share: 0.05,
                ehp_share: 0.05,
                max_hit_share: 0.05,
                sustain_share: 0.05,
            },
        );
        let sens = vec![
            StatSensitivity {
                key: "es".into(),
                ehp_pct: 6.0,
                ..Default::default()
            },
            StatSensitivity {
                key: "phys_dmg".into(),
                dps_pct: 8.0,
                ..Default::default()
            },
        ];
        let arch = BuildDetectionInput {
            allocated_keystones: vec!["Chaos Inoculation".into()],
            ..Default::default()
        };
        let alloc = HashSet::new();

        let rep = build_doctor_report(&BuildDoctorInput {
            build_name: "CI Quarterstaff",
            character: &ch,
            base_stats: &bs,
            sensitivities: &sens,
            slot_leverage: &lev,
            equipped_items: &equipped,
            equipped_item_subtypes: Some(&subtypes),
            allocated_node_count: 110,
            passive_points_used: Some(110),
            allocated_notable_names: &alloc,
            equipped_amulet_anoint: None,
            archetype_input: &arch,
            main_gem_name: Some("Ice Strike"),
            main_gem_level: Some(20),
            main_gem_quality: Some(20),
            economy: None,
            craft_pool: None,
            league: "Standard",
        });

        // StunAvoidChance=100 & FreezeAvoidChance=100 must exempt CI Stun/Freeze trap!
        assert!(
            !rep.findings
                .iter()
                .any(|f| f.category == DoctorCategory::StunFreeze
                    && f.severity == DoctorSeverity::Critical),
            "100% StunAvoidChance + FreezeAvoidChance must exempt CI Stun/Freeze trap: {:?}",
            rep.findings
        );
        // Weapon 1 Swap Quarterstaff resolves to Quarterstaff / weapon.warstaff and skips Weapon 2
        let wep1_link = rep
            .weighted_trade_links
            .iter()
            .find(|l| l.slot == "Weapon 1")
            .expect("Weapon 1 link present");
        assert!(
            wep1_link.label.contains("Quarterstaff"),
            "got label: {}",
            wep1_link.label
        );
        assert!(
            wep1_link.trade_url.contains("weapon.warstaff"),
            "Weapon 1 Swap Staff+Warstaff must route to weapon.warstaff"
        );
        assert!(
            !rep.weighted_trade_links
                .iter()
                .any(|l| l.slot == "Weapon 2"),
            "2H Weapon 1 Swap with empty Weapon 2 Swap must omit bogus Weapon 2 link"
        );
        // Both Ring 3 and Weapon 1 Swap appear in Upgrade ROI (not dropped!), with Ring 3 outranking Weapon 1 Swap
        let ring3_roi = rep
            .upgrade_roi
            .iter()
            .find(|u| u.category == RoiCategory::Slot && u.title == "Upgrade Ring 3")
            .expect("Ring 3 must appear in Upgrade ROI");
        let wep_roi = rep
            .upgrade_roi
            .iter()
            .find(|u| u.category == RoiCategory::Slot && u.title == "Upgrade Weapon 1 Swap")
            .expect("Weapon 1 Swap must appear in Upgrade ROI");
        assert!(
            ring3_roi.roi_score > wep_roi.roi_score,
            "weak 5%-share Ring 3 ({}) must have higher ROI than 62%-share Weapon 1 Swap ({})",
            ring3_roi.roi_score,
            wep_roi.roi_score
        );
        assert!(
            ring3_roi.impact_label.starts_with("Weak slot · "),
            "weak floor slot should show clean target label, got: {}",
            ring3_roi.impact_label
        );
        assert_eq!(
            wep_roi.impact_label, "~62% DPS · ~5% EHP",
            "strong slot must format real percentage shares (not 0.6%)"
        );
    }

    #[test]
    fn r08_anoint_filtering_independent_es_traps_crossbow_bow_gcp_and_cooldown_mana() {
        // R08-04 (P1): Anoint optimizer rejects non-player actors, non-max-life mods, negative/pen res,
        // and inverts movement speed penalty & hits-against-you reduced critical!
        let mut bs = HashMap::new();
        bs.insert("Life".into(), 2600.0);
        bs.insert("FireResist".into(), 50.0); // uncapped so res would score if not rejected!
        bs.insert("ColdResist".into(), 50.0);
        bs.insert("LightningResist".into(), 50.0);
        bs.insert("ChaosResist".into(), 0.0);
        let sens = [
            StatSensitivity {
                key: "life".into(),
                ehp_pct: 8.0,
                ..Default::default()
            },
            StatSensitivity {
                key: "crit_dmg".into(),
                dps_pct: 10.0,
                ..Default::default()
            },
            StatSensitivity {
                key: "ele_dmg".into(),
                dps_pct: 8.0,
                ..Default::default()
            },
        ];
        let sens_map: HashMap<&str, &StatSensitivity> =
            sens.iter().map(|s| (s.key.as_str(), s)).collect();

        let mk = |stats: &[&str]| CraftLiquidEmotion {
            name: "Test".into(),
            notable: "Test".into(),
            stats: stats.iter().map(|s| (*s).to_string()).collect(),
            ..Default::default()
        };

        // Non-player actors -> 0 score
        assert_eq!(
            score_anoint_notable(
                &mk(&["Companions have 20% increased Movement Speed"]),
                &sens_map,
                &bs,
                false,
                false
            )
            .0,
            0.0
        );
        assert_eq!(
            score_anoint_notable(
                &mk(&["Shades have 25% increased maximum Life"]),
                &sens_map,
                &bs,
                false,
                false
            )
            .0,
            0.0
        );
        assert_eq!(
            score_anoint_notable(
                &mk(&["Totems Regenerate 2% of maximum Life per second"]),
                &sens_map,
                &bs,
                false,
                false
            )
            .0,
            0.0
        );
        assert_eq!(
            score_anoint_notable(
                &mk(&["Banners also grant +25% to all Elemental Resistances for affected targets"]),
                &sens_map,
                &bs,
                false,
                false
            )
            .0,
            0.0
        );
        assert_eq!(
            score_anoint_notable(
                &mk(&["Enemies Frozen by you have -8% to Cold Resistance"]),
                &sens_map,
                &bs,
                false,
                false
            )
            .0,
            0.0
        );
        // Non-max-life mods (recover/explode) -> 0 score
        assert_eq!(
            score_anoint_notable(
                &mk(&["Recover 3% of maximum Life on Kill"]),
                &sens_map,
                &bs,
                false,
                false
            )
            .0,
            0.0
        );
        // Penetrate / negative res -> 0 score
        assert_eq!(
            score_anoint_notable(
                &mk(&["Damage Penetrates 15% Fire Resistance"]),
                &sens_map,
                &bs,
                false,
                false
            )
            .0,
            0.0
        );
        assert_eq!(
            score_anoint_notable(
                &mk(&["-10% to all Elemental Resistances"]),
                &sens_map,
                &bs,
                false,
                false
            )
            .0,
            0.0
        );
        // Inverted movement speed penalty: increased penalty is bad (0), reduced penalty is positive!
        assert_eq!(
            score_anoint_notable(
                &mk(&["5% increased Movement Speed Penalty from using Skills while moving"]),
                &sens_map,
                &bs,
                false,
                false
            )
            .0,
            0.0
        );
        let (ms_red_score, _) = score_anoint_notable(
            &mk(&["10% reduced Movement Speed Penalty from using Skills while moving"]),
            &sens_map,
            &bs,
            false,
            false,
        );
        assert!(ms_red_score > 0.0);
        // Hits against you reduced critical -> positive Crit DR (NOT offensive Crit Dmg!)
        let (crit_dr_score, crit_dr_tags) = score_anoint_notable(
            &mk(&["Hits against you have 25% reduced Critical Damage Bonus"]),
            &sens_map,
            &bs,
            false,
            false,
        );
        assert!(crit_dr_score > 0.0);
        assert!(crit_dr_tags.contains(&"Crit DR"));
        assert!(!crit_dr_tags.contains(&"Crit Dmg"));

        // R08-09 + R08-10 + R08-11 + R08-12:
        // Crossbow skips Weapon 2; Bow empty offhand routes to Quiver; GCP is 5%/prism;
        // Lv 80 caps gem target at Lv 18; Cooldown > 0.5 suppresses Mana Sustain even w/ ManaPerSecondCost!
        let mut bs2 = HashMap::new();
        bs2.insert("Life".into(), 1.0);
        bs2.insert("EnergyShield".into(), 6500.0);
        bs2.insert("StunThreshold".into(), 1.0);
        bs2.insert("AilmentThreshold".into(), 1.0);
        bs2.insert("Mana".into(), 500.0);
        bs2.insert("ManaPerSecondCost".into(), 250.0);
        bs2.insert("Cooldown".into(), 4.0);
        bs2.insert("HitChance".into(), 75.0);
        let mut eq_xbow = HashMap::new();
        eq_xbow.insert(
            "Weapon 1".into(),
            ("Siege Crossbow".into(), "Crossbow".into()),
        );
        let ch80 = CharacterInfo {
            level: 80,
            class_name: "Witch".into(),
            ..Default::default()
        };
        let alloc_abase = HashSet::from(["abasement".to_string()]);
        let spell_sens = [StatSensitivity {
            key: "spell_dmg".into(),
            dps_pct: 9.0,
            ..Default::default()
        }];
        let arch = BuildDetectionInput {
            allocated_keystones: vec!["Chaos Inoculation".into()],
            ..Default::default()
        };
        let rep = build_doctor_report(&BuildDoctorInput {
            build_name: "Test",
            character: &ch80,
            base_stats: &bs2,
            sensitivities: &spell_sens,
            slot_leverage: &HashMap::new(),
            equipped_items: &eq_xbow,
            equipped_item_subtypes: None,
            allocated_node_count: 100,
            passive_points_used: Some(100),
            allocated_notable_names: &alloc_abase,
            equipped_amulet_anoint: None,
            archetype_input: &arch,
            main_gem_name: Some("Comet"),
            main_gem_level: Some(18),
            main_gem_quality: Some(0),
            economy: None,
            craft_pool: None,
            league: "Standard",
        });
        // Abasement covered Stun, leaving only Freeze/Ailment trap as warn
        let sf = rep
            .findings
            .iter()
            .find(|f| f.category == DoctorCategory::StunFreeze)
            .expect("ailment trap remains");
        assert_eq!(sf.severity, DoctorSeverity::Warn);
        assert!(sf.title.contains("Freeze"));
        // Crossbow omits Weapon 2
        assert!(
            !rep.weighted_trade_links
                .iter()
                .any(|l| l.slot == "Weapon 2")
        );
        // Spell sensitivity fallback suppresses HitChance; Cooldown > 0.5 suppresses Mana Sustain
        assert!(!rep.findings.iter().any(|f| f.title.contains("Hit Chance")));
        assert!(
            !rep.findings
                .iter()
                .any(|f| f.title.contains("Mana Sustain"))
        );
        // Lv 80 target_gem_lvl = 18; 0% -> 20% Q costs 4 GCPs (4 * 3 = 12 Ex), NOT 20 GCPs (60 Ex)!
        let gem_roi = rep
            .upgrade_roi
            .iter()
            .find(|u| u.category == RoiCategory::Gem)
            .expect("gem quality roi");
        assert!(
            gem_roi.title.contains("Lv 18→18") && gem_roi.title.contains("0%Q"),
            "got {}",
            gem_roi.title
        );
        assert_eq!(gem_roi.est_cost_ex, 12.0);

        // Bow with empty offhand routes Weapon 2 to Quiver!
        let mut eq_bow = HashMap::new();
        eq_bow.insert("Weapon 1".into(), ("Dualstring Bow".into(), "Bow".into()));
        let rep_bow = build_doctor_report(&BuildDoctorInput {
            build_name: "Bow",
            character: &ch80,
            base_stats: &HashMap::new(),
            sensitivities: &[],
            slot_leverage: &HashMap::new(),
            equipped_items: &eq_bow,
            equipped_item_subtypes: None,
            allocated_node_count: 100,
            passive_points_used: Some(100),
            allocated_notable_names: &HashSet::new(),
            equipped_amulet_anoint: None,
            archetype_input: &BuildDetectionInput::default(),
            main_gem_name: None,
            main_gem_level: None,
            main_gem_quality: None,
            economy: None,
            craft_pool: None,
            league: "Standard",
        });
        let w2 = rep_bow
            .weighted_trade_links
            .iter()
            .find(|l| l.slot == "Weapon 2")
            .expect("Bow must include Weapon 2 Quiver link");
        assert!(w2.label.contains("Quiver"), "got {}", w2.label);
        assert!(w2.trade_url.contains("armour.quiver"));
    }
}
