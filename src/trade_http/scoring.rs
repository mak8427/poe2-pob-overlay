use super::parsers::parse_age_hours_static;
use super::ranking::{
    BaseScoreParts, RankContext, RankedTradeItem, ScoreWeightsSnap, TradeItemInput, TradeSkillSnap,
    TradeSlotOption,
};
use super::{TradeTier, parse_price_exalt_with_rates};
use crate::types::{ComparisonResult, SlotDecision, SlotEvaluation, WaystoneSeverity};
use poe2_core::text::{contains_ascii_ci, round1, round2};
use std::fmt::Write as _;

#[inline]
fn contains_ascii_ci_any(haystack: &str, needle: &str) -> bool {
    let nb = needle.as_bytes();
    let hb = haystack.as_bytes();
    if nb.is_empty() {
        return true;
    }
    if nb.len() > hb.len() {
        return false;
    }
    let first = nb[0].to_ascii_lowercase();
    let limit = hb.len() - nb.len();
    let mut i = 0;
    while i <= limit {
        if hb[i].to_ascii_lowercase() == first && hb[i..i + nb.len()].eq_ignore_ascii_case(nb) {
            return true;
        }
        i += 1;
    }
    false
}

pub(super) fn freshness_bonus(freshness: &str) -> f64 {
    match freshness {
        "INSTANT" => 5.0,
        "HOT" => 4.0,
        "FRESH" => 2.0,
        "RECENT" => 0.0,
        "AFK" | "DND" | "OFFLINE" => -5.0,
        _ => -2.5,
    }
}

/// Pure power tier key (excludes freshness tiebreaker so an AFK BiS item keeps its S/GOD tier).
fn tier_key(it: &RankedTradeItem, sort_by: &str) -> f64 {
    tier_key_parts(
        sort_by,
        it.score,
        it.value_score,
        it.dps_pct,
        it.ehp_pct,
        it.ehp_inf,
        it.max_hit_pct,
        it.life_diff,
    )
}

#[allow(clippy::too_many_arguments)]
fn tier_key_parts(
    sort_by: &str,
    score: f64,
    value_score: f64,
    dps_pct: f64,
    ehp_pct: f64,
    ehp_inf: bool,
    max_hit_pct: f64,
    life_diff: f64,
) -> f64 {
    match sort_by {
        "dps" => dps_pct * 10.0 + score * 0.05,
        "value" => value_score,
        "ehp" => {
            let ehp = if ehp_inf { 500.0 } else { ehp_pct };
            ehp * 2.0 + max_hit_pct + life_diff * 0.15
        }
        _ => score,
    }
}

/// Sort key = pure power tier key + gentle freshness tiebreaker.
pub(super) fn sort_key(it: &RankedTradeItem, sort_by: &str) -> f64 {
    let base = tier_key(it, sort_by);
    let fb = it.base_score_parts.fresh_bonus;
    match sort_by {
        "dps" | "value" => base + fb * 0.05,
        "ehp" => base + fb * 0.1,
        _ => base + fb * 0.2,
    }
}

fn is_hard_equip_blocker(b: &str) -> bool {
    b.starts_with("!Needs Lv") || b.starts_with("!Can't equip") || b.contains("Spirit")
}

pub(super) fn slot_usable_for_focus(ev: &SlotEvaluation, focus_skill: Option<&str>) -> bool {
    if ev.decision != SlotDecision::Unusable {
        return true;
    }
    if let Some(focus) = focus_skill
        && !focus.eq_ignore_ascii_case("ehp")
    {
        let (_, _, dps_pct, dps_new) = extract_focus_dps(ev, Some(focus));
        if dps_new > 0.0 && dps_pct >= 0.0 && !ev.blockers.iter().any(|b| is_hard_equip_blocker(b))
        {
            return true;
        }
    }
    false
}

