use crate::craft::{
    AffixSlot, CraftItemState, DeterministicCraftReport, EssenceTier, ItemRarity,
    NextMoveRecommendation, PreLockCheckItem, ProfitCraftReport, ProfitCraftVerdict,
    ResolvedCraftMod, WeightProvenance,
};
use crate::types::ModRemovalDelta;
use crate::ui::format::{fmt_num, fmt_pct};
use std::collections::HashMap;

/// Pure, sortable risk entry combining a `ResolvedCraftMod` with its PoB 2 Leave-One-Mod-Out delta.
#[derive(Debug, Clone)]
pub(crate) struct RankedModRisk {
    pub mod_index: usize,
    pub slot: AffixSlot,
    pub line: String,
    pub tier_rank: Option<u8>,
    pub tier_ilvl: Option<u8>,
    pub is_fractured: bool,
    pub is_desecrated: bool,
    pub is_unrevealed_desecrated: bool,
    pub is_bloodmarked: bool,
    pub is_whittle_target: bool,
    pub has_pob_delta: bool,
    pub dps_delta_pct: f64,
    pub ehp_delta_pct: f64,
    pub max_hit_delta: f64,
    pub res_uncapped: Vec<String>,
    pub loss_score: f64,
    pub role_label: &'static str,
    pub role_css: &'static str,
    pub row_risk_css: &'static str,
}

#[inline]
pub(super) fn sanitize_f64(v: f64) -> f64 {
    if v.is_finite() { v } else { 0.0 }
}

/// Sorts explicit modifiers from **Safest → Costliest to Lose** (with permanently locked
/// Fractured mods placed after removable mods) and assigns clean plain-text role flags
/// (`Locked`, `⚠ Whittle`, `Whittle`, `★ Keep`, `Caution`, `Safe`) — zero redundant `Uncaps Res`
/// text when the PoB delta already reports `Uncaps <Elem>`.
pub(crate) fn rank_mod_risks(report: &DeterministicCraftReport) -> Vec<RankedModRisk> {
    let mut rows: Vec<RankedModRisk> = report
        .item
        .explicit_mods
        .iter()
        .map(|m| {
            let delta = find_mod_removal_delta(&report.mod_removal_risks, m);
            let is_whittle_target = report.craftable
                && report.item.rarity == ItemRarity::Rare
                && !report.whittling.blocked_by_unrevealed_desecrated
                && report.whittling.target_indices.contains(&m.index);
            let (has_pob_delta, dps_pct, ehp_pct, max_hit, res_uncapped) = match delta {
                Some(d) => (
                    true,
                    sanitize_f64(d.dps_delta_pct),
                    sanitize_f64(d.ehp_delta_pct),
                    sanitize_f64(d.max_hit_delta),
                    d.res_uncapped.clone(),
                ),
                None => (false, 0.0, 0.0, 0.0, Vec::new()),
            };
            let dps_loss = (-dps_pct).max(0.0);
            let ehp_loss = (-ehp_pct).max(0.0);
            let mh_loss = (-max_hit).max(0.0) / 100.0;
            let uncap_penalty = (res_uncapped.len() as f64) * 50.0;
            let loss_score = dps_loss + ehp_loss + mh_loss + uncap_penalty;

            RankedModRisk {
                mod_index: m.index,
                slot: m.slot,
                line: m.line.clone(),
                tier_rank: m.tier_rank,
                tier_ilvl: m.tier_ilvl,
                is_fractured: m.is_fractured,
                is_desecrated: m.is_desecrated,
                is_unrevealed_desecrated: m.is_unrevealed_desecrated,
                is_bloodmarked: m.is_bloodmarked,
                is_whittle_target,
                has_pob_delta,
                dps_delta_pct: dps_pct,
                ehp_delta_pct: ehp_pct,
                max_hit_delta: max_hit,
                res_uncapped,
                loss_score,
                role_label: "",
                role_css: "",
                row_risk_css: "risk-safe",
            }
        })
        .collect();

    rows.sort_by(|a, b| {
        a.is_fractured
            .cmp(&b.is_fractured)
            .then_with(|| a.loss_score.total_cmp(&b.loss_score))
            .then_with(|| {
                a.tier_ilvl
                    .unwrap_or(u8::MAX)
                    .cmp(&b.tier_ilvl.unwrap_or(u8::MAX))
            })
            .then_with(|| a.mod_index.cmp(&b.mod_index))
    });

    let top_removable_idx = rows
        .iter()
        .enumerate()
        .filter(|(_, r)| !r.is_fractured && r.has_pob_delta && r.loss_score >= 3.0)
        .max_by(|(_, a), (_, b)| a.loss_score.total_cmp(&b.loss_score))
        .map(|(i, _)| i);

    for (idx, r) in rows.iter_mut().enumerate() {
        let high_loss = r.dps_delta_pct <= -8.0
            || r.ehp_delta_pct <= -8.0
            || r.max_hit_delta <= -500.0;
        let med_loss = r.dps_delta_pct <= -2.0
            || r.ehp_delta_pct <= -2.0
            || r.max_hit_delta <= -150.0;

        let (lbl, flag_css, row_css) = if r.is_fractured {
            ("Locked", "locked", "risk-locked")
        } else if !r.res_uncapped.is_empty() {
            // Delta column already displays "Uncaps Fire/Cold/Light", so NEVER duplicate "Uncaps Res"!
            if r.is_whittle_target {
                ("⚠ Whittle", "keep", "risk-protect")
            } else {
                ("★ Keep", "keep", "risk-protect")
            }
        } else if r.is_whittle_target {
            if high_loss {
                ("⚠ Whittle", "keep", "risk-protect")
            } else {
                ("Whittle", "whittle", "risk-whittle")
            }
        } else if high_loss || top_removable_idx == Some(idx) {
            ("★ Keep", "keep", "risk-protect")
        } else if med_loss {
            ("Caution", "caution", "risk-caution")
        } else if r.has_pob_delta {
            ("Safe", "safe", "risk-safe")
        } else if r.is_unrevealed_desecrated {
            ("Unrev", "whittle", "risk-whittle")
        } else {
            ("", "", "risk-safe")
        };
        r.role_label = lbl;
        r.role_css = flag_css;
        r.row_risk_css = row_css;
    }

    rows
}

