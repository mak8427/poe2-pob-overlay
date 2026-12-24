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

use crate::price::economy::EconomySnapshot;
use crate::types::{
    AutoFixOption, BreakageIssue, BuildBreakageReport, SlotEvaluation, StatDeltas,
};
use std::collections::HashMap;

const INF_SENTINEL: f64 = 1e14;

#[inline]
fn round1(v: f64) -> f64 {
    if v.is_finite() {
        (v * 10.0).round() / 10.0
    } else {
        0.0
    }
}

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
        ("Greater Glacial Rune", "greater glacial rune", 18, 1.5, true),
    ];
    const LIGHT_RUNES: &[(&str, &str, i64, f64, bool)] = &[
        ("Storm Rune", "storm rune", 14, 1.0, false),
        ("Greater Storm Rune", "greater storm rune", 18, 1.5, true),
    ];
    const CHAOS_CORES: &[(&str, &str, i64, f64, bool)] = &[
        ("Soul Core of Tacati", "soul core of tacati", 13, 12.0, false),
        ("Chaos Rune", "chaos rune", 7, 4.0, true),
    ];

    let cands = match elem {
        "Fire" => FIRE_RUNES,
        "Cold" => COLD_RUNES,
        "Lightning" => LIGHT_RUNES,
        _ => CHAOS_CORES,
    };
    let (q, cnt, total) = pick_cheapest_socketable(needed, cands, economy);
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
        ("Greater Resolve Rune", "greater resolve rune", 12, 2.0, true),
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