fn main_skill_label(ev: &SlotEvaluation) -> &str {
    ev.skills
        .iter()
        .find(|s| s.is_main)
        .map(|s| s.name.as_str())
        .unwrap_or("Main")
}

fn extract_focus_dps_with_main<'a>(
    ev: &'a SlotEvaluation,
    focus_skill: Option<&str>,
    main_name: &'a str,
) -> (&'a str, f64, f64, f64) {
    if let Some(focus) = focus_skill {
        if focus.eq_ignore_ascii_case("combo") {
            return (
                "Combo",
                ev.deltas.rotation_old_dps,
                ev.deltas.rotation_dps_pct,
                ev.deltas.rotation_new_dps,
            );
        }
        if focus.eq_ignore_ascii_case("ehp") {
            return (
                main_name,
                ev.deltas.old_dps,
                ev.deltas.dps_pct,
                ev.deltas.new_dps,
            );
        }
        if let Some(sk) = ev
            .skills
            .iter()
            .find(|s| s.name.eq_ignore_ascii_case(focus))
            .or_else(|| {
                ev.skills
                    .iter()
                    .find(|s| contains_ascii_ci_any(&s.name, focus))
            })
        {
            return (sk.name.as_str(), sk.base_dps, sk.dps_pct, sk.new_dps);
        }
    }
    (
        main_name,
        ev.deltas.old_dps,
        ev.deltas.dps_pct,
        ev.deltas.new_dps,
    )
}

fn extract_focus_dps(ev: &SlotEvaluation, focus_skill: Option<&str>) -> (String, f64, f64, f64) {
    let main_name = main_skill_label(ev);
    let (label, old_d, pct, new_d) = extract_focus_dps_with_main(ev, focus_skill, main_name);
    (label.to_string(), old_d, pct, new_d)
}

struct ItemParsedSignals {
    has_mana_on_kill: bool,
    has_mana_leech: bool,
    has_life_sustain: bool,
    has_armour_to_ele: bool,
    age_hours: Option<f64>,
    freshness: &'static str,
    fresh_bonus: f64,
    price_exalt: Option<f64>,
    price_raw_divines: Option<f64>,
}

struct ScoredSlotCandidate {
    option: TradeSlotOption,
    effective_decision: SlotDecision,
    focus_label: String,
    dps_old: f64,
    dps_new: f64,
    dps_pct: f64,
    ehp_pct: f64,
    ehp_inf: bool,
    max_hit_pct: f64,
    score: f64,
    value_score: f64,
    usable: bool,
    tier_key: f64,
}