fn find_mod_removal_delta<'a>(
    risks: &'a [ModRemovalDelta],
    m: &ResolvedCraftMod,
) -> Option<&'a ModRemovalDelta> {
    risks
        .iter()
        .find(|d| d.mod_index == m.index)
        .or_else(|| {
            let trimmed = m.line.trim();
            (!trimmed.is_empty()).then(|| risks.iter().find(|d| d.mod_line.trim() == trimmed))?
        })
}

pub(super) fn essence_tier_label(tier: EssenceTier) -> &'static str {
    match tier {
        EssenceTier::Lesser => "Lesser",
        EssenceTier::Normal => "Normal",
        EssenceTier::Greater => "Greater",
        EssenceTier::Perfect => "Perfect",
        EssenceTier::Corrupted => "Corrupted",
    }
}

pub(super) fn slot_short_code(slot: AffixSlot) -> (&'static str, Option<&'static str>) {
    match slot {
        AffixSlot::Prefix => ("PRE", Some("affix-pre")),
        AffixSlot::Suffix => ("SUF", Some("affix-suf")),
        AffixSlot::Corrupted => ("COR", None),
        AffixSlot::Unknown => ("MOD", None),
    }
}

fn format_res_uncapped_label(res_uncapped: &[String]) -> String {
    if res_uncapped.len() == 1 {
        format!("Uncaps {}", res_uncapped[0])
    } else {
        let short: Vec<String> = res_uncapped
            .iter()
            .map(|s| s.chars().take(1).collect())
            .collect();
        format!("Uncaps {}", short.join("/"))
    }
}

fn delta_tone_class(val: f64, neg_threshold: f64, warn_threshold: f64) -> &'static str {
    if val <= neg_threshold {
        "diff-neg"
    } else if val < warn_threshold {
        "diff-warn"
    } else {
        "diff-pos"
    }
}

fn signed_max_hit_label(max_hit_delta: f64) -> String {
    let sign = if max_hit_delta > 0.0 { "+" } else { "-" };
    format!("{sign}{} MH", fmt_num(max_hit_delta.abs()))
}

