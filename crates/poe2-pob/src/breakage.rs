//! Pre-buy / pre-equip build breakage detector & cheapest live-priced auto-fix solver.
//!
//! Pure-Rust (`< 0.1 ms`, zero Lua calls). Detects all 4 real PoE 2 equip breakages:
//! 1. Attribute shortages (`Str`, `Dex`, `Int` falling below build/item requirements).
//! 2. Disabled active skills (`base_dps > 0.0 && new_dps == 0.0`).
//! 3. Spirit deficits (`SpiritUnreserved < 0`).
//! 4. Resistance uncaps (Fire/Cold/Lightning dropping below cap, or non-CI Chaos Res dropping
//!    `>= 15%` from `>= 35%`).
//!
//! Computes 1–3 concrete recovery options priced live via `EconomySnapshot` (with sane offline
//! Exalt fallbacks) and a crisp 1-line summary shared by the native HUD and Firefox Trade2 cards.

use poe2_core::text::round1;
use poe2_core::types::{
    AutoFixOption, BreakageIssue, BreakageKind, BreakageSeverity, BuildBreakageReport, ItemMeta,
    SlotEvaluation, StatDeltas,
};
use poe2_price::economy::EconomySnapshot;
use std::collections::HashMap;

const INF_SENTINEL: f64 = 1e14;
const MAX_ARMOUR_SOCKETS: i64 = 6;

#[inline]
fn finite_stat(map: &HashMap<String, f64>, key: &str) -> Option<f64> {
    map.get(key).copied().filter(|v| v.is_finite())
}

#[inline]
fn pos_stat(map: &HashMap<String, f64>, key: &str) -> Option<f64> {
    finite_stat(map, key).filter(|&v| v > 0.0)
}

#[inline]
fn is_chaos_inoculation(
    base_stats: &HashMap<String, f64>,
    new_stats: &HashMap<String, f64>,
    deltas: &StatDeltas,
) -> bool {
    if finite_stat(base_stats, "ChaosInoculation").is_some_and(|v| v > 0.5)
        || finite_stat(new_stats, "ChaosInoculation").is_some_and(|v| v > 0.5)
        || deltas.old_chaos_max_hit_inf
        || deltas.new_chaos_max_hit_inf
    {
        return true;
    }
    if finite_stat(base_stats, "ChaosMaximumHitTaken").is_some_and(|v| v >= INF_SENTINEL)
        || finite_stat(new_stats, "ChaosMaximumHitTaken").is_some_and(|v| v >= INF_SENTINEL)
    {
        return true;
    }
    let old_life = finite_stat(base_stats, "Life").unwrap_or(deltas.old_life);
    let new_life = finite_stat(new_stats, "Life").unwrap_or(deltas.new_life);
    let old_es = finite_stat(base_stats, "EnergyShield").unwrap_or(deltas.old_es);
    let new_es = finite_stat(new_stats, "EnergyShield").unwrap_or(deltas.new_es);
    let life_ci = (old_life > 0.0 && old_life <= 5.0 && old_es > 100.0)
        || (new_life > 0.0 && new_life <= 5.0 && new_es > 100.0);
    if life_ci {
        return true;
    }
    let old_chaos = finite_stat(base_stats, "ChaosResist").unwrap_or(deltas.old_chaos_res);
    let new_chaos = finite_stat(new_stats, "ChaosResist").unwrap_or(deltas.new_chaos_res);
    old_chaos >= 99.5 && new_chaos >= 99.5
}

#[derive(Debug, Clone, Copy)]
struct SocketableQuote {
    name: &'static str,
    grant: i64,
}

#[inline]
fn live_exchange_price(economy: Option<&EconomySnapshot>, key_lower: &str) -> Option<f64> {
    economy
        .and_then(|e| e.exchange_items.get(key_lower))
        .map(|entry| entry.price_ex)
        .filter(|p| p.is_finite() && *p > 0.0)
}

/// Picks the cheapest PoE 2 socketable Rune / Soul Core to cover `needed` points of a stat.
/// Compares standard vs Greater Rune tiers when live economy prices exist; uses verified
/// standard PoE 2 Rune values and clean Exalt fallbacks when offline.
fn pick_cheapest_socketable(
    needed: i64,
    candidates: &[(&'static str, &'static str, i64, f64, bool)],
    economy: Option<&EconomySnapshot>,
) -> (SocketableQuote, i64, f64) {
    let mut best: Option<(SocketableQuote, i64, f64)> = None;
    for &(display, key_low, grant, fallback_ex, live_only) in candidates {
        let live_price = live_exchange_price(economy, key_low);
        if live_only && live_price.is_none() {
            continue;
        }
        let unit_ex = live_price.unwrap_or(fallback_ex);
        let count = ((needed.max(1) + grant - 1) / grant).max(1);
        let total = unit_ex * (count as f64);
        let quote = SocketableQuote {
            name: display,
            grant,
        };
        let replace = match best {
            None => true,
            Some((_, best_cnt, best_total)) => {
                total < best_total - 0.01
                    || ((total - best_total).abs() <= 0.01 && count < best_cnt)
            }
        };
        if replace {
            best = Some((quote, count, total));
        }
    }
    best.unwrap_or_else(|| {
        let &(display, _, grant, fallback_ex, _) = &candidates[0];
        let count = ((needed.max(1) + grant - 1) / grant).max(1);
        (
            SocketableQuote {
                name: display,
                grant,
            },
            count,
            fallback_ex * (count as f64),
        )
    })
}

pub(crate) fn price_resist_socketable(
    elem: &str,
    needed: i64,
    economy: Option<&EconomySnapshot>,
) -> (&'static str, i64, i64, f64) {
    // (Display name, lowercase economy key, grant per socket, offline fallback Ex, live_only)
    const FIRE_RUNES: &[(&str, &str, i64, f64, bool)] = &[
        ("Desert Rune", "desert rune", 14, 1.0, false),
        ("Greater Desert Rune", "greater desert rune", 18, 1.5, true),
    ];
    const COLD_RUNES: &[(&str, &str, i64, f64, bool)] = &[
        ("Glacial Rune", "glacial rune", 14, 1.0, false),
        (
            "Greater Glacial Rune",
            "greater glacial rune",
            18,
            1.5,
            true,
        ),
    ];
    const LIGHT_RUNES: &[(&str, &str, i64, f64, bool)] = &[
        ("Storm Rune", "storm rune", 14, 1.0, false),
        ("Greater Storm Rune", "greater storm rune", 18, 1.5, true),
    ];
    const CHAOS_CORES: &[(&str, &str, i64, f64, bool)] = &[(
        "Soul Core of Tacati",
        "soul core of tacati",
        13,
        85.0,
        false,
    )];

    let cands = match elem {
        "Fire" => FIRE_RUNES,
        "Cold" => COLD_RUNES,
        "Lightning" => LIGHT_RUNES,
        _ => CHAOS_CORES,
    };
    let (q, cnt, total) = pick_cheapest_socketable(needed, cands, economy);
    (q.name, cnt, cnt * q.grant, total)
}