fn score_slot_candidate(
    signals: &ItemParsedSignals,
    cmp: &ComparisonResult,
    ev: &SlotEvaluation,
    ctx: &RankContext<'_>,
) -> ScoredSlotCandidate {
    let main_name = main_skill_label(ev);
    let (focus_lbl_ref, dps_old, dps_pct, dps_new) =
        extract_focus_dps_with_main(ev, ctx.focus_skill, main_name);
    let focus_label = focus_lbl_ref.to_string();
    let main_label = main_name.to_string();
    let d = &ev.deltas;
    let ehp_gained_inf = d.new_ehp_inf && !d.old_ehp_inf;
    let ehp_pct = if ehp_gained_inf {
        150.0
    } else if d.old_ehp_inf && !d.new_ehp_inf {
        -100.0
    } else {
        d.ehp_pct
    };
    let max_hit_pct = if d.old_worst_max_hit > 1.0 {
        (d.new_worst_max_hit - d.old_worst_max_hit) / d.old_worst_max_hit * 100.0
    } else {
        0.0
    };

    // Resist cap progress (fixing uncapped resists is huge in PoE 2 campaign & endgame)
    let mut res_bonus = 0.0;
    let mut res_summary = String::new();
    for (label, old_r, new_r, old_cap_raw, new_cap_raw) in [
        (
            "Fire",
            d.old_fire_res,
            d.new_fire_res,
            d.fire_res_max_old,
            d.fire_res_max_new,
        ),
        (
            "Cold",
            d.old_cold_res,
            d.new_cold_res,
            d.cold_res_max_old,
            d.cold_res_max_new,
        ),
        (
            "Light",
            d.old_light_res,
            d.new_light_res,
            d.light_res_max_old,
            d.light_res_max_new,
        ),
        (
            "Chaos",
            d.old_chaos_res,
            d.new_chaos_res,
            d.chaos_res_max_old,
            d.chaos_res_max_new,
        ),
    ] {
        let old_cap = if old_cap_raw > 1.0 { old_cap_raw } else { 75.0 };
        let new_cap = if new_cap_raw > 1.0 { new_cap_raw } else { 75.0 };
        let diff = new_r - old_r;
        if diff.abs() >= 1.0 {
            if !res_summary.is_empty() {
                res_summary.push_str(" · ");
            }
            let _ = write!(res_summary, "{diff:+.0}% {label}");
            let old_eff = old_r.min(old_cap);
            let new_eff = new_r.min(new_cap);
            res_bonus += (new_eff - old_eff) * if label == "Chaos" { 0.35 } else { 0.45 };
        }
    }

    // Build-agnostic utility & QoL tiebreakers
    let mut qol_bonus = 0.0;
    let mut highlights: Vec<String> = Vec::with_capacity(4);
    if d.life >= 10.0 {
        qol_bonus += (d.life * 0.14).min(12.0);
    }
    let max_attr_delta = d.str_delta.max(d.dex_delta).max(d.int_delta);
    if max_attr_delta >= 4.0 {
        qol_bonus += (max_attr_delta * 0.25).min(5.0);
    }
    if d.move_speed_pct.abs() >= 1.0 {
        qol_bonus += d.move_speed_pct * 0.9;
    }
    if d.spirit.abs() >= 1.0 {
        qol_bonus += d.spirit * 0.5;
    }
    if signals.has_mana_on_kill || signals.has_mana_leech {
        qol_bonus += 4.0;
        highlights.push(if signals.has_mana_on_kill {
            "Mana on kill".to_string()
        } else {
            "Mana leech".to_string()
        });
    }
    if signals.has_life_sustain {
        qol_bonus += 2.0;
    }
    if d.old_armour > 500.0 && signals.has_armour_to_ele {
        qol_bonus += 6.0;
        highlights.push("Armour to Ele".to_string());
    }
    // Only credit empty sockets (filled rune sockets are already included in PoB DPS/EHP)
    if cmp.item_meta.props.empty_sockets > 0 {
        qol_bonus += (cmp.item_meta.props.empty_sockets as f64) * 3.5;
        highlights.push(format!("{} empty sock", cmp.item_meta.props.empty_sockets));
    }

    // Add top ranked affixes as concise highlights
    for a in ev.ranked_affixes.iter().take(2) {
        if a.priority >= 70 && highlights.len() < 3 {
            let short = if a.text.len() > 36 {
                format!("{}…", &a.text[..a.text.floor_char_boundary(35)])
            } else {
                a.text.clone()
            };
            highlights.push(short);
        }
    }

    let mut blockers: Vec<String> = Vec::with_capacity(ev.blockers.len());
    for b in &ev.blockers {
        blockers.push(b.trim_start_matches('!').trim().to_string());
    }
    let hard_equip_blocked = ev.blockers.iter().any(|b| is_hard_equip_blocker(b));
    let hard_unusable = !slot_usable_for_focus(ev, ctx.focus_skill);
    let blocker_penalty = if !ev.blockers.is_empty() {
        (ev.blockers.len() as f64) * 6.0
    } else {
        0.0
    };

    let guide_bonus = ev
        .guide_match
        .as_ref()
        .map(|gm| (gm.match_pct as f64 - 50.0) * 0.06)
        .unwrap_or(0.0);

    let w_dps = ctx.weights.dps.max(0.1);
    let w_ehp = ctx.weights.ehp.max(0.1);
    let w_max_hit = ctx.weights.max_hit.max(0.1);

    // Pure power score (excludes fresh_bonus so AFK BiS items keep their S/GOD tier)
    let mut score = if hard_unusable {
        -1000.0
    } else if ctx
        .focus_skill
        .is_some_and(|f| f.eq_ignore_ascii_case("ehp"))
        || ctx.sort_by == "ehp"
    {
        ehp_pct * 1.6 + max_hit_pct * 1.1 + dps_pct * 0.4 + res_bonus + qol_bonus + guide_bonus
            - blocker_penalty
    } else {
        dps_pct * w_dps
            + ehp_pct * w_ehp
            + max_hit_pct * w_max_hit
            + res_bonus
            + qol_bonus
            + guide_bonus
            - blocker_penalty
    };

    if !score.is_finite() {
        score = 0.0;
    }
    let score_r1 = round1(score);

    // Penalize/exclude unpriced items in Value/Ex (never fabricate a 1.0 Ex denominator!).
    let value_score = if hard_unusable {
        -1000.0
    } else if let Some(px) = signals.price_exalt.filter(|p| p.is_finite() && *p > 0.0) {
        let denom = px.max(0.5);
        if score_r1 > 0.0 {
            round2(score_r1 / denom.powf(0.65))
        } else {
            score_r1
        }
    } else {
        -1000.0
    };

    if blockers.is_empty() && signals.freshness == "STALE" {
        blockers.push("Stale listing".to_string());
    }

    let effective_decision = if hard_unusable {
        SlotDecision::Unusable
    } else if ev.decision == SlotDecision::Unusable {
        SlotDecision::Analyze
    } else {
        ev.decision
    };

    let mut skills: Vec<TradeSkillSnap> = Vec::with_capacity(ev.skills.len());
    for s in &ev.skills {
        if !s.name.is_empty() {
            skills.push(TradeSkillSnap {
                name: s.name.clone(),
                is_main: s.is_main,
                dps_old: round1(s.base_dps),
                dps_new: round1(s.new_dps),
                dps_pct: round1(s.dps_pct),
            });
        }
    }

    let base_score_parts = BaseScoreParts {
        ehp_pct: round1(ehp_pct),
        ehp_inf: ehp_gained_inf,
        max_hit_pct: round1(max_hit_pct),
        res_bonus: round2(res_bonus),
        qol_bonus: round2(qol_bonus),
        guide_bonus: round2(guide_bonus),
        fresh_bonus: round2(signals.fresh_bonus),
        blocker_penalty: round2(blocker_penalty),
        price_exalt: signals.price_exalt,
        price_raw_divines: signals.price_raw_divines,
        weights: ScoreWeightsSnap {
            dps: w_dps,
            ehp: w_ehp,
            max_hit: w_max_hit,
        },
        unusable: ev.decision == SlotDecision::Unusable,
        hard_equip_blocked,
        freshness: signals.freshness.to_string(),
        age_hours: signals.age_hours,
        main_label,
        main_dps_old: round1(d.old_dps),
        main_dps_new: round1(d.new_dps),
        main_dps_pct: round1(d.dps_pct),
        combo_dps_old: round1(d.rotation_old_dps),
        combo_dps_new: round1(d.rotation_new_dps),
        combo_dps_pct: round1(d.rotation_dps_pct),
    };

    let life_diff = d.life.round();
    let dps_pct_r1 = round1(dps_pct);
    let ehp_pct_r1 = round1(ehp_pct);
    let max_hit_pct_r1 = round1(max_hit_pct);
    let tk = tier_key_parts(
        ctx.sort_by,
        score_r1,
        value_score,
        dps_pct_r1,
        ehp_pct_r1,
        ehp_gained_inf,
        max_hit_pct_r1,
        life_diff,
    );

    let option = TradeSlotOption {
        slot: ev.slot.clone(),
        decision: ev.decision,
        verdict: ev.verdict,
        life_diff,
        res_summary,
        guide_pct: ev.guide_match.as_ref().map(|g| g.match_pct as f64),
        highlights,
        blockers,
        breakage: ev.breakage.clone(),
        skills,
        base_score_parts,
    };

    ScoredSlotCandidate {
        option,
        effective_decision,
        focus_label,
        dps_old: round1(dps_old),
        dps_new: round1(dps_new),
        dps_pct: dps_pct_r1,
        ehp_pct: ehp_pct_r1,
        ehp_inf: ehp_gained_inf,
        max_hit_pct: max_hit_pct_r1,
        score: score_r1,
        value_score,
        usable: !hard_unusable,
        tier_key: tk,
    }
}