/// Analyzes pre-buy / pre-equip build breakages caused by equipping `eval`, and computes
/// 1–3 cheapest live-priced Rune / Soul Core / passive recovery options.
///
/// Returns `None` when equipping causes zero breakages.
pub fn analyze_slot_breakage(
    eval: &SlotEvaluation,
    base_stats: &HashMap<String, f64>,
    economy: Option<&EconomySnapshot>,
) -> Option<BuildBreakageReport> {
    let mut issues: Vec<BreakageIssue> = Vec::new();
    let d = &eval.deltas;

    // 1. Attribute Shortages (kind: "attr", severity: "hard")
    let mut attr_shortfalls: Vec<(&'static str, i64)> = Vec::new();
    for (attr, req_key, val_key, d_req, d_old, d_new) in [
        ("Str", "ReqStr", "Str", d.build_req_str, d.old_str, d.new_str),
        ("Dex", "ReqDex", "Dex", d.build_req_dex, d.old_dex, d.new_dex),
        ("Int", "ReqInt", "Int", d.build_req_int, d.old_int, d.new_int),
    ] {
        let new_req = pos_stat(&eval.new_stats, req_key)
            .or_else(|| (d_req > 0.0).then_some(d_req))
            .unwrap_or(0.0);
        let new_have = finite_stat(&eval.new_stats, val_key).unwrap_or(d_new);
        let old_req = pos_stat(base_stats, req_key).unwrap_or(0.0);
        let old_have = finite_stat(base_stats, val_key).unwrap_or(d_old);

        if new_req > 0.0 && new_have + 0.5 < new_req {
            let shortfall = (new_req - new_have).ceil() as i64;
            let old_shortfall = if old_req > 0.0 && old_have + 0.5 < old_req {
                (old_req - old_have).ceil() as i64
            } else {
                0
            };
            // Only flag when equipping actually causes or worsens an attribute shortfall:
            // - If baseline req is known: shortfall must strictly exceed baseline shortfall.
            // - If baseline req was absent: flag only if equipping removed the attribute OR
            //   the baseline already satisfied `new_req` before equipping.
            let caused_or_worsened = if old_req > 0.0 {
                shortfall > old_shortfall
            } else {
                new_have + 0.5 < old_have || old_have + 0.5 >= new_req
            };
            if shortfall > 0 && caused_or_worsened {
                attr_shortfalls.push((attr, shortfall));
                issues.push(BreakageIssue {
                    kind: "attr".to_string(),
                    severity: "hard".to_string(),
                    label: format!("-{shortfall} {attr}"),
                    detail: format!(
                        "Drops {attr} to {:.0}/{:.0} — gems or gear turn red",
                        new_have.max(0.0),
                        new_req
                    ),
                });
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
                    kind: "skill".to_string(),
                    severity: "hard".to_string(),
                    label: format!("Disables {nm}"),
                    detail: format!("{nm} DPS drops from {:.0} to 0", sk.base_dps),
                });
            }
        }
    }
    if disabled_skills.is_empty() && d.old_dps > 0.0 && d.new_dps <= 0.0 {
        disabled_skills.push("Main Skill".to_string());
        issues.push(BreakageIssue {
            kind: "skill".to_string(),
            severity: "hard".to_string(),
            label: "Disables Main Skill".to_string(),
            detail: format!("Main skill DPS drops from {:.0} to 0", d.old_dps),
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
            kind: "spirit".to_string(),
            severity: "hard".to_string(),
            label: format!("-{miss} Spirit"),
            detail: format!(
                "Unreserved Spirit drops from {old_spirit_unres:.0} to {new_spirit_unres:.0} — a persistent buff disables"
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

        if old_res >= old_cap - 0.5 && new_res < new_cap - 0.5 && new_res < old_res - 0.5 {
            let missing = (new_cap - new_res).ceil() as i64;
            let short_elem = if elem == "Lightning" { "Light" } else { elem };
            resist_deficits.push((elem, missing));
            issues.push(BreakageIssue {
                kind: "resist".to_string(),
                severity: "soft".to_string(),
                label: format!("-{missing}% {short_elem} Res"),
                detail: format!("Drops {elem} Res from {old_res:.0}% to {new_res:.0}% (cap {new_cap:.0}%)"),
            });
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
            let missing = drop.ceil() as i64;
            resist_deficits.push(("Chaos", missing));
            issues.push(BreakageIssue {
                kind: "resist".to_string(),
                severity: "soft".to_string(),
                label: format!("-{missing}% Chaos Res"),
                detail: format!("Drops Chaos Res from {old_chaos:.0}% to {new_chaos:.0}%"),
            });
        }
    }

    if issues.is_empty() {
        return None;
    }

    let has_hard_break = issues.iter().any(|i| i.severity == "hard");
    let fixes = solve_cheapest_fixes(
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

fn solve_cheapest_fixes(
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

    // Precompute resist rune package (shared by combined fixes)
    let mut res_parts: Vec<String> = Vec::new();
    let mut res_cost_ex = 0.0;
    let mut res_sockets = 0i64;
    for &(elem, need) in resist_deficits {
        let (rune_name, cnt, total_grant, cost) = price_resist_socketable(elem, need, economy);
        let short_elem = if elem == "Lightning" { "Light" } else { elem };
        res_parts.push(format!("{cnt}× {rune_name} (+{total_grant}% {short_elem} Res)"));
        res_cost_ex += cost;
        res_sockets += cnt;
    }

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

    // Case A: Resist-only or Resist + Attr fixes
    if has_res && !has_attr {
        let solves_all = !has_skill_break && !has_spirit_break;
        fixes.push(AutoFixOption {
            label: res_parts.join(" + "),
            estimated_ex: round1(res_cost_ex),
            solves_all,
            detail: format!(
                "Socket {res_sockets} resist rune{} across open armour sockets ({})",
                if res_sockets == 1 { "" } else { "s" },
                fmt_ex(res_cost_ex)
            ),
        });
    } else if has_attr {
        let solves_all = !has_skill_break && !has_spirit_break;

        // Option 1 (cheapest Exalt cost): Respec +5 attribute travel nodes (Gold only) + any resist runes
        let mut opt1_label = format!(
            "Swap travel nodes → {} (gold only)",
            node_parts.join(", ")
        );
        if has_res {
            opt1_label = format!("{} + {opt1_label}", res_parts.join(" + "));
        }
        fixes.push(AutoFixOption {
            label: opt1_label,
            estimated_ex: round1(res_cost_ex),
            solves_all,
            detail: format!(
                "Respec {total_nodes} travel passive{} at Hooded One (0 Ex, gold only){}",
                if total_nodes == 1 { "" } else { "s" },
                if has_res {
                    format!(" + {res_sockets} resist socket(s)")
                } else {
                    String::new()
                }
            ),
        });

        // Option 2 (socketable-only, keeps passive tree intact): Attribute Runes + any resist runes
        let mut opt2_parts = attr_rune_parts.clone();
        if has_res {
            opt2_parts.extend(res_parts.clone());
        }
        let opt2_cost = attr_rune_cost_ex + res_cost_ex;
        fixes.push(AutoFixOption {
            label: opt2_parts.join(" + "),
            estimated_ex: round1(opt2_cost),
            solves_all,
            detail: format!(
                "Uses {} rune socket{} with zero passive respec ({})",
                attr_rune_sockets + res_sockets,
                if attr_rune_sockets + res_sockets == 1 {
                    ""
                } else {
                    "s"
                },
                fmt_ex(opt2_cost)
            ),
        });

        // Option 3 (hybrid): when a single attribute shortfall is > 10, split 2 travel nodes (+10) + rune(s)
        if attr_shortfalls.len() == 1 && attr_shortfalls[0].1 > 10 {
            let (attr, need) = attr_shortfalls[0];
            let rem = (need - 10).max(1);
            let (rune_name, cnt, total_grant, r_cost) = price_attr_socketable(attr, rem, economy);
            let hybrid_cost = r_cost + res_cost_ex;
            let mut h_label = format!(
                "Swap 2× travel nodes → {attr} (+10 {attr}, gold) + {cnt}× {rune_name} (+{total_grant} {attr})"
            );
            if has_res {
                h_label = format!("{h_label} + {}", res_parts.join(" + "));
            }
            fixes.push(AutoFixOption {
                label: h_label,
                estimated_ex: round1(hybrid_cost),
                solves_all,
                detail: format!(
                    "Saves rune sockets by covering 10 {attr} via passive travel nodes ({})",
                    fmt_ex(hybrid_cost)
                ),
            });
        }
    }

    // Spirit deficit recovery option
    if has_spirit_break {
        let solves_all = !has_skill_break && !has_attr && !has_res;
        fixes.push(AutoFixOption {
            label: format!("Disable lowest-priority reservation (frees ≥{spirit_missing} Spirit)"),
            estimated_ex: 0.0,
            solves_all,
            detail: "Toggle off a secondary Spirit buff or support gem, or roll +Spirit on Amulet / Body Armour".to_string(),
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

    // Disabled active skill recovery note (if not already explained solely by an attr shortage)
    if has_skill_break {
        let skill_list = disabled_skills.join(", ");
        let detail = if has_attr {
            format!("Fixing the attribute shortage may re-enable {skill_list}; otherwise this weapon/offhand class cannot cast it")
        } else {
            format!("Equipped weapon/offhand type cannot use {skill_list} — requires a compatible base or skill swap")
        };
        fixes.push(AutoFixOption {
            label: format!("Check weapon compatibility for {skill_list}"),
            estimated_ex: 0.0,
            solves_all: false,
            detail,
        });
    }

    // Sort cheapest first, preferring full-solve options on near-tied cost
    fixes.sort_by(|a, b| {
        a.estimated_ex
            .total_cmp(&b.estimated_ex)
            .then_with(|| b.solves_all.cmp(&a.solves_all))
    });
    fixes.truncate(3);
    fixes
}

fn build_summary_line(issues: &[BreakageIssue], fixes: &[AutoFixOption]) -> String {
    // Hard issues first, then soft resists; cap at 3 concise labels
    let mut labels: Vec<&str> = Vec::with_capacity(3);
    for sev in ["hard", "soft"] {
        for is in issues.iter().filter(|i| i.severity == sev) {
            if labels.len() < 3 {
                labels.push(is.label.as_str());
            }
        }
    }
    let issue_str = labels.join(", ");
    let Some(best_fix) = fixes.iter().find(|f| f.solves_all).or_else(|| fixes.first()) else {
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
        format!("{issue_str} · Fix: {short_fix} ({})", fmt_ex(best_fix.estimated_ex))
    } else {
        format!("{issue_str} · Fix: {short_fix}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::price::economy::ExchangeItemEntry;
    use crate::types::SkillDelta;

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
        assert!(rep.issues.iter().any(|i| i.kind == "attr" && i.severity == "hard" && i.label == "-24 Int"));
        assert!(rep.issues.iter().any(|i| i.kind == "resist" && i.severity == "soft" && i.label == "-18% Cold Res"));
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
        assert!(rep.issues.iter().any(|i| i.kind == "spirit" && i.label == "-25 Spirit"));
        assert!(rep.issues.iter().any(|i| i.kind == "skill" && i.label == "Disables Herald of Ash"));
        assert!(rep.fixes.iter().any(|f| f.label.contains("Spirit")));
    }

    #[test]
    fn chaos_res_drop_ignored_on_ci_and_flagged_on_life_build() {
        let (mut eval, mut base) = mk_clean_eval();
        eval.new_stats.insert("ChaosResist".into(), 20.0); // 45% -> 20% (-25%)
        let life_rep = analyze_slot_breakage(&eval, &base, None).expect("life build chaos drop");
        assert!(life_rep.issues.iter().any(|i| i.kind == "resist" && i.label == "-25% Chaos Res"));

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
            rep_str.fixes.iter().any(|f| f.label.contains("2× Robust Rune")),
            "10 Str shortfall with +9 Str Robust Rune must require 2× runes, got {:?}",
            rep_str.fixes
        );

        let (mut eval2, base2) = mk_clean_eval();
        eval2.new_stats.insert("ColdResist".into(), 61.0); // -14% Cold Res
        let rep_cold = analyze_slot_breakage(&eval2, &base2, None).expect("-14% Cold breakage");
        assert!(
            rep_cold.fixes.iter().any(|f| f.label.contains("1× Glacial Rune")),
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
}