fn price_all_ele_socketable(
    needed: i64,
    economy: Option<&EconomySnapshot>,
) -> (&'static str, i64, i64, f64) {
    const ALL_ELE_CORES: &[(&str, &str, i64, f64, bool)] = &[(
        "Soul Core of Citaqualotl",
        "soul core of citaqualotl",
        6,
        45.0,
        false,
    )];
    let (q, cnt, total) = pick_cheapest_socketable(needed, ALL_ELE_CORES, economy);
    (q.name, cnt, cnt * q.grant, total)
}

fn price_attr_socketable(
    attr: &str,
    needed: i64,
    economy: Option<&EconomySnapshot>,
) -> (&'static str, i64, i64, f64) {
    const STR_RUNES: &[(&str, &str, i64, f64, bool)] = &[
        ("Robust Rune", "robust rune", 9, 1.5, false),
        ("Greater Robust Rune", "greater robust rune", 12, 2.0, true),
    ];
    const DEX_RUNES: &[(&str, &str, i64, f64, bool)] = &[
        ("Adept Rune", "adept rune", 9, 1.5, false),
        ("Greater Adept Rune", "greater adept rune", 12, 2.0, true),
    ];
    const INT_RUNES: &[(&str, &str, i64, f64, bool)] = &[
        ("Resolve Rune", "resolve rune", 9, 1.5, false),
        (
            "Greater Resolve Rune",
            "greater resolve rune",
            12,
            2.0,
            true,
        ),
    ];
    let cands = match attr {
        "Str" => STR_RUNES,
        "Dex" => DEX_RUNES,
        _ => INT_RUNES,
    };
    let (q, cnt, total) = pick_cheapest_socketable(needed, cands, economy);
    (q.name, cnt, cnt * q.grant, total)
}

#[inline]
fn fmt_ex(v: f64) -> String {
    if v <= 0.05 {
        "0 Ex".to_string()
    } else if (v - v.round()).abs() < 0.05 {
        format!("~{:.0} Ex", v.round())
    } else {
        format!("~{v:.1} Ex")
    }
}

#[inline]
fn ignores_attr_reqs(base_stats: &HashMap<String, f64>, new_stats: &HashMap<String, f64>) -> bool {
    if !new_stats.is_empty() {
        finite_stat(new_stats, "IgnoreAttributeRequirements").is_some_and(|v| v > 0.5)
    } else {
        finite_stat(base_stats, "IgnoreAttributeRequirements").is_some_and(|v| v > 0.5)
    }
}

/// Analyzes pre-buy / pre-equip build breakages caused by equipping `eval`, and computes
/// 1–3 cheapest live-priced Rune / Soul Core / passive recovery options.
///
/// Returns `None` when equipping causes zero breakages.
pub fn analyze_slot_breakage(
    eval: &SlotEvaluation,
    base_stats: &HashMap<String, f64>,
    economy: Option<&EconomySnapshot>,
) -> Option<BuildBreakageReport> {
    analyze_slot_breakage_inner(eval, None, base_stats, economy)
}

/// Like [`analyze_slot_breakage`], also checking direct candidate item attribute requirements
/// (`item_meta.req_str / req_dex / req_int > new_have`) unless `IgnoreAttributeRequirements` is active.
pub fn analyze_slot_breakage_with_meta(
    eval: &SlotEvaluation,
    item_meta: &ItemMeta,
    base_stats: &HashMap<String, f64>,
    economy: Option<&EconomySnapshot>,
) -> Option<BuildBreakageReport> {
    analyze_slot_breakage_inner(eval, Some(item_meta), base_stats, economy)
}