pub(super) fn detect_sustain_mods(raw_text: &str) -> (bool, bool, bool) {
    let mut mana_on_kill = false;
    let mut mana_leech = false;
    let mut life_sustain = false;
    for line in raw_text.lines() {
        let l = line.trim();
        if contains_ascii_ci(l, "mana per enemy killed") {
            mana_on_kill = true;
        }
        if contains_ascii_ci(l, "life per enemy killed") {
            life_sustain = true;
        }
        if contains_ascii_ci(l, "leech") && !contains_ascii_ci(l, "cannot leech") {
            if contains_ascii_ci(l, "mana") {
                mana_leech = true;
            }
            if contains_ascii_ci(l, "life") {
                life_sustain = true;
            }
        }
    }
    (mana_on_kill, mana_leech, life_sustain)
}

pub(super) fn score_waystone_trade_item(
    item: TradeItemInput,
    cmp: &ComparisonResult,
    ws: &crate::types::WaystoneReport,
    weights_snap: &ScoreWeightsSnap,
    ctx: &RankContext<'_>,
) -> RankedTradeItem {
    let (age_hours, freshness_str) = parse_age_hours_static(&item.age_text, &item.online_status);
    let freshness = freshness_str.to_string();
    let fresh_bonus = freshness_bonus(freshness_str);
    let (price_exalt, price_raw_divines) =
        parse_price_exalt_with_rates(&item.price_text, ctx.div_rate, ctx.chaos_rate);

    let mut blockers: Vec<String> = Vec::new();
    let mut warn_count = 0usize;
    for m in &ws.mods {
        if m.severity == WaystoneSeverity::Brick {
            let entry = if !m.reason.is_empty() {
                format!("{} ({})", m.text, m.reason)
            } else {
                m.text.clone()
            };
            blockers.push(entry);
        } else if m.severity == WaystoneSeverity::Warn {
            warn_count += 1;
            if blockers.len() < 4 {
                blockers.push(m.text.clone());
            }
        }
    }

    let mut highlights: Vec<String> = Vec::with_capacity(4);
    if ws.tier > 0 {
        highlights.push(format!("T{} (Area Lv {})", ws.tier, ws.area_level));
    }
    if ws.item_rarity_pct > 0 {
        highlights.push(format!("+{}% IIR", ws.item_rarity_pct));
    }
    if ws.pack_size_pct > 0 {
        highlights.push(format!("+{}% Pack", ws.pack_size_pct));
    }
    if ws.waystone_drop_pct > 0 {
        highlights.push(format!("+{}% Waystones", ws.waystone_drop_pct));
    }
    if highlights.is_empty() && !ws.summary.is_empty() {
        highlights.push(ws.summary.clone());
    }

    let unusable = ws.decision == SlotDecision::Unusable;
    let blocker_penalty = if unusable {
        (blockers.len().max(1) as f64) * 10.0
    } else {
        (warn_count as f64) * 6.0
    };
    let pre_penalty_juice = (ws.item_rarity_pct as f64) * 0.20
        + (ws.pack_size_pct as f64) * 0.55
        + (ws.waystone_drop_pct as f64) * 0.08
        + (ws.tier.max(0) as f64) * 1.2
        + if ws.decision == SlotDecision::Good {
            15.0
        } else {
            0.0
        };
    let juice_score = pre_penalty_juice - blocker_penalty;
    let score = if unusable {
        -1000.0
    } else {
        round1(juice_score)
    };
    let value_score = if unusable {
        -1000.0
    } else if let Some(px) = price_exalt.filter(|p| p.is_finite() && *p > 0.0) {
        let denom = px.max(0.5);
        if score > 0.0 {
            round2(score / denom.powf(0.65))
        } else {
            score
        }
    } else {
        -1000.0
    };

    let slot = if ws.tier > 0 {
        format!("Waystone T{}", ws.tier)
    } else {
        "Waystone".to_string()
    };
    let display_name = if !item.name.is_empty() {
        item.name
    } else if !ws.name.is_empty() {
        ws.name.clone()
    } else {
        cmp.item_meta.item_name.clone()
    };
    let display_base = if !item.base.is_empty() {
        item.base
    } else {
        cmp.item_meta.base_name.clone()
    };

    RankedTradeItem {
        id: item.id,
        rank: 0,
        tier: TradeTier::Skip,
        score,
        value_score,
        name: display_name,
        base: display_base,
        rarity: cmp.item_meta.rarity,
        slot,
        price_text: item.price_text,
        price_exalt,
        seller: item.seller,
        age_text: item.age_text,
        age_hours,
        freshness: freshness.clone(),
        online_status: item.online_status,
        decision: ws.decision,
        verdict: ws.verdict.into(),
        focus_label: "Waystone".to_string(),
        dps_old: 0.0,
        dps_new: 0.0,
        dps_pct: 0.0,
        ehp_pct: 0.0,
        ehp_inf: false,
        max_hit_pct: 0.0,
        life_diff: 0.0,
        armour_item: 0.0,
        res_summary: ws.summary.clone(),
        guide_pct: None,
        highlights,
        blockers,
        breakage: None,
        skills: Vec::new(),
        base_score_parts: BaseScoreParts {
            ehp_pct: 0.0,
            ehp_inf: false,
            max_hit_pct: 0.0,
            res_bonus: 0.0,
            qol_bonus: round2(pre_penalty_juice),
            guide_bonus: 0.0,
            fresh_bonus: round2(fresh_bonus),
            blocker_penalty: round2(blocker_penalty),
            price_exalt,
            price_raw_divines,
            weights: weights_snap.clone(),
            unusable,
            hard_equip_blocked: unusable,
            freshness,
            age_hours,
            main_label: "Waystone".to_string(),
            main_dps_old: 0.0,
            main_dps_new: 0.0,
            main_dps_pct: 0.0,
            combo_dps_old: 0.0,
            combo_dps_new: 0.0,
            combo_dps_pct: 0.0,
        },
        slot_options: Vec::new(),
        ok: true,
        error: None,
    }
}