pub(super) fn format_compact_delta(r: &RankedModRisk) -> (String, &'static str) {
    if !r.has_pob_delta {
        return if r.is_unrevealed_desecrated {
            ("Unrevealed".to_string(), "diff-warn")
        } else {
            ("–".to_string(), "diff-zero")
        };
    }
    if !r.res_uncapped.is_empty() {
        let res_txt = format_res_uncapped_label(&r.res_uncapped);
        if r.dps_delta_pct <= -1.0 {
            return (
                format!("{res_txt} · {} DPS", fmt_pct(r.dps_delta_pct)),
                "diff-neg",
            );
        }
        return (res_txt, "diff-warn");
    }

    let mut parts = Vec::new();
    let show_dps = r.dps_delta_pct.abs() >= 0.1
        && (r.ehp_delta_pct.abs() < 5.0 || r.dps_delta_pct.abs() >= 1.0);
    let show_ehp = r.ehp_delta_pct.abs() >= 0.1
        && (r.dps_delta_pct.abs() < 5.0 || r.ehp_delta_pct.abs() >= 1.0);
    if show_dps {
        parts.push(format!("{} DPS", fmt_pct(r.dps_delta_pct)));
    }
    if show_ehp {
        parts.push(format!("{} EHP", fmt_pct(r.ehp_delta_pct)));
    }
    if parts.is_empty() && r.max_hit_delta.abs() >= 10.0 {
        parts.push(signed_max_hit_label(r.max_hit_delta));
    }
    if parts.is_empty() {
        return ("~0%".to_string(), "diff-pos");
    }
    let cls = if r.max_hit_delta <= -150.0 {
        "diff-neg"
    } else {
        delta_tone_class(r.dps_delta_pct.min(r.ehp_delta_pct), -2.0, -0.1)
    };
    (parts.join(" · "), cls)
}

/// Single dominant headline delta for the expanded Mod Risk Ladder top line
/// (where line 2 already lists full `DPS · EHP · Max Hit`).
pub(super) fn format_headline_delta(r: &RankedModRisk) -> (String, &'static str) {
    if !r.has_pob_delta {
        return format_compact_delta(r);
    }
    if !r.res_uncapped.is_empty() {
        let res_txt = format_res_uncapped_label(&r.res_uncapped);
        let cls = if r.dps_delta_pct <= -2.0 {
            "diff-neg"
        } else {
            "diff-warn"
        };
        return (res_txt, cls);
    }
    let dps_abs = r.dps_delta_pct.abs();
    let ehp_abs = r.ehp_delta_pct.abs();
    if dps_abs >= 0.1 && dps_abs >= ehp_abs {
        (
            format!("{} DPS", fmt_pct(r.dps_delta_pct)),
            delta_tone_class(r.dps_delta_pct, -2.0, -0.1),
        )
    } else if ehp_abs >= 0.1 {
        (
            format!("{} EHP", fmt_pct(r.ehp_delta_pct)),
            delta_tone_class(r.ehp_delta_pct, -2.0, -0.1),
        )
    } else if r.max_hit_delta.abs() >= 10.0 {
        (
            signed_max_hit_label(r.max_hit_delta),
            delta_tone_class(r.max_hit_delta, -150.0, 0.0),
        )
    } else {
        ("~0%".to_string(), "diff-pos")
    }
}

pub(super) fn short_prelock_pill_text(item: &PreLockCheckItem) -> String {
    let low = item.label.to_ascii_lowercase();
    let icon = if item.passed { "✓" } else { "!" };
    if low.contains("quality") {
        let pct = item
            .label
            .split('(')
            .nth(1)
            .and_then(|s| s.strip_suffix(')'))
            .unwrap_or("20%");
        let num = pct.trim_end_matches('%');
        format!("{icon} Q{num}")
    } else if low.contains("rune") {
        format!("{icon} Runes")
    } else if low.contains("socket") {
        format!("{icon} Sockets")
    } else if low.contains("anoint") {
        format!("{icon} Anoint")
    } else {
        format!("{icon} {}", item.label)
    }
}

/// Concise compact status string dropping redundant `1/3P · 1/3S open` and `iLv N` already shown
/// in `.item-props` right above; preserves asymmetric base caps (e.g. `Craftable · 4P/2S Dusk`).
pub(crate) fn format_compact_craft_status(report: &DeterministicCraftReport) -> (String, &'static str) {
    if !report.craftable {
        return (report.status_label.clone(), "locked");
    }
    let (rp, rs) = effective_rare_caps(&report.item);
    if rp != 3 || rs != 3 {
        let short_base = report
            .item
            .base_name
            .split_whitespace()
            .next()
            .unwrap_or(&report.item.base_name);
        (format!("Craftable · {rp}P/{rs}S {short_base}"), "ok")
    } else {
        ("Craftable".to_string(), "ok")
    }
}