fn analyze_slot_breakage_inner(
    eval: &SlotEvaluation,
    item_meta: Option<&ItemMeta>,
    base_stats: &HashMap<String, f64>,
    economy: Option<&EconomySnapshot>,
) -> Option<BuildBreakageReport> {
    let mut issues: Vec<BreakageIssue> = Vec::new();
    let d = &eval.deltas;

    // 1. Attribute Shortages (kind: "attr", severity: "hard")
    let mut attr_shortfalls: Vec<(&'static str, i64)> = Vec::new();
    let ignore_attr = ignores_attr_reqs(base_stats, &eval.new_stats);
    if !ignore_attr {
        for (attr, req_key, val_key, item_req_i64, d_req, d_old, d_new) in [
            (
                "Str",
                "ReqStr",
                "Str",
                item_meta.map_or(0, |m| m.req_str),
                d.build_req_str,
                d.old_str,
                d.new_str,
            ),
            (
                "Dex",
                "ReqDex",
                "Dex",
                item_meta.map_or(0, |m| m.req_dex),
                d.build_req_dex,
                d.old_dex,
                d.new_dex,
            ),
            (
                "Int",
                "ReqInt",
                "Int",
                item_meta.map_or(0, |m| m.req_int),
                d.build_req_int,
                d.old_int,
                d.new_int,
            ),
        ] {
            let item_req = if item_req_i64 > 0 {
                item_req_i64 as f64
            } else {
                0.0
            };
            let build_new_req = pos_stat(&eval.new_stats, req_key)
                .or_else(|| (d_req > 0.0).then_some(d_req))
                .unwrap_or(0.0);
            let new_req = build_new_req.max(item_req);
            let new_have = finite_stat(&eval.new_stats, val_key).unwrap_or(d_new);
            let old_req_opt = finite_stat(base_stats, req_key)
                .or_else(|| base_stats.contains_key(val_key).then_some(0.0));
            let old_have = finite_stat(base_stats, val_key).unwrap_or(d_old);

            let direct_item_block = item_req > 0.0 && new_have + 0.5 < item_req;
            if new_req > 0.0 && new_have + 0.5 < new_req {
                let shortfall = (new_req - new_have).ceil() as i64;
                // Distinguish explicit `base_stats[req_key] == 0.0` (`old_shortfall = 0`, so ANY
                // new shortfall > 0 is caused!) from an absent baseline key.
                let caused_or_worsened = match old_req_opt {
                    Some(old_req) => {
                        let old_shortfall = if old_req > 0.0 && old_have + 0.5 < old_req {
                            (old_req - old_have).ceil() as i64
                        } else {
                            0
                        };
                        shortfall > old_shortfall
                    }
                    None => new_have + 0.5 < old_have || old_have + 0.5 >= new_req,
                };
                if shortfall > 0 && (direct_item_block || caused_or_worsened) {
                    attr_shortfalls.push((attr, shortfall));
                    let detail = if direct_item_block && item_req >= build_new_req {
                        format!(
                            "Needs {item_req:.0} {attr} (you have {:.0}): cannot equip",
                            new_have.max(0.0)
                        )
                    } else {
                        format!(
                            "Drops {attr} to {:.0}/{new_req:.0}: equipped gems or gear disable",
                            new_have.max(0.0)
                        )
                    };
                    issues.push(BreakageIssue {
                        kind: BreakageKind::Attr,
                        severity: BreakageSeverity::Hard,
                        label: format!("-{shortfall} {attr}"),
                        detail,
                    });
                }
            }
        }
    }

    // 2. Disabled Active Skills (kind: "skill", severity: "hard")
    let mut disabled_skills: Vec<String> = Vec::new();
    for sk in &eval.skills {
        if sk.base_dps > 0.0 && sk.new_dps <= 0.0 {
            let nm = if sk.name.trim().is_empty() {
                "Active Skill".to_string()
            } else {
                sk.name.trim().to_string()
            };
            if !disabled_skills.iter().any(|x| x.eq_ignore_ascii_case(&nm)) {
                disabled_skills.push(nm.clone());
                issues.push(BreakageIssue {
                    kind: BreakageKind::Skill,
                    severity: BreakageSeverity::Hard,
                    label: format!("Disables {nm}"),
                    detail: format!("Disables {nm} (DPS drops from {:.0} to 0)", sk.base_dps),
                });
            }
        }
    }
    if disabled_skills.is_empty() && d.old_dps > 0.0 && d.new_dps <= 0.0 {
        disabled_skills.push("Main Skill".to_string());
        issues.push(BreakageIssue {
            kind: BreakageKind::Skill,
            severity: BreakageSeverity::Hard,
            label: "Disables Main Skill".to_string(),
            detail: format!("Disables Main Skill (DPS drops from {:.0} to 0)", d.old_dps),
        });
    }

    // 3. Spirit Deficit (kind: "spirit", severity: "hard")
    let old_spirit_unres =
        finite_stat(base_stats, "SpiritUnreserved").unwrap_or(d.old_spirit_unreserved);
    let new_spirit_unres =
        finite_stat(&eval.new_stats, "SpiritUnreserved").unwrap_or(d.new_spirit_unreserved);
    let spirit_missing = if new_spirit_unres < -0.5
        && (old_spirit_unres >= -0.5 || new_spirit_unres < old_spirit_unres - 0.5)
    {
        let miss = (-new_spirit_unres).ceil() as i64;
        issues.push(BreakageIssue {
            kind: BreakageKind::Spirit,
            severity: BreakageSeverity::Hard,
            label: format!("-{miss} Spirit"),
            detail: format!(
                "Persistent buff turns off: free Spirit drops from {old_spirit_unres:.0} to {new_spirit_unres:.0}"
            ),
        });
        miss
    } else {
        0
    };

    // 4. Resistance Uncaps (kind: "resist", severity: "soft")
    let mut resist_deficits: Vec<(&'static str, i64)> = Vec::new();
    for (elem, res_key, max_key, d_old, d_new, d_cap_old, d_cap_new) in [
        (
            "Fire",
            "FireResist",
            "FireResistMax",
            d.old_fire_res,
            d.new_fire_res,
            d.fire_res_max_old,
            d.fire_res_max_new,
        ),
        (
            "Cold",
            "ColdResist",
            "ColdResistMax",
            d.old_cold_res,
            d.new_cold_res,
            d.cold_res_max_old,
            d.cold_res_max_new,
        ),
        (
            "Lightning",
            "LightningResist",
            "LightningResistMax",
            d.old_light_res,
            d.new_light_res,
            d.light_res_max_old,
            d.light_res_max_new,
        ),
    ] {
        let old_res = finite_stat(base_stats, res_key).unwrap_or(d_old);
        let new_res = finite_stat(&eval.new_stats, res_key).unwrap_or(d_new);
        let old_cap = pos_stat(base_stats, max_key)
            .filter(|&c| c > 1.0)
            .unwrap_or(if d_cap_old > 1.0 { d_cap_old } else { 75.0 });
        let new_cap = pos_stat(&eval.new_stats, max_key)
            .filter(|&c| c > 1.0)
            .unwrap_or(if d_cap_new > 1.0 { d_cap_new } else { 75.0 });

        let drop = old_res - new_res;
        let uncapped_from_cap =
            old_res >= old_cap - 0.5 && new_res < new_cap - 0.5 && new_res < old_res - 0.5;
        let large_uncapped_drop = old_res >= 50.0 && drop >= 20.0 && new_res < new_cap - 0.5;
        if uncapped_from_cap || large_uncapped_drop {
            let missing = if uncapped_from_cap {
                (new_cap - new_res).ceil() as i64
            } else {
                drop.min((new_cap - new_res).max(0.0)).ceil() as i64
            };
            if missing > 0 {
                let short_elem = if elem == "Lightning" { "Light" } else { elem };
                let verb = if uncapped_from_cap { "Uncaps" } else { "Cuts" };
                resist_deficits.push((elem, missing));
                issues.push(BreakageIssue {
                    kind: BreakageKind::Resist,
                    severity: BreakageSeverity::Soft,
                    label: format!("-{missing}% {short_elem} Res"),
                    detail: format!(
                        "{verb} {elem} Res: {old_res:.0}% to {new_res:.0}% (cap {new_cap:.0}%)"
                    ),
                });
            }
        }
    }

    if !is_chaos_inoculation(base_stats, &eval.new_stats, d) {
        let old_chaos = finite_stat(base_stats, "ChaosResist").unwrap_or(d.old_chaos_res);
        let new_chaos = finite_stat(&eval.new_stats, "ChaosResist").unwrap_or(d.new_chaos_res);
        let chaos_cap = pos_stat(&eval.new_stats, "ChaosResistMax")
            .filter(|&c| c > 1.0)
            .unwrap_or(if d.chaos_res_max_new > 1.0 {
                d.chaos_res_max_new
            } else {
                75.0
            });
        let drop = old_chaos - new_chaos;
        if old_chaos >= 35.0 && drop >= 15.0 && new_chaos < chaos_cap - 0.5 {
            let missing = drop.min((chaos_cap - new_chaos).max(0.0)).ceil() as i64;
            if missing > 0 {
                resist_deficits.push(("Chaos", missing));
                issues.push(BreakageIssue {
                    kind: BreakageKind::Resist,
                    severity: BreakageSeverity::Soft,
                    label: format!("-{missing}% Chaos Res"),
                    detail: format!(
                        "Cuts Chaos Res: {old_chaos:.0}% to {new_chaos:.0}% (endgame bursts hit harder)"
                    ),
                });
            }
        }
    }

    if issues.is_empty() {
        return None;
    }

    let has_hard_break = issues.iter().any(|i| i.severity == BreakageSeverity::Hard);
    let fixes = solve_cheapest_fixes(
        &eval.slot,
        &attr_shortfalls,
        &resist_deficits,
        spirit_missing,
        &disabled_skills,
        economy,
    );
    let summary = build_summary_line(&issues, &fixes);

    Some(BuildBreakageReport {
        has_hard_break,
        summary,
        issues,
        fixes,
    })
}

fn socket_cap_note(sockets: i64) -> &'static str {
    if sockets > MAX_ARMOUR_SOCKETS {
        " (exceeds 6 max armour sockets; also needs gear or tree changes)"
    } else {
        ""
    }
}

fn solve_cheapest_fixes(
    slot: &str,
    attr_shortfalls: &[(&'static str, i64)],
    resist_deficits: &[(&'static str, i64)],
    spirit_missing: i64,
    disabled_skills: &[String],
    economy: Option<&EconomySnapshot>,
) -> Vec<AutoFixOption> {
    let mut fixes: Vec<AutoFixOption> = Vec::new();
    let has_skill_break = !disabled_skills.is_empty();
    let has_spirit_break = spirit_missing > 0;
    let has_attr = !attr_shortfalls.is_empty();
    let has_res = !resist_deficits.is_empty();
    let is_weapon_slot = slot.starts_with("Weapon ");
    // On non-weapon slots (Ring, Amulet, Armour, Belt, etc.), a Spirit or attribute deficit
    // disables Herald/Minion/buff skills — weapon compatibility is NOT the cause!
    let skill_explained_by_non_weapon_deficit =
        has_skill_break && !is_weapon_slot && (has_spirit_break || has_attr);
    let blocks_full_solve = has_skill_break && !skill_explained_by_non_weapon_deficit;

    // Precompute resist rune package, comparing individual elemental runes against
    // Soul Core of Citaqualotl (+6% All Ele Res) on multi-element shortfalls.
    let mut ele_parts: Vec<String> = Vec::new();
    let mut ele_cost_ex = 0.0;
    let mut ele_sockets = 0i64;
    let mut ele_count = 0usize;
    let mut ele_max_need = 0i64;

    let mut chaos_parts: Vec<String> = Vec::new();
    let mut chaos_cost_ex = 0.0;
    let mut chaos_sockets = 0i64;

    for &(elem, need) in resist_deficits {
        let (rune_name, cnt, total_grant, cost) = price_resist_socketable(elem, need, economy);
        let short_elem = if elem == "Lightning" { "Light" } else { elem };
        let part = format!("{cnt}× {rune_name} (+{total_grant}% {short_elem} Res)");
        if elem == "Chaos" {
            chaos_parts.push(part);
            chaos_cost_ex += cost;
            chaos_sockets += cnt;
        } else {
            ele_parts.push(part);
            ele_cost_ex += cost;
            ele_sockets += cnt;
            ele_count += 1;
            ele_max_need = ele_max_need.max(need);
        }
    }

    let cita_alt = if ele_count >= 2 {
        let (cname, cnt, grant, cost) = price_all_ele_socketable(ele_max_need, economy);
        Some((format!("{cnt}× {cname} (+{grant}% All Ele Res)"), cnt, cost))
    } else {
        None
    };

    let use_cita_primary = cita_alt.as_ref().is_some_and(|(_, cita_cnt, cita_cost)| {
        ((ele_sockets + chaos_sockets) > MAX_ARMOUR_SOCKETS
            && (*cita_cnt + chaos_sockets) <= MAX_ARMOUR_SOCKETS)
            || *cita_cost < ele_cost_ex - 0.01
    });

    let mut res_parts: Vec<String> = Vec::new();
    let mut res_cost_ex = chaos_cost_ex;
    let mut res_sockets = chaos_sockets;
    if use_cita_primary && let Some((ref clbl, cita_cnt, cita_cost)) = cita_alt {
        res_parts.push(clbl.clone());
        res_cost_ex += cita_cost;
        res_sockets += cita_cnt;
    } else {
        res_parts.extend(ele_parts);
        res_cost_ex += ele_cost_ex;
        res_sockets += ele_sockets;
    }
    res_parts.extend(chaos_parts.clone());

    // Precompute attribute travel-node respec package (0 Ex, Gold only)
    let mut node_parts: Vec<String> = Vec::new();
    let mut total_nodes = 0i64;
    for &(attr, need) in attr_shortfalls {
        let nodes = ((need + 4) / 5).max(1);
        total_nodes += nodes;
        node_parts.push(format!("{nodes}× {attr} (+{} {attr})", nodes * 5));
    }

    // Precompute attribute rune socket package
    let mut attr_rune_parts: Vec<String> = Vec::new();
    let mut attr_rune_cost_ex = 0.0;
    let mut attr_rune_sockets = 0i64;
    for &(attr, need) in attr_shortfalls {
        let (rune_name, cnt, total_grant, cost) = price_attr_socketable(attr, need, economy);
        attr_rune_parts.push(format!("{cnt}× {rune_name} (+{total_grant} {attr})"));
        attr_rune_cost_ex += cost;
        attr_rune_sockets += cnt;
    }

    // Build candidate Attr/Res recovery packages `(label, cost_ex, used_sockets, detail)`
    let mut attr_res_pkgs: Vec<(String, f64, i64, String)> = Vec::new();
    if has_res && !has_attr {
        attr_res_pkgs.push((
            res_parts.join(" + "),
            res_cost_ex,
            res_sockets,
            format!(
                "Socket {res_sockets} resist rune{} across open armour sockets ({}){}",
                if res_sockets == 1 { "" } else { "s" },
                fmt_ex(res_cost_ex),
                socket_cap_note(res_sockets)
            ),
        ));
        // Offer Citaqualotl as a socket-saving secondary option for multi-element shortfalls
        if !use_cita_primary
            && let Some((clbl, cita_cnt, cita_cost)) = cita_alt
            && cita_cnt < ele_sockets
        {
            let mut alt_parts = vec![clbl];
            alt_parts.extend(chaos_parts);
            let alt_sockets = cita_cnt + chaos_sockets;
            let alt_cost = cita_cost + chaos_cost_ex;
            attr_res_pkgs.push((
                alt_parts.join(" + "),
                alt_cost,
                alt_sockets,
                format!(
                    "Saves {} armour socket{} using All-Ele Soul Cores ({}){}",
                    ele_sockets - cita_cnt,
                    if ele_sockets - cita_cnt == 1 { "" } else { "s" },
                    fmt_ex(alt_cost),
                    socket_cap_note(alt_sockets)
                ),
            ));
        }
    } else if has_attr {
        // Option 1 (cheapest Exalt cost): Respec +5 attribute travel nodes (Gold only) + any resist runes
        let mut opt1_label = format!(
            "Respec travel nodes to {} (gold only)",
            node_parts.join(", ")
        );
        if has_res {
            opt1_label = format!("{} + {opt1_label}", res_parts.join(" + "));
        }
        attr_res_pkgs.push((
            opt1_label,
            res_cost_ex,
            res_sockets,
            format!(
                "Respec {total_nodes} travel node{} at the Hooded One (0 Ex, gold only){}{}",
                if total_nodes == 1 { "" } else { "s" },
                if has_res {
                    format!(
                        " + {res_sockets} resist {}",
                        if res_sockets == 1 {
                            "socket"
                        } else {
                            "sockets"
                        }
                    )
                } else {
                    String::new()
                },
                socket_cap_note(res_sockets)
            ),
        ));

        // Option 2 (socketable-only, keeps passive tree intact): Attribute Runes + any resist runes
        let mut opt2_parts = attr_rune_parts.clone();
        if has_res {
            opt2_parts.extend(res_parts.clone());
        }
        let opt2_cost = attr_rune_cost_ex + res_cost_ex;
        let opt2_sockets = attr_rune_sockets + res_sockets;
        attr_res_pkgs.push((
            opt2_parts.join(" + "),
            opt2_cost,
            opt2_sockets,
            format!(
                "Uses {opt2_sockets} rune socket{} with zero passive respec ({}){}",
                if opt2_sockets == 1 { "" } else { "s" },
                fmt_ex(opt2_cost),
                socket_cap_note(opt2_sockets)
            ),
        ));

        // Option 3 (hybrid): when a single attribute shortfall is > 10, split 2 travel nodes (+10) + rune(s)
        if attr_shortfalls.len() == 1 && attr_shortfalls[0].1 > 10 {
            let (attr, need) = attr_shortfalls[0];
            let rem = (need - 10).max(1);
            let (rune_name, cnt, total_grant, r_cost) = price_attr_socketable(attr, rem, economy);
            let hybrid_cost = r_cost + res_cost_ex;
            let hybrid_sockets = cnt + res_sockets;
            let mut h_label = format!(
                "Respec 2× travel nodes to {attr} (+10 {attr}, gold) + {cnt}× {rune_name} (+{total_grant} {attr})"
            );
            if has_res {
                h_label = format!("{h_label} + {}", res_parts.join(" + "));
            }
            attr_res_pkgs.push((
                h_label,
                hybrid_cost,
                hybrid_sockets,
                format!(
                    "Saves rune sockets by covering 10 {attr} via passive travel nodes ({}){}",
                    fmt_ex(hybrid_cost),
                    socket_cap_note(hybrid_sockets)
                ),
            ));
        }
    }

    // Emit Attr/Res packages, combining with Spirit fixes when BOTH Spirit and Attr/Res break
    // so Attr/Res fixes are never buried behind a 0 Ex partial Spirit-only option.
    if has_spirit_break && !attr_res_pkgs.is_empty() {
        for (pkg_label, pkg_cost, pkg_sockets, pkg_detail) in attr_res_pkgs.iter().take(2) {
            let fits_sockets = *pkg_sockets <= MAX_ARMOUR_SOCKETS;
            fixes.push(AutoFixOption {
                label: format!(
                    "{pkg_label} + Turn off 1 buff (frees ≥{spirit_missing} Spirit)"
                ),
                estimated_ex: round1(*pkg_cost),
                solves_all: !blocks_full_solve && fits_sockets,
                detail: format!(
                    "{pkg_detail}; also turn off a secondary Spirit buff (frees ≥{spirit_missing} Spirit)"
                ),
            });
        }
        if let Some((best_label, best_cost, best_sockets, best_detail)) = attr_res_pkgs.first() {
            let fits_sockets = *best_sockets <= MAX_ARMOUR_SOCKETS;
            fixes.push(AutoFixOption {
                label: format!(
                    "{best_label} + Roll +{spirit_missing}+ Spirit on Amulet/Chest"
                ),
                estimated_ex: round1(*best_cost + 15.0),
                solves_all: !blocks_full_solve && fits_sockets,
                detail: format!(
                    "{best_detail}; roll +Spirit on Solar Amulet/Chest to keep all reservations active"
                ),
            });
        }
    } else {
        for (pkg_label, pkg_cost, pkg_sockets, pkg_detail) in attr_res_pkgs {
            let fits_sockets = pkg_sockets <= MAX_ARMOUR_SOCKETS;
            fixes.push(AutoFixOption {
                label: pkg_label,
                estimated_ex: round1(pkg_cost),
                solves_all: !blocks_full_solve && !has_spirit_break && fits_sockets,
                detail: pkg_detail,
            });
        }

        // Spirit-only deficit recovery options (when no Attr/Res issues coexist)
        if has_spirit_break {
            let solves_all = !blocks_full_solve;
            fixes.push(AutoFixOption {
                label: format!("Turn off 1 secondary Spirit buff (frees ≥{spirit_missing} Spirit)"),
                estimated_ex: 0.0,
                solves_all,
                detail: "Turn off a secondary Spirit buff or support, or roll +Spirit on Amulet or Body Armour".to_string(),
            });
            if fixes.len() < 3 {
                fixes.push(AutoFixOption {
                    label: format!("Roll +{spirit_missing}+ Spirit on Amulet or Body Armour"),
                    estimated_ex: 15.0,
                    solves_all,
                    detail: "Solar Amulet implicit (+10–15 Spirit) or explicit +Spirit prefix on Chest/Amulet".to_string(),
                });
            }
        }
    }

    // Disabled active skill recovery note (skip bogus weapon-compatibility note when a
    // non-weapon Spirit or attribute deficit already explains the disabled Herald/Minion skill).
    if has_skill_break && !skill_explained_by_non_weapon_deficit {
        let skill_list = disabled_skills.join(", ");
        let (label, detail) = if is_weapon_slot {
            let detail = if has_attr || has_spirit_break {
                format!(
                    "Fixing the Spirit or attribute shortage may re-enable {skill_list}; otherwise this weapon/offhand class cannot use it"
                )
            } else {
                format!(
                    "This weapon or offhand type cannot use {skill_list}: equip a compatible base or swap skills"
                )
            };
            (
                format!("Check weapon compatibility for {skill_list}"),
                detail,
            )
        } else {
            (
                format!("Check skill grant/source for {skill_list}"),
                format!(
                    "Replacing this item removes {skill_list}: check item-granted skills or gem requirements"
                ),
            )
        };
        fixes.push(AutoFixOption {
            label,
            estimated_ex: 0.0,
            solves_all: false,
            detail,
        });
    }

    // Prefer full-solve options over partial options, keep advisory "Check ..." notes behind
    // actionable Spirit/Attr/Res fixes, then sort cheapest first.
    fixes.sort_by(|a, b| {
        let a_check = a.label.starts_with("Check ");
        let b_check = b.label.starts_with("Check ");
        b.solves_all
            .cmp(&a.solves_all)
            .then_with(|| a_check.cmp(&b_check))
            .then_with(|| a.estimated_ex.total_cmp(&b.estimated_ex))
    });
    fixes.truncate(3);
    fixes
}

fn build_summary_line(issues: &[BreakageIssue], fixes: &[AutoFixOption]) -> String {
    // Hard issues first, then soft resists; cap at 3 concise labels
    let mut labels: Vec<&str> = Vec::with_capacity(3);
    for sev in [BreakageSeverity::Hard, BreakageSeverity::Soft] {
        for is in issues.iter().filter(|i| i.severity == sev) {
            if labels.len() < 3 {
                labels.push(is.label.as_str());
            }
        }
    }
    let issue_str = labels.join(", ");
    let Some(best_fix) = fixes
        .iter()
        .find(|f| f.solves_all)
        .or_else(|| fixes.first())
    else {
        return issue_str;
    };

    // Keep the 1-line summary tight for both HUD pills and Firefox Trade2 inline cards
    let short_fix = if best_fix.label.len() > 46 {
        let cut = best_fix.label.floor_char_boundary(45);
        format!("{}…", best_fix.label[..cut].trim_end())
    } else {
        best_fix.label.clone()
    };
    if best_fix.estimated_ex > 0.05 {
        format!(
            "{issue_str} · Fix: {short_fix} ({})",
            fmt_ex(best_fix.estimated_ex)
        )
    } else {
        format!("{issue_str} · Fix: {short_fix}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use poe2_core::types::SkillDelta;
    use poe2_price::economy::ExchangeItemEntry;

    fn mk_clean_eval() -> (SlotEvaluation, HashMap<String, f64>) {
        let mut base = HashMap::new();
        base.insert("Life".into(), 2600.0);
        base.insert("EnergyShield".into(), 200.0);
        base.insert("Str".into(), 120.0);
        base.insert("Dex".into(), 90.0);
        base.insert("Int".into(), 110.0);
        base.insert("ReqStr".into(), 100.0);
        base.insert("ReqDex".into(), 80.0);
        base.insert("ReqInt".into(), 100.0);
        base.insert("Spirit".into(), 120.0);
        base.insert("SpiritUnreserved".into(), 20.0);
        base.insert("FireResist".into(), 75.0);
        base.insert("FireResistMax".into(), 75.0);
        base.insert("ColdResist".into(), 75.0);
        base.insert("ColdResistMax".into(), 75.0);
        base.insert("LightningResist".into(), 75.0);
        base.insert("LightningResistMax".into(), 75.0);
        base.insert("ChaosResist".into(), 45.0);
        base.insert("ChaosResistMax".into(), 75.0);

        let mut eval = SlotEvaluation {
            slot: "Ring 1".into(),
            new_stats: base.clone(),
            ..Default::default()
        };
        eval.deltas.old_dps = 50_000.0;
        eval.deltas.new_dps = 55_000.0;
        eval.skills.push(SkillDelta {
            name: "Earthshatter".into(),
            is_main: true,
            base_dps: 50_000.0,
            new_dps: 55_000.0,
            ..Default::default()
        });
        (eval, base)
    }

    #[test]
    fn clean_item_returns_none() {
        let (eval, base) = mk_clean_eval();
        assert!(analyze_slot_breakage(&eval, &base, None).is_none());
    }

    #[test]
    fn detects_attr_shortfall_and_resist_uncap_with_cheapest_fixes() {
        let (mut eval, base) = mk_clean_eval();
        eval.new_stats.insert("Int".into(), 76.0);
        eval.new_stats.insert("ColdResist".into(), 57.0);

        let rep = analyze_slot_breakage(&eval, &base, None).expect("must detect breakage");
        assert!(rep.has_hard_break);
        assert_eq!(rep.issues.len(), 2);
        assert!(rep.issues.iter().any(|i| i.kind == BreakageKind::Attr
            && i.severity == BreakageSeverity::Hard
            && i.label == "-24 Int"));
        assert!(rep.issues.iter().any(|i| i.kind == BreakageKind::Resist
            && i.severity == BreakageSeverity::Soft
            && i.label == "-18% Cold Res"));
        assert!(!rep.fixes.is_empty() && rep.fixes.len() <= 3);
        // Cheapest option uses gold-only travel nodes + 2× Glacial Rune (~2 Ex)
        assert_eq!(rep.fixes[0].estimated_ex, 2.0);
        assert!(rep.fixes[0].solves_all);
        assert!(rep.fixes[0].label.contains("2× Glacial Rune"));
        assert!(rep.fixes[0].label.contains("Int"));
        assert!(rep.summary.contains("-24 Int"));
        assert!(rep.summary.contains("-18% Cold Res"));
    }

    #[test]
    fn live_economy_prices_greater_rune_when_cheaper() {
        let (mut eval, base) = mk_clean_eval();
        eval.new_stats.insert("ColdResist".into(), 57.0);

        let mut econ = EconomySnapshot::default();
        econ.exchange_items.insert(
            "glacial rune".into(),
            ExchangeItemEntry {
                name: "Glacial Rune".into(),
                price_ex: 6.5,
                trend_7d_pct: None,
                volume: 100.0,
                category: "Runes".into(),
                image_url: None,
            },
        );
        econ.exchange_items.insert(
            "greater glacial rune".into(),
            ExchangeItemEntry {
                name: "Greater Glacial Rune".into(),
                price_ex: 1.0,
                trend_7d_pct: None,
                volume: 200.0,
                category: "Runes".into(),
                image_url: None,
            },
        );

        let rep = analyze_slot_breakage(&eval, &base, Some(&econ)).expect("must detect cold uncap");
        assert!(!rep.has_hard_break);
        assert_eq!(rep.fixes[0].estimated_ex, 1.0);
        assert!(rep.fixes[0].label.contains("1× Greater Glacial Rune"));
    }

    #[test]
    fn detects_spirit_deficit_and_disabled_skill() {
        let (mut eval, base) = mk_clean_eval();
        eval.new_stats.insert("SpiritUnreserved".into(), -25.0);
        eval.skills.push(SkillDelta {
            name: "Herald of Ash".into(),
            base_dps: 8_000.0,
            new_dps: 0.0,
            ..Default::default()
        });

        let rep = analyze_slot_breakage(&eval, &base, None).expect("must detect spirit + skill");
        assert!(rep.has_hard_break);
        assert!(
            rep.issues
                .iter()
                .any(|i| i.kind == BreakageKind::Spirit && i.label == "-25 Spirit")
        );
        assert!(
            rep.issues
                .iter()
                .any(|i| i.kind == BreakageKind::Skill && i.label == "Disables Herald of Ash")
        );
        assert!(rep.fixes.iter().any(|f| f.label.contains("Spirit")));
    }

    #[test]
    fn chaos_res_drop_ignored_on_ci_and_flagged_on_life_build() {
        let (mut eval, mut base) = mk_clean_eval();
        eval.new_stats.insert("ChaosResist".into(), 20.0); // 45% -> 20% (-25%)
        let life_rep = analyze_slot_breakage(&eval, &base, None).expect("life build chaos drop");
        assert!(
            life_rep
                .issues
                .iter()
                .any(|i| i.kind == BreakageKind::Resist && i.label == "-25% Chaos Res")
        );

        // CI build ignores Chaos Resistance changes cleanly
        base.insert("Life".into(), 1.0);
        base.insert("EnergyShield".into(), 6500.0);
        eval.new_stats.insert("Life".into(), 1.0);
        eval.new_stats.insert("EnergyShield".into(), 6800.0);
        assert!(analyze_slot_breakage(&eval, &base, None).is_none());
    }

    #[test]
    fn poe2_1_0_rune_grants_and_reduced_preexisting_shortfall_not_flagged() {
        // 1. Verified PoE 2 1.0 Rune values: Robust = +9 Str (so -10 Str needs 2× Robust Rune = +18 Str),
        //    Glacial = +14% Cold Res (so -14% Cold Res needs 1× Glacial Rune = +14%)
        let (mut eval, base) = mk_clean_eval();
        eval.new_stats.insert("Str".into(), 90.0); // ReqStr = 100 -> -10 Str
        let rep_str = analyze_slot_breakage(&eval, &base, None).expect("-10 Str breakage");
        assert!(
            rep_str
                .fixes
                .iter()
                .any(|f| f.label.contains("2× Robust Rune")),
            "10 Str shortfall with +9 Str Robust Rune must require 2× runes, got {:?}",
            rep_str.fixes
        );

        let (mut eval2, base2) = mk_clean_eval();
        eval2.new_stats.insert("ColdResist".into(), 61.0); // -14% Cold Res
        let rep_cold = analyze_slot_breakage(&eval2, &base2, None).expect("-14% Cold breakage");
        assert!(
            rep_cold
                .fixes
                .iter()
                .any(|f| f.label.contains("1× Glacial Rune")),
            "14% Cold shortfall with +14% Glacial Rune must only require 1× rune, got {:?}",
            rep_cold.fixes
        );

        // 2. Item that REDUCES a pre-existing shortfall (even while raising Req) must NOT flag breakage
        let (mut eval3, mut base3) = mk_clean_eval();
        base3.insert("Str".into(), 80.0);
        base3.insert("ReqStr".into(), 110.0); // baseline shortfall = 30
        eval3.new_stats.insert("Str".into(), 105.0);
        eval3.new_stats.insert("ReqStr".into(), 115.0); // new shortfall = 10 (< 30!)
        assert!(
            analyze_slot_breakage(&eval3, &base3, None).is_none(),
            "reducing shortfall from 30 -> 10 must not emit false breakage"
        );
    }

    #[test]
    fn zero_baseline_req_and_direct_item_meta_req_flag_hard_breakage_unless_ignored() {
        // 1. Witch with Str = 12, ReqStr = 0.0 explicitly in base_stats hovering a Str item
        //    that even gives +10 Str (new_str = 22) while raising ReqStr to 120!
        let (mut eval, mut base) = mk_clean_eval();
        base.insert("Str".into(), 12.0);
        base.insert("ReqStr".into(), 0.0);
        eval.new_stats.insert("Str".into(), 22.0);
        eval.new_stats.insert("ReqStr".into(), 120.0);

        let rep = analyze_slot_breakage(&eval, &base, None)
            .expect("zero-baseline ReqStr=0.0 must flag caused shortfall");
        assert!(rep.has_hard_break);
        assert!(
            rep.issues
                .iter()
                .any(|i| i.kind == BreakageKind::Attr && i.label == "-98 Str")
        );

        // 2. analyze_slot_breakage_with_meta flags direct item_meta.req_str > new_have
        //    even if Lua's build ReqStr wasn't bumped
        let (mut eval2, base2) = mk_clean_eval();
        eval2.new_stats.insert("Str".into(), 120.0);
        let meta = ItemMeta {
            req_str: 165,
            ..Default::default()
        };
        let rep2 = analyze_slot_breakage_with_meta(&eval2, &meta, &base2, None)
            .expect("direct item_meta req_str must flag hard breakage");
        assert!(rep2.has_hard_break);
        assert!(
            rep2.issues
                .iter()
                .any(|i| i.kind == BreakageKind::Attr && i.label == "-45 Str")
        );

        // 3. IgnoreAttributeRequirements cleanly suppresses attr breakage
        eval2
            .new_stats
            .insert("IgnoreAttributeRequirements".into(), 1.0);
        assert!(
            analyze_slot_breakage_with_meta(&eval2, &meta, &base2, None).is_none(),
            "IgnoreAttributeRequirements must suppress attribute breakage"
        );
    }

    #[test]
    fn combined_spirit_attr_res_six_socket_cap_chaos_clamp_and_large_uncapped_ele_drop() {
        // 1. Combined Spirit + Attr + Res emits combined solves_all fixes rather than disjoint 0 Ex Spirit-only
        let (mut eval, base) = mk_clean_eval();
        eval.new_stats.insert("SpiritUnreserved".into(), -20.0);
        eval.new_stats.insert("Int".into(), 85.0);
        eval.new_stats.insert("FireResist".into(), 60.0);
        let rep = analyze_slot_breakage(&eval, &base, None).expect("combined breakage");
        assert!(
            rep.fixes[0].solves_all,
            "combined fix must solve all issues: {:?}",
            rep.fixes
        );
        assert!(
            rep.fixes[0].label.contains("Fire Res")
                && rep.fixes[0].label.contains("Spirit")
                && rep.fixes[0].label.contains("Int")
        );

        // 2. Socket-only option exceeding 6 total armour sockets must set solves_all = false
        let (mut eval_big, base_big) = mk_clean_eval();
        eval_big.new_stats.insert("Str".into(), 20.0); // -80 Str -> 9× Robust Rune (>6 sockets!)
        let rep_big =
            analyze_slot_breakage(&eval_big, &base_big, None).expect("huge str shortfall");
        let rune_only = rep_big
            .fixes
            .iter()
            .find(|f| f.label.contains("Robust Rune") && !f.label.contains("travel nodes"))
            .expect("rune-only option present");
        assert!(
            !rune_only.solves_all,
            "9-socket rune-only fix exceeds 6 armour sockets and must not claim solves_all"
        );

        // 3. Chaos Res missing clamped to (chaos_cap - new_chaos) and uses Tacati (85 Ex offline, never Chaos Rune)
        let (mut eval_c, mut base_c) = mk_clean_eval();
        base_c.insert("ChaosResist".into(), 85.0); // overcapped above 75%
        eval_c.new_stats.insert("ChaosResist".into(), 65.0); // drop=20%, but only 10% below 75% cap!
        let rep_c = analyze_slot_breakage(&eval_c, &base_c, None).expect("chaos drop below cap");
        assert!(rep_c.issues.iter().any(|i| i.label == "-10% Chaos Res"));
        assert!(rep_c.fixes[0].label.contains("1× Soul Core of Tacati"));
        assert_eq!(rep_c.fixes[0].estimated_ex, 85.0);
        assert!(!rep_c.fixes.iter().any(|f| f.label.contains("Chaos Rune")));

        // 4. Large uncapped Ele Res drop (>= 20% starting from >= 50%) is flagged
        let (mut eval_u, mut base_u) = mk_clean_eval();
        base_u.insert("FireResist".into(), 68.0); // already uncapped but >= 50%
        eval_u.new_stats.insert("FireResist".into(), 42.0); // -26% drop!
        let rep_u = analyze_slot_breakage(&eval_u, &base_u, None)
            .expect("large uncapped ele res drop must be flagged");
        assert!(
            rep_u
                .issues
                .iter()
                .any(|i| i.kind == BreakageKind::Resist && i.label == "-26% Fire Res")
        );
    }

    #[test]
    fn r08_ignore_attr_checks_new_stats_absent_req_key_and_non_weapon_skill_fix() {
        // R08-06 (P1): Removing an IgnoreAttributeRequirements item (base=1, new=0) MUST flag breakage!
        let (mut eval, mut base) = mk_clean_eval();
        base.insert("IgnoreAttributeRequirements".into(), 1.0);
        eval.new_stats.insert("Int".into(), 60.0); // ReqInt = 100 -> -40 Int!
        let rep_rm = analyze_slot_breakage(&eval, &base, None)
            .expect("removing IgnoreAttributeRequirements item must flag attribute shortage");
        assert!(
            rep_rm
                .issues
                .iter()
                .any(|i| i.kind == BreakageKind::Attr && i.label == "-40 Int")
        );

        // Fallback to base_stats still applies ONLY when new_stats is empty
        let mut eval_empty = eval.clone();
        eval_empty.new_stats.clear();
        eval_empty.deltas.new_int = 60.0;
        eval_empty.deltas.build_req_int = 100.0;
        eval_empty.deltas.new_fire_res = 75.0;
        eval_empty.deltas.new_cold_res = 75.0;
        eval_empty.deltas.new_light_res = 75.0;
        eval_empty.deltas.new_chaos_res = 45.0;
        eval_empty.deltas.new_spirit_unreserved = 20.0;
        assert!(analyze_slot_breakage(&eval_empty, &base, None).is_none());

        // R08-07 (P1): Absent ReqStr on populated base_stats (contains "Str") treated as 0.0
        let (mut eval_abs, mut base_abs) = mk_clean_eval();
        base_abs.remove("ReqStr");
        base_abs.insert("Str".into(), 12.0);
        eval_abs.new_stats.insert("Str".into(), 22.0); // higher than old_have=12!
        eval_abs.new_stats.insert("ReqStr".into(), 120.0); // newly introduced req!
        let rep_abs = analyze_slot_breakage(&eval_abs, &base_abs, None)
            .expect("absent ReqStr on populated base_stats must catch newly introduced -98 Str");
        assert!(
            rep_abs
                .issues
                .iter()
                .any(|i| i.kind == BreakageKind::Attr && i.label == "-98 Str")
        );

        // R08-08 (P2): Non-weapon Spirit deficit disabling Herald must NOT emit "Check weapon compatibility"
        let (mut eval_sp, base_sp) = mk_clean_eval();
        eval_sp.slot = "Amulet".into();
        eval_sp.new_stats.insert("SpiritUnreserved".into(), -25.0);
        eval_sp.skills.push(SkillDelta {
            name: "Herald of Ash".into(),
            base_dps: 8_000.0,
            new_dps: 0.0,
            ..Default::default()
        });
        let rep_sp = analyze_slot_breakage(&eval_sp, &base_sp, None).expect("spirit breakage");
        assert!(
            !rep_sp
                .fixes
                .iter()
                .any(|f| f.label.contains("weapon compatibility")),
            "non-weapon Spirit deficit must not suggest weapon compatibility: {:?}",
            rep_sp.fixes
        );
        assert!(rep_sp.fixes[0].label.contains("Spirit") && rep_sp.fixes[0].solves_all);
    }
}