pub(super) fn score_trade_item(
    item: TradeItemInput,
    raw_text: &str,
    cmp: &ComparisonResult,
    ctx: &RankContext<'_>,
) -> RankedTradeItem {
    let (has_mana_on_kill, has_mana_leech, has_life_sustain) = detect_sustain_mods(raw_text);
    let has_armour_to_ele = cmp.slots.iter().any(|ev| ev.deltas.old_armour > 500.0)
        && contains_ascii_ci(raw_text, "applies to elemental damage");
    let (age_hours, freshness_str) = parse_age_hours_static(&item.age_text, &item.online_status);
    let fresh_bonus = freshness_bonus(freshness_str);
    let (price_exalt, price_raw_divines) =
        parse_price_exalt_with_rates(&item.price_text, ctx.div_rate, ctx.chaos_rate);
    let signals = ItemParsedSignals {
        has_mana_on_kill,
        has_mana_leech,
        has_life_sustain,
        has_armour_to_ele,
        age_hours,
        freshness: freshness_str,
        fresh_bonus,
        price_exalt,
        price_raw_divines,
    };

    let mut candidates: Vec<ScoredSlotCandidate> = Vec::with_capacity(cmp.slots.len());
    for ev in &cmp.slots {
        candidates.push(score_slot_candidate(&signals, cmp, ev, ctx));
    }

    let best_idx = candidates
        .iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| {
            a.usable
                .cmp(&b.usable)
                .then_with(|| a.tier_key.total_cmp(&b.tier_key))
                .then_with(|| a.score.total_cmp(&b.score))
        })
        .map(|(i, _)| i)
        .unwrap_or(0);

    let (best, slot_options) = if candidates.len() > 1 {
        let mut opts = Vec::with_capacity(candidates.len());
        let mut best_cand: Option<ScoredSlotCandidate> = None;
        for (i, c) in candidates.into_iter().enumerate() {
            if i == best_idx {
                opts.push(c.option.clone());
                best_cand = Some(c);
            } else {
                opts.push(c.option);
            }
        }
        (best_cand.expect("non-empty candidates"), opts)
    } else {
        (candidates.swap_remove(best_idx), Vec::new())
    };

    let display_name = if !item.name.is_empty() {
        item.name
    } else if !cmp.item_meta.item_name.is_empty() {
        cmp.item_meta.item_name.clone()
    } else {
        item.base.clone()
    };
    let display_base = if !item.base.is_empty() {
        item.base
    } else {
        cmp.item_meta.base_name.clone()
    };

    let price_exalt = best.option.base_score_parts.price_exalt;
    let age_hours = best.option.base_score_parts.age_hours;
    let freshness = best.option.base_score_parts.freshness.clone();

    RankedTradeItem {
        id: item.id,
        rank: 0,
        tier: TradeTier::Skip,
        score: best.score,
        value_score: best.value_score,
        name: display_name,
        base: display_base,
        rarity: cmp.item_meta.rarity,
        slot: best.option.slot,
        price_text: item.price_text,
        price_exalt,
        seller: item.seller,
        age_text: item.age_text,
        age_hours,
        freshness,
        online_status: item.online_status,
        decision: best.effective_decision,
        verdict: best.option.verdict,
        focus_label: best.focus_label,
        dps_old: best.dps_old,
        dps_new: best.dps_new,
        dps_pct: best.dps_pct,
        ehp_pct: best.ehp_pct,
        ehp_inf: best.ehp_inf,
        max_hit_pct: best.max_hit_pct,
        life_diff: best.option.life_diff,
        armour_item: cmp.item_meta.props.armour.round(),
        res_summary: best.option.res_summary,
        guide_pct: best.option.guide_pct,
        highlights: best.option.highlights,
        blockers: best.option.blockers,
        breakage: best.option.breakage,
        skills: best.option.skills,
        base_score_parts: best.option.base_score_parts,
        slot_options,
        ok: true,
        error: None,
    }
}