fn effective_rare_caps(item: &CraftItemState) -> (u8, u8) {
    if item.rare_max_prefixes > 0 || item.rare_max_suffixes > 0 {
        (item.rare_max_prefixes, item.rare_max_suffixes)
    } else {
        (item.max_prefixes, item.max_suffixes)
    }
}

pub(super) fn compact_hit_column(mv: &NextMoveRecommendation) -> String {
    let lo = (mv.hit_prob_low * 100.0).clamp(0.0, 100.0);
    let hi = (mv.hit_prob_high * 100.0).clamp(0.0, 100.0);
    let mid = (mv.hit_prob_mid * 100.0).clamp(0.0, 100.0);
    if mv.provenance == WeightProvenance::Deterministic || (hi - lo).abs() < 0.8 {
        if mid >= 99.5 {
            "100%".to_string()
        } else if mid >= 10.0 {
            format!("{mid:.0}%")
        } else {
            format!("{mid:.1}%")
        }
    } else {
        format!("{lo:.0}–{hi:.0}%")
    }
}

pub(super) fn short_risk_cue(risk_note: &str) -> Option<&'static str> {
    let low = risk_note.to_ascii_lowercase();
    if low.contains("upgrades normal") && low.contains("to rare") {
        Some("Normal to Rare")
    } else if low.contains("upgrades normal") && low.contains("to magic") {
        Some("Normal to Magic")
    } else if low.contains("upgrades magic") {
        Some("Magic to Rare")
    } else if low.contains("adds 2") {
        Some("Safe (+2)")
    } else if low.starts_with("safe") || low.starts_with("✓ safe") {
        Some("Safe")
    } else if low.contains("removes lowest") || low.contains("whittl") {
        Some("Whittles low iLv")
    } else if low.contains("removes 1 of") {
        Some("Tie remove")
    } else if low.contains("removes 1 random") {
        Some("Swaps 1 mod")
    } else {
        None
    }
}

/// Detects a shared target summary across Top Next Moves so Compact Craft prints `Targets: ...`
/// ONCE under the section header instead of repeating it on every row.
pub(crate) fn extract_shared_move_targets(moves: &[&NextMoveRecommendation]) -> Option<String> {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for mv in moves {
        let g = mv.gain_note.trim();
        if !g.is_empty() {
            *counts.entry(g).or_insert(0) += 1;
        }
    }
    counts
        .into_iter()
        .filter(|(_, c)| *c >= 2)
        .max_by_key(|(_, c)| *c)
        .map(|(s, _)| s.to_string())
}

/// Returns `true` only when the compact Craft view has a non-default status worth dedicating a row
/// to (locked/Corrupted/Sanctified/Unique or asymmetric affix cap like `4P/2S Dusk`).
pub(crate) fn compact_craft_needs_status_bar(report: &DeterministicCraftReport) -> bool {
    if !report.craftable {
        return true;
    }
    let (rp, rs) = effective_rare_caps(&report.item);
    rp != 3 || rs != 3
}

/// Returns `true` when the `Est.` provenance pill should be shown next to `Profit`.
/// Hidden on `NegativeEv` / `Unavailable` where every move already loses Exalts and no Trade2
/// check is needed (so users are not misled into thinking live pricing failed).
pub(crate) fn profit_header_shows_est_pill(prep: &ProfitCraftReport) -> bool {
    prep.probes_completed == 0
        && !matches!(
            prep.verdict,
            ProfitCraftVerdict::NegativeEv | ProfitCraftVerdict::Unavailable
        )
}

pub(super) fn condense_compact_action_label(label: &str) -> String {
    label
        .replace("Exalted Orb + Omen of ", "Exalt + ")
        .replace("Greater Exaltation", "Greater Exalt Omen")
}

pub(super) fn item_can_be_locked(item: &CraftItemState) -> bool {
    !item.corrupted && !item.sanctified && !item.mirrored && !item.unidentified
}

pub(super) fn compact_pre_vaal_should_show(item: &CraftItemState) -> bool {
    item_can_be_locked(item)
        && matches!(item.rarity, ItemRarity::Rare | ItemRarity::Unique)
        && (item.open_prefixes + item.open_suffixes == 0 || item.explicit_mods.len() >= 5)
}