fn qualifies_god_tier(
    it: &RankedTradeItem,
    power_idx: usize,
    k: f64,
    top_key: f64,
    runner_up_key: Option<f64>,
    sort_by: &str,
) -> bool {
    if power_idx > 2 || it.base_score_parts.blocker_penalty > 0.0 || it.score <= 0.0 || k <= 0.0 {
        return false;
    }
    if power_idx == 2 && k < top_key * 0.95 {
        return false;
    }
    let strong_upgrade = match sort_by {
        "dps" => it.dps_pct >= 20.0,
        "ehp" => it.ehp_inf || it.ehp_pct >= 22.0,
        _ => {
            it.score >= 35.0
                || it.dps_pct >= 20.0
                || it.ehp_pct >= 20.0
                || it.ehp_inf
                || (it.dps_pct >= 12.0 && it.ehp_pct >= 10.0)
        }
    };
    if !strong_upgrade {
        return false;
    }
    let dominant_outlier = match runner_up_key {
        Some(ru) if ru > 0.0 => k >= ru * 1.25 && (k - ru) >= 10.0,
        Some(ru) => k >= 35.0 && (k - ru) >= 15.0,
        None => false,
    };
    let massive_upgrade = match sort_by {
        "dps" => it.dps_pct >= 35.0,
        "ehp" => it.ehp_inf || it.ehp_pct >= 30.0,
        _ => {
            it.score >= 55.0
                || it.ehp_inf
                || it.dps_pct >= 35.0
                || it.ehp_pct >= 30.0
                || (it.dps_pct >= 25.0 && it.ehp_pct >= 12.0)
        }
    };
    dominant_outlier || massive_upgrade
}

pub(super) fn assign_tiers(items: &mut [RankedTradeItem], sort_by: &str) {
    let min_viable_key = match sort_by {
        "dps" => -15.0,
        "ehp" => -10.0,
        _ => -5.0,
    };

    // Preserve display rank from sort_key order, defaulting all items to SKIP
    let mut viable: Vec<(usize, f64)> = Vec::new();
    for (i, it) in items.iter_mut().enumerate() {
        it.rank = i + 1;
        it.tier = TradeTier::Skip;
        let k = tier_key(it, sort_by);
        if it.ok && it.decision != SlotDecision::Unusable && k > min_viable_key {
            viable.push((i, k));
        }
    }

    // Compute top_key, runner_up_key, and GOD/S/A/B/C eligibility from pure tier_key descending
    // (excluding fresh_bonus so an AFK #1 power outlier is never demoted or compared against itself)
    viable.sort_by(|&(ia, ka), &(ib, kb)| {
        kb.total_cmp(&ka)
            .then_with(|| items[ib].score.total_cmp(&items[ia].score))
            .then_with(|| ia.cmp(&ib))
    });

    let viable_count = viable.len();
    if viable_count == 0 {
        return;
    }

    let s_cap = (((viable_count as f64) * 0.16).ceil() as usize).clamp(1, 5);
    let a_cap = s_cap + (((viable_count as f64) * 0.25).ceil() as usize).clamp(1, 10);
    let b_cap = a_cap + (((viable_count as f64) * 0.35).ceil() as usize).clamp(1, 18);

    let top_key = viable[0].1;
    // Compare #1 against #2 (or next lower item if #1 and #2 are near-tied) for outlier dominance;
    // guard top_key <= 0 so `top_key * 0.95` never flips sign above `top_key`.
    let runner_up_key = if top_key > 0.0 {
        viable
            .iter()
            .skip(1)
            .map(|&(_, k)| k)
            .find(|&v| v < top_key * 0.95)
            .or_else(|| viable.get(1).map(|&(_, k)| k))
    } else {
        viable.get(1).map(|&(_, k)| k)
    };
    let s_band = if top_key > 0.0 && top_key < 1.0 {
        (top_key * 0.25).max(0.01)
    } else {
        (top_key.abs() * 0.20).max(10.0)
    };
    let s_floor = if top_key <= 0.0 {
        f64::INFINITY
    } else if top_key < 1.0 {
        (top_key - s_band).max(top_key * 0.5)
    } else {
        (top_key - s_band).max(1.0)
    };

    for (pos, &(idx, k)) in viable.iter().enumerate() {
        let power_idx = pos + 1;
        let it = &mut items[idx];
        if qualifies_god_tier(it, power_idx, k, top_key, runner_up_key, sort_by) {
            it.tier = TradeTier::God;
        } else if power_idx <= s_cap && k >= s_floor {
            it.tier = TradeTier::S;
        } else if power_idx <= a_cap && k >= 0.0 {
            it.tier = TradeTier::A;
        } else if power_idx <= b_cap {
            it.tier = TradeTier::B;
        } else {
            it.tier = TradeTier::C;
        }
    }
}
