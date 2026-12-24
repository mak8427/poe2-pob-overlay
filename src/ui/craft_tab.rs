//! Native in-game GTK4 `⚒ Craft` inspector & in-place expandable Craft Bench.
//!
//! Operates in two modes inside the same Wayland `Layer::Overlay` HUD window:
//! 1. **Compact (`510px`, `KeyboardMode::None`)**: instant status strip, destructive safety
//!    guards, deterministic Whittling & Fracturing Orb odds, PoB 2 Leave-One-Mod-Out risk
//!    ladder (Cheapest → Costliest to lose), ranked Top 3 Next Moves, 4-point Pre-Lock guard,
//!    and top Essences.
//! 2. **Expanded Craft Bench (`~840px × 68%h`, auto-pinned)**: 4 sub-tabs — Mod Pool Explorer
//!    with filter pills & live search (`KeyboardMode::OnDemand` ONLY when focused on Pool),
//!    Essences & Guarantees, 2-column Full Risk & Next-Move Audit, and 2-Tier Crafting Wallet.

use crate::craft::{
    AffixSlot, BudgetMode, DeterministicCraftReport, EssenceGuaranteeView, EssenceTier,
    ModPoolKind, NextMoveRecommendation, PoolEntryView, PreLockCheckItem, ResolvedCraftMod,
    SafetySeverity, SafetyWarning, WalletState, WalletValuationMode, WeightProvenance,
    WhittlingAssessment,
};
use crate::types::{ComparisonResult, ModRemovalDelta};
use crate::ui::OverlayUi;
use crate::ui::format::{clear_box, fmt_num, fmt_pct, format_price_ex, rule};
use crate::ui::scaling::{MonitorMetrics, scale_px};
use crate::ui::tabs::{build_base_hint_strip, should_show_base_craft_hint};
use crate::ui::tooltip::TooltipManager;
use crate::ui::tooltip_content::{
    RichTooltip, explain_base_craft_hint, explain_craft_expand_button, explain_essence_guarantee,
    explain_fracture_odds, explain_mod_risk_row, explain_next_craft_move, explain_pool_entry,
    explain_pre_lock_item, explain_safety_warning, explain_wallet_mode, explain_whittling_target,
};
use gtk4::glib;
use gtk4::pango::EllipsizeMode;
use gtk4::prelude::*;
use gtk4::{
    Align, Box as GtkBox, Button, Entry, EventControllerFocus, FlowBox, Label, Orientation,
    PolicyType, ScrolledWindow, SelectionMode,
};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

/// Cap rendered pool rows so GTK4 layout & paint stays `< 5 ms` even on huge weapon pools.
const MAX_POOL_ROWS: usize = 120;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum CraftSubTab {
    #[default]
    Pool,
    Essences,
    Audit,
    Wallet,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum CraftPoolFilter {
    #[default]
    All,
    Prefix,
    Suffix,
    Bloodmarked,
    Desecrated,
}

#[derive(Debug, Default)]
pub(crate) struct CraftUiState {
    pub expanded: bool,
    pub sub_tab: CraftSubTab,
    pub pool_filter: CraftPoolFilter,
    pub search_query: String,
    pub loading_raw: Option<String>,
    /// Slot name associated with the in-flight craft report request.
    pub loading_slot: Option<String>,
    /// Latest generation issued or invalidated by the UI thread; rejects stale queued replies.
    pub requested_generation: u64,
    pub report: Option<(String, Rc<DeterministicCraftReport>)>,
    /// Slot name the cached `report` had its PoB 2 mod-removal deltas computed against.
    pub report_slot: Option<String>,
}

impl CraftUiState {
    pub(crate) fn report_for(
        &self,
        candidate_raw: &str,
        slot: &str,
    ) -> Option<Rc<DeterministicCraftReport>> {
        if candidate_raw.is_empty() {
            return None;
        }
        let slot_matches = match self.report_slot.as_deref() {
            Some(s) if !slot.is_empty() => s == slot,
            _ => true,
        };
        if !slot_matches {
            return None;
        }
        self.report
            .as_ref()
            .filter(|(raw, _)| raw == candidate_raw)
            .map(|(_, rep)| Rc::clone(rep))
    }

    pub(crate) fn is_loading_for(&self, candidate_raw: &str, slot: &str) -> bool {
        !candidate_raw.is_empty()
            && self.loading_raw.as_deref() == Some(candidate_raw)
            && self.loading_slot.as_deref().unwrap_or("") == slot
    }

    pub(crate) fn invalidate_report(&mut self) {
        self.requested_generation = crate::next_craft_generation();
        self.report = None;
        self.report_slot = None;
        self.loading_raw = None;
        self.loading_slot = None;
    }

    /// Bumps generation to trigger a silent background craft re-analysis (e.g. after a wallet edit)
    /// without wiping the currently displayed Craft Bench / Wallet sub-tab.
    pub(crate) fn start_background_refresh(&mut self, candidate_raw: &str, slot: &str) -> u64 {
        let generation = crate::next_craft_generation();
        self.requested_generation = generation;
        self.loading_raw = Some(candidate_raw.to_string());
        self.loading_slot = Some(slot.to_string());
        generation
    }

    /// Clears in-flight loading state when `generation` matches `requested_generation` (or is `0`).
    /// Returns `true` when loading state was actually cleared.
    pub(crate) fn clear_loading(&mut self, generation: u64) -> bool {
        if generation == 0 || self.requested_generation == generation {
            let had = self.loading_raw.is_some() || self.loading_slot.is_some();
            self.loading_raw = None;
            self.loading_slot = None;
            had
        } else {
            false
        }
    }

    /// Resets Mod Pool filter & search text when inspecting a different item.
    pub(crate) fn reset_pool_search(&mut self) {
        self.search_query.clear();
        self.pool_filter = CraftPoolFilter::All;
    }
}

/// Wraps Craft tab content in a vertical `ScrolledWindow` that never propagates horizontal
/// natural width, preventing compact Craft views from stretching the compact overlay card wider.
fn wrap_craft_scroll_scaled(body: &GtkBox, inner: &GtkBox, max_h: i32) {
    let sw = ScrolledWindow::new();
    sw.set_policy(PolicyType::External, PolicyType::Automatic);
    sw.set_max_content_height(max_h.max(160));
    sw.set_propagate_natural_height(true);
    sw.set_propagate_natural_width(false);
    sw.set_child(Some(inner));
    body.append(&sw);
}

/// Scaled vertical chrome headroom reserved above/below expanded drawer scroll areas.
pub(crate) fn expanded_chrome_headroom(eff_scale: f64) -> i32 {
    scale_px(330, eff_scale, 250)
}

/// Computes the expanded Craft Bench logical width (`1.65×` compact width clamped to scaled
/// `760..=960` bounds, and never wider than `mon.width - 24` so it fits cleanly inside any monitor).
pub(crate) fn compute_expanded_card_width(
    compact_w: i32,
    eff_scale: f64,
    mon: MonitorMetrics,
) -> i32 {
    let base = compact_w.max(320);
    let desired = ((base as f64) * 1.65).round() as i32;
    let min_w = scale_px(760, eff_scale, 640);
    let max_w = scale_px(960, eff_scale, 760).max(min_w);
    let clamped = desired.clamp(min_w, max_w);
    if mon.width > 0 {
        let max_fit = (mon.width - 24).max(320);
        clamped.min(max_fit).max(base.min(max_fit))
    } else {
        clamped.max(base)
    }
}

/// Computes the expanded drawer scroll height (`~62%` of monitor height, reserving scaled chrome
/// headroom so header + KPIs + expanded body never clip vertically at any zoom or monitor size).
pub(crate) fn compute_expanded_scroll_max_height(
    compact_scroll_h: i32,
    eff_scale: f64,
    mon: MonitorMetrics,
) -> i32 {
    let floor_h = compact_scroll_h.max(200);
    if mon.height > 0 {
        let chrome_h = expanded_chrome_headroom(eff_scale);
        let max_fit = (mon.height - chrome_h - 16).max(200);
        let desired = (((mon.height as f64) * 0.62).round() as i32).min(max_fit);
        desired.max(floor_h.min(max_fit))
    } else {
        floor_h.max(520)
    }
}

/// Strict gating for Wayland `KeyboardMode::OnDemand`: ONLY `true` when the Craft Bench is
/// expanded with a loaded report AND on the `Pool` sub-tab (where the search `Entry` lives).
/// Compact mode (`!expanded`) ALWAYS returns `false` -> `KeyboardMode::None`.
pub(crate) fn craft_has_editable_entries(
    expanded: bool,
    sub_tab: CraftSubTab,
    has_report: bool,
) -> bool {
    has_report && expanded && sub_tab == CraftSubTab::Pool
}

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
}

#[inline]
fn sanitize_f64(v: f64) -> f64 {
    if v.is_finite() { v } else { 0.0 }
}

/// Sorts explicit modifiers from **Cheapest → Costliest to Lose** (with permanently locked
/// Fractured mods placed after removable mods) and assigns deterministic role tags
/// (`Locked`, `Uncaps Res`, `Whittle`, `★ Protect`, `Caution`, `Safe`).
pub(crate) fn rank_mod_risks(report: &DeterministicCraftReport) -> Vec<RankedModRisk> {
    let mut rows: Vec<RankedModRisk> = report
        .item
        .explicit_mods
        .iter()
        .map(|m| {
            let delta = find_mod_removal_delta(&report.mod_removal_risks, m);
            let is_whittle_target = !report.whittling.blocked_by_unrevealed_desecrated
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
            }
        })
        .collect();

    // Sort removable mods ascending by loss_score (cheapest -> costliest to lose),
    // tie-breaking by lowest required iLv (Whittling order), then original mod index.
    // Permanently Fractured (`Locked`) mods appear cleanly at the end of the ladder.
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

    // Identify the single costliest removable mod (when meaningful >= 3.0 loss) so the player
    // always gets a clear `★ Protect` callout on their biggest non-uncap stat.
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

        let (lbl, css) = if r.is_fractured {
            ("Locked", "locked")
        } else if !r.res_uncapped.is_empty() {
            if r.is_whittle_target {
                ("⚠ Whittle · Uncaps", "protect")
            } else {
                ("Uncaps Res", "protect")
            }
        } else if r.is_whittle_target {
            if high_loss {
                ("⚠ Whittle", "protect")
            } else {
                ("Whittle", "warn")
            }
        } else if high_loss || top_removable_idx == Some(idx) {
            ("★ Protect", "protect")
        } else if med_loss {
            ("Caution", "warn")
        } else if r.has_pob_delta {
            ("Safe", "safe")
        } else if r.is_unrevealed_desecrated {
            ("Unrevealed", "warn")
        } else {
            ("", "")
        };
        r.role_label = lbl;
        r.role_css = css;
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

/// Aggregated mod-group entry for the Mod Pool Explorer (one row per rollable group).
#[derive(Debug, Clone)]
pub(crate) struct GroupedPoolEntry {
    pub slot: AffixSlot,
    pub pool: ModPoolKind,
    pub group: String,
    pub affix_name: String,
    pub stat_line: String,
    pub best_tier_rank: u8,
    pub worst_tier_rank: u8,
    pub total_tiers: u8,
    pub rollable_tiers: usize,
    pub best_ilvl: u8,
    pub min_ilvl: u8,
    pub mod_tags: Vec<String>,
    pub already_on_item_group: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct PoolFilterCounts {
    pub all: usize,
    pub prefix: usize,
    pub suffix: usize,
    pub bloodmarked: usize,
    pub desecrated: usize,
}

fn pool_kind_label(pool: ModPoolKind) -> &'static str {
    match pool {
        ModPoolKind::Bloodmarked => "bloodmarked",
        ModPoolKind::Veiled => "desecrated",
        ModPoolKind::Jewel => "jewel",
        ModPoolKind::Corrupted => "corrupted",
        ModPoolKind::Flask => "flask",
        ModPoolKind::Charm => "charm",
        ModPoolKind::AssassinCoin => "coin",
        ModPoolKind::Item | ModPoolKind::Unknown => "standard",
    }
}

fn group_pool_entries<'a>(
    entries: impl IntoIterator<Item = &'a PoolEntryView>,
) -> Vec<GroupedPoolEntry> {
    let mut map: BTreeMap<(u8, u8, &str), Vec<&PoolEntryView>> = BTreeMap::new();
    for e in entries {
        let slot_ord = match e.slot {
            AffixSlot::Prefix => 0,
            AffixSlot::Suffix => 1,
            AffixSlot::Corrupted => 2,
            AffixSlot::Unknown => 3,
        };
        let pool_ord = match e.pool {
            ModPoolKind::Item => 0,
            ModPoolKind::Jewel => 1,
            ModPoolKind::Flask => 2,
            ModPoolKind::Charm => 3,
            ModPoolKind::AssassinCoin => 4,
            ModPoolKind::Veiled => 5,
            ModPoolKind::Bloodmarked => 6,
            ModPoolKind::Corrupted => 7,
            ModPoolKind::Unknown => 8,
        };
        let key_group = if e.group.is_empty() {
            e.mod_id.as_str()
        } else {
            e.group.as_str()
        };
        map.entry((slot_ord, pool_ord, key_group))
            .or_default()
            .push(e);
    }

    let mut out = Vec::with_capacity(map.len());
    for tiers in map.into_values() {
        let best = tiers
            .iter()
            .copied()
            .min_by(|a, b| {
                let ra = if a.tier_rank == 0 { u8::MAX } else { a.tier_rank };
                let rb = if b.tier_rank == 0 { u8::MAX } else { b.tier_rank };
                ra.cmp(&rb)
                    .then_with(|| b.required_ilvl.cmp(&a.required_ilvl))
                    .then_with(|| a.mod_id.cmp(&b.mod_id))
            })
            .expect("group has at least one entry");
        let worst_tier_rank = tiers
            .iter()
            .map(|e| e.tier_rank)
            .filter(|&r| r > 0)
            .max()
            .unwrap_or(best.tier_rank);
        let min_ilvl = tiers.iter().map(|e| e.required_ilvl).min().unwrap_or(best.required_ilvl);
        let blocked = tiers.iter().any(|e| e.already_on_item_group);
        out.push(GroupedPoolEntry {
            slot: best.slot,
            pool: best.pool,
            group: best.group.clone(),
            affix_name: best.affix_name.clone(),
            stat_line: best.stat_line.clone(),
            best_tier_rank: best.tier_rank,
            worst_tier_rank,
            total_tiers: best.total_tiers,
            rollable_tiers: tiers.len(),
            best_ilvl: best.required_ilvl,
            min_ilvl,
            mod_tags: best.mod_tags.clone(),
            already_on_item_group: blocked,
        });
    }

    out.sort_by(|a, b| {
        a.already_on_item_group
            .cmp(&b.already_on_item_group)
            .then_with(|| b.best_ilvl.cmp(&a.best_ilvl))
            .then_with(|| a.best_tier_rank.cmp(&b.best_tier_rank))
            .then_with(|| a.stat_line.cmp(&b.stat_line))
    });
    out
}

/// Computes grouped counts for every Pool Explorer filter pill.
pub(crate) fn compute_pool_counts(report: &DeterministicCraftReport) -> PoolFilterCounts {
    let pre = group_pool_entries(report.prefix_pool.iter());
    let suf = group_pool_entries(report.suffix_pool.iter());
    let blood = group_pool_entries(report.bloodmarked_pool.iter());
    let desec = pre
        .iter()
        .chain(suf.iter())
        .filter(|g| g.pool == ModPoolKind::Veiled)
        .count();
    PoolFilterCounts {
        all: pre.len() + suf.len() + blood.len(),
        prefix: pre.len(),
        suffix: suf.len(),
        bloodmarked: blood.len(),
        desecrated: desec,
    }
}

/// Groups, filters by `CraftPoolFilter`, and applies case-insensitive multi-term search across
/// stat text, group name, affix name, tags, slot, and pool kind.
pub(crate) fn filter_grouped_pool(
    report: &DeterministicCraftReport,
    filter: CraftPoolFilter,
    query: &str,
) -> Vec<GroupedPoolEntry> {
    let grouped = match filter {
        CraftPoolFilter::All => group_pool_entries(
            report
                .prefix_pool
                .iter()
                .chain(report.suffix_pool.iter())
                .chain(report.bloodmarked_pool.iter()),
        ),
        CraftPoolFilter::Prefix => group_pool_entries(report.prefix_pool.iter()),
        CraftPoolFilter::Suffix => group_pool_entries(report.suffix_pool.iter()),
        CraftPoolFilter::Bloodmarked => group_pool_entries(report.bloodmarked_pool.iter()),
        CraftPoolFilter::Desecrated => group_pool_entries(
            report
                .prefix_pool
                .iter()
                .chain(report.suffix_pool.iter())
                .filter(|e| e.pool == ModPoolKind::Veiled),
        ),
    };

    let tokens: Vec<String> = query
        .split_whitespace()
        .map(|t| t.to_ascii_lowercase())
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.is_empty() {
        return grouped;
    }

    grouped
        .into_iter()
        .filter(|entry| matches_pool_tokens(entry, &tokens))
        .collect()
}

fn matches_pool_tokens(entry: &GroupedPoolEntry, tokens: &[String]) -> bool {
    let stat_low = entry.stat_line.to_ascii_lowercase();
    let group_low = entry.group.to_ascii_lowercase();
    let affix_low = entry.affix_name.to_ascii_lowercase();
    let slot_low = entry.slot.short_label().to_ascii_lowercase();
    let pool_low = pool_kind_label(entry.pool);
    tokens.iter().all(|tok| {
        stat_low.contains(tok)
            || group_low.contains(tok)
            || affix_low.contains(tok)
            || slot_low.contains(tok)
            || pool_low.contains(tok)
            || entry
                .mod_tags
                .iter()
                .any(|tag| tag.to_ascii_lowercase().contains(tok))
    })
}

fn essence_tier_label(tier: EssenceTier) -> &'static str {
    match tier {
        EssenceTier::Lesser => "Lesser",
        EssenceTier::Normal => "Normal",
        EssenceTier::Greater => "Greater",
        EssenceTier::Perfect => "Perfect",
        EssenceTier::Corrupted => "Corrupted",
    }
}

fn slot_short_code(slot: AffixSlot) -> (&'static str, Option<&'static str>) {
    match slot {
        AffixSlot::Prefix => ("PRE", Some("affix-pre")),
        AffixSlot::Suffix => ("SUF", Some("affix-suf")),
        AffixSlot::Corrupted => ("COR", None),
        AffixSlot::Unknown => ("MOD", None),
    }
}

fn format_compact_delta(r: &RankedModRisk) -> (String, &'static str) {
    if !r.has_pob_delta {
        return if r.is_unrevealed_desecrated {
            ("Unrevealed".to_string(), "diff-warn")
        } else {
            ("—".to_string(), "diff-zero")
        };
    }
    if !r.res_uncapped.is_empty() {
        let res_txt = if r.res_uncapped.len() == 1 {
            format!("Uncaps {}", r.res_uncapped[0])
        } else {
            let short: Vec<String> = r
                .res_uncapped
                .iter()
                .map(|s| s.chars().take(1).collect())
                .collect();
            format!("Uncaps {}", short.join("/"))
        };
        if r.dps_delta_pct <= -1.0 {
            return (format!("{res_txt} · {} DPS", fmt_pct(r.dps_delta_pct)), "diff-neg");
        }
        return (res_txt, "diff-warn");
    }

    let mut parts = Vec::new();
    if r.dps_delta_pct.abs() >= 0.1 {
        parts.push(format!("{} DPS", fmt_pct(r.dps_delta_pct)));
    }
    if r.ehp_delta_pct.abs() >= 0.1 {
        parts.push(format!("{} EHP", fmt_pct(r.ehp_delta_pct)));
    }
    if parts.is_empty() && r.max_hit_delta.abs() >= 10.0 {
        let sign = if r.max_hit_delta > 0.0 { "+" } else { "-" };
        parts.push(format!("{sign}{} MH", fmt_num(r.max_hit_delta.abs())));
    }
    if parts.is_empty() {
        return ("~0%".to_string(), "diff-pos");
    }
    let cls = if r.dps_delta_pct <= -2.0 || r.ehp_delta_pct <= -2.0 || r.max_hit_delta <= -150.0 {
        "diff-neg"
    } else if r.dps_delta_pct < -0.1 || r.ehp_delta_pct < -0.1 {
        "diff-warn"
    } else {
        "diff-pos"
    };
    (parts.join(" · "), cls)
}

fn short_prelock_pill_text(item: &PreLockCheckItem) -> String {
    let low = item.label.to_ascii_lowercase();
    let icon = if item.passed { "✓" } else { "⚠" };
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

fn craft_section_header(title: &str, tip: RichTooltip, tips: &TooltipManager) -> Label {
    let l = Label::new(Some(title));
    l.set_xalign(0.0);
    l.add_css_class("section-header");
    tips.attach(&l, tip);
    l
}

/// Renders the `⚒ Craft` tab body (Loading state, Compact Mode 1, or Expanded Craft Bench Mode 2).
///
/// Returns `has_editable_entries` — strictly `true` ONLY when a report is loaded AND
/// `expanded && sub_tab == CraftSubTab::Pool`, keeping Compact mode and Wallet at `KeyboardMode::None`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_craft_body(
    body: &GtkBox,
    res: &ComparisonResult,
    slot_name: &str,
    ui: OverlayUi,
    craft_state: Rc<RefCell<CraftUiState>>,
    wallet_state: Rc<RefCell<WalletState>>,
    divine_ex_rate: f64,
    tips: &TooltipManager,
    scroll_max_h: i32,
) -> bool {
    let (expanded, sub_tab, pool_filter, search_query, is_loading, report_opt) = {
        let st = craft_state.borrow();
        (
            st.expanded,
            st.sub_tab,
            st.pool_filter,
            st.search_query.clone(),
            st.is_loading_for(&res.candidate_raw, slot_name),
            st.report_for(&res.candidate_raw, slot_name),
        )
    };
    let wallet_snap = wallet_state.borrow().clone();

    // ── Loading / Standby State ──
    let Some(report) = report_opt else {
        if expanded {
            let top_bar = GtkBox::new(Orientation::Horizontal, 6);
            top_bar.set_margin_bottom(2);

            let hdr_lbl = Label::new(Some(if is_loading {
                "CRAFT BENCH · LOADING"
            } else {
                "CRAFT BENCH"
            }));
            hdr_lbl.add_css_class("section-header");
            hdr_lbl.set_xalign(0.0);
            hdr_lbl.set_hexpand(true);
            hdr_lbl.set_valign(Align::Center);
            tips.attach(&hdr_lbl, explain_craft_expand_button(true));
            top_bar.append(&hdr_lbl);

            let collapse_btn = Button::with_label("⤡ Compact Craft");
            collapse_btn.add_css_class("craft-expand-btn");
            collapse_btn.set_valign(Align::Center);
            tips.attach(&collapse_btn, explain_craft_expand_button(true));
            {
                let ui_c = ui;
                collapse_btn.connect_clicked(move |_| ui_c.toggle_craft_expand());
            }
            top_bar.append(&collapse_btn);
            body.append(&top_bar);
            body.append(&rule());
        }

        let strip = GtkBox::new(Orientation::Horizontal, 6);
        strip.add_css_class("craft-strip");
        strip.add_css_class("gold");
        let msg = if is_loading {
            "⏳ Inspecting PoE 2 1.0 mod pool & exact PoB mod risk…"
        } else {
            "Craft inspection did not finish — switch tabs or Ctrl+C this item again to retry."
        };
        let lbl = Label::new(Some(msg));
        lbl.set_xalign(0.0);
        lbl.set_hexpand(true);
        lbl.set_wrap(true);
        lbl.set_max_width_chars(if expanded { 76 } else { 38 });
        lbl.add_css_class("advice-text");
        strip.append(&lbl);
        tips.attach(
            &strip,
            RichTooltip::new(
                if is_loading {
                    "Loading Craft Inspector"
                } else {
                    "Craft Inspector Standby"
                },
                "mechanic",
                "Loading PoB 2's PoE 2 1.0 modifier/Essence tables and simulating leave-one-mod-out PoB 2 removal impact for this item.",
            )
            .keywords(&["whittling", "fracturing_orb", "ilvl_breakpoints"]),
        );
        body.append(&strip);

        if let Some(hint) = res
            .base_craft_hint
            .as_ref()
            .filter(|h| should_show_base_craft_hint(h))
        {
            build_base_hint_strip(body, hint, tips);
        }
        return false;
    };

    if !expanded {
        build_compact_craft_view(body, &report, ui, tips, scroll_max_h);
        return false;
    }

    build_expanded_craft_bench(
        body,
        report,
        sub_tab,
        pool_filter,
        &search_query,
        &wallet_snap,
        divine_ex_rate,
        ui,
        craft_state,
        tips,
        scroll_max_h,
    );
    craft_has_editable_entries(true, sub_tab, true)
}

fn build_safety_warnings(
    container: &GtkBox,
    warnings: &[SafetyWarning],
    tips: &TooltipManager,
) {
    for w in warnings {
        let strip = GtkBox::new(Orientation::Vertical, 1);
        strip.add_css_class("craft-strip");
        match w.severity {
            SafetySeverity::Critical => strip.add_css_class("danger"),
            SafetySeverity::Warn => strip.add_css_class("warn"),
            SafetySeverity::Info => {}
        }

        let icon = match w.severity {
            SafetySeverity::Critical => "✕",
            SafetySeverity::Warn => "⚠",
            SafetySeverity::Info => "ℹ",
        };
        let title_l = Label::new(Some(&format!("{icon} {}", w.title)));
        title_l.set_xalign(0.0);
        title_l.set_wrap(true);
        title_l.set_max_width_chars(46);
        title_l.add_css_class("blocker");
        if w.severity == SafetySeverity::Critical {
            title_l.add_css_class("hard");
        }
        strip.append(&title_l);

        if !w.detail.trim().is_empty() {
            let det = Label::new(Some(w.detail.trim()));
            det.set_xalign(0.0);
            det.set_wrap(true);
            det.set_max_width_chars(48);
            det.add_css_class("advice-text");
            strip.append(&det);
        }

        let t_owned = w.title.clone();
        let d_owned = w.detail.clone();
        tips.attach_dynamic(&strip, move || Some(explain_safety_warning(&t_owned, &d_owned)));
        container.append(&strip);
    }
}

fn build_whittling_strip(
    container: &GtkBox,
    label: &str,
    assess: &WhittlingAssessment,
    extra_side_note: Option<String>,
    tips: &TooltipManager,
) {
    let strip = GtkBox::new(Orientation::Vertical, 1);
    strip.add_css_class("craft-strip");
    if assess.blocked_by_unrevealed_desecrated {
        strip.add_css_class("danger");
    } else if assess.is_ambiguous || assess.is_tie {
        strip.add_css_class("warn");
    } else if !assess.target_indices.is_empty() {
        strip.add_css_class("gold");
    }

    let top = GtkBox::new(Orientation::Horizontal, 6);
    let hdr = Label::new(Some(label));
    hdr.add_css_class("tbl-hdr");
    hdr.set_valign(Align::Center);
    top.append(&hdr);

    if let Some(ilvl) = assess.target_ilvl {
        let chip = Label::new(Some(&format!(
            "iLv {ilvl}{}",
            if assess.is_tie { " · TIE" } else { "" }
        )));
        chip.add_css_class("craft-risk-tag");
        chip.add_css_class(if assess.is_tie || assess.is_ambiguous {
            "warn"
        } else {
            "locked"
        });
        chip.set_valign(Align::Center);
        top.append(&chip);
    } else if assess.blocked_by_unrevealed_desecrated {
        let chip = Label::new(Some("DESYNCED"));
        chip.add_css_class("craft-risk-tag");
        chip.add_css_class("protect");
        chip.set_valign(Align::Center);
        top.append(&chip);
    } else if assess.is_ambiguous {
        let chip = Label::new(Some("ALT+CTRL+C"));
        chip.add_css_class("craft-risk-tag");
        chip.add_css_class("warn");
        chip.set_valign(Align::Center);
        top.append(&chip);
    }
    strip.append(&top);

    let main_txt = if !assess.target_lines.is_empty() {
        assess.target_lines.join("  |  ")
    } else {
        assess.summary.clone()
    };
    let body_l = Label::new(Some(&main_txt));
    body_l.set_xalign(0.0);
    body_l.set_wrap(true);
    body_l.set_max_width_chars(46);
    body_l.add_css_class("advice-text");
    strip.append(&body_l);

    if let Some(note) = extra_side_note.filter(|s| !s.trim().is_empty()) {
        let nl = Label::new(Some(&note));
        nl.set_xalign(0.0);
        nl.set_wrap(true);
        nl.set_max_width_chars(46);
        nl.add_css_class("subtitle");
        strip.append(&nl);
    }

    let tip_title = format!("{label} — {}", assess.summary);
    let mut tip_detail = assess.summary.clone();
    if let Some(w) = &assess.warning {
        tip_detail.push('\n');
        tip_detail.push_str(w);
    }
    let is_ambig = assess.is_ambiguous;
    let is_desec = assess.blocked_by_unrevealed_desecrated;
    tips.attach_dynamic(&strip, move || {
        Some(explain_whittling_target(
            &tip_title,
            &tip_detail,
            is_ambig,
            is_desec,
        ))
    });
    container.append(&strip);
}

fn build_fracture_strip(container: &GtkBox, report: &DeterministicCraftReport, tips: &TooltipManager) {
    let f = &report.fracture;
    let strip = GtkBox::new(Orientation::Horizontal, 6);
    strip.add_css_class("craft-strip");
    if f.eligible && f.uses_unrevealed_desecrated_trick {
        strip.add_css_class("good");
    } else if f.eligible {
        strip.add_css_class("gold");
    }

    let hdr = Label::new(Some("FRACTURE"));
    hdr.add_css_class("tbl-hdr");
    hdr.set_valign(Align::Center);
    strip.append(&hdr);

    let denom = f.fracturable_mod_indices.len();
    let txt = if f.eligible && f.uses_unrevealed_desecrated_trick {
        format!("1/{denom} = 33.3% (Unrevealed Desecrated trick!)")
    } else if f.eligible && denom > 0 {
        format!("1/{denom} = {:.1}% per eligible mod", f.per_mod_probability * 100.0)
    } else {
        f.ineligible_reason
            .clone()
            .unwrap_or_else(|| f.summary.clone())
    };
    let val_l = Label::new(Some(&txt));
    val_l.set_xalign(0.0);
    val_l.set_hexpand(true);
    val_l.set_wrap(true);
    val_l.set_max_width_chars(34);
    val_l.add_css_class(if f.eligible && f.uses_unrevealed_desecrated_trick {
        "diff-pos"
    } else if f.eligible {
        "advice-text"
    } else {
        "subtitle"
    });
    strip.append(&val_l);

    if f.eligible && f.uses_unrevealed_desecrated_trick {
        let badge = Label::new(Some("★ 33.3%"));
        badge.add_css_class("craft-risk-tag");
        badge.add_css_class("safe");
        badge.set_valign(Align::Center);
        strip.append(&badge);
    }

    let eligible = f.eligible;
    let trick = f.uses_unrevealed_desecrated_trick;
    let detail = f.summary.clone();
    tips.attach_dynamic(&strip, move || {
        Some(explain_fracture_odds(eligible, denom, trick, &detail))
    });
    container.append(&strip);
}

fn build_mod_risk_ladder(
    container: &GtkBox,
    report: &DeterministicCraftReport,
    detailed: bool,
    tips: &TooltipManager,
) {
    container.append(&craft_section_header(
        "MOD RISK LADDER · CHEAPEST → COSTLIEST TO LOSE",
        RichTooltip::new(
            "Exact PoB 2 Mod Removal Risk Ladder",
            "mechanic",
            "Modifiers ordered from safest to lose (top) to costliest to lose (bottom), using exact leave-one-mod-out Path of Building 2 simulation.",
        )
        .note("Use this before spending an Annulment, Chaos, Whittling Omen, or Perfect Essence.")
        .keywords(&["whittling", "fracturing_orb", "crystallisation", "resistance_cap"]),
        tips,
    ));

    let ranked = rank_mod_risks(report);
    if ranked.is_empty() {
        let msg = if report.item.unidentified {
            "Unidentified item — identify first to inspect modifiers and PoB removal risk."
        } else {
            "No explicit modifiers on this base yet."
        };
        let empty = Label::new(Some(msg));
        empty.set_xalign(0.0);
        empty.set_wrap(true);
        empty.add_css_class("subtitle");
        container.append(&empty);
        return;
    }

    let list = GtkBox::new(Orientation::Vertical, 2);
    for r in ranked {
        let row = GtkBox::new(Orientation::Vertical, 1);
        row.add_css_class("craft-pool-row");
        if r.is_fractured {
            row.add_css_class("fractured");
        }

        let top = GtkBox::new(Orientation::Horizontal, 5);
        let (slot_code, side_cls) = slot_short_code(r.slot);
        let slot_l = Label::new(Some(slot_code));
        slot_l.add_css_class("affix-kind");
        if let Some(c) = side_cls {
            slot_l.add_css_class(c);
        }
        slot_l.set_valign(Align::Center);
        top.append(&slot_l);

        let meta_suffix = match (r.tier_rank, r.tier_ilvl) {
            (Some(t), Some(ilv)) => format!(" (T{t} · iLv {ilv})"),
            (Some(t), None) => format!(" (T{t})"),
            (None, Some(ilv)) => format!(" (iLv {ilv})"),
            (None, None) => String::new(),
        };
        let line_l = Label::new(Some(&format!("{}{meta_suffix}", r.line)));
        line_l.set_xalign(0.0);
        line_l.set_hexpand(true);
        if detailed {
            line_l.set_wrap(true);
            line_l.set_max_width_chars(42);
        } else {
            line_l.set_ellipsize(EllipsizeMode::End);
            line_l.set_max_width_chars(24);
        }
        line_l.add_css_class("advice-text");
        top.append(&line_l);

        if r.is_bloodmarked {
            let bl = Label::new(Some("BLOOD"));
            bl.add_css_class("craft-risk-tag");
            bl.add_css_class("protect");
            bl.set_valign(Align::Center);
            top.append(&bl);
        } else if r.is_desecrated {
            let dl = Label::new(Some("DESEC"));
            dl.add_css_class("craft-risk-tag");
            dl.add_css_class("locked");
            dl.set_valign(Align::Center);
            top.append(&dl);
        }

        let (delta_txt, delta_cls) = format_compact_delta(&r);
        let delta_l = Label::new(Some(&delta_txt));
        delta_l.add_css_class(delta_cls);
        delta_l.set_halign(Align::End);
        delta_l.set_valign(Align::Center);
        top.append(&delta_l);

        if !r.role_label.is_empty() {
            let role_l = Label::new(Some(r.role_label));
            role_l.add_css_class("craft-risk-tag");
            if !r.role_css.is_empty() {
                role_l.add_css_class(r.role_css);
            }
            role_l.set_valign(Align::Center);
            top.append(&role_l);
        }
        row.append(&top);

        if detailed && r.has_pob_delta {
            let mh_str = if r.max_hit_delta >= 0.0 {
                format!("+{}", fmt_num(r.max_hit_delta))
            } else {
                format!("-{}", fmt_num(r.max_hit_delta.abs()))
            };
            let mut sub = format!(
                "DPS {}  ·  EHP {}  ·  Max Hit {mh_str}",
                fmt_pct(r.dps_delta_pct),
                fmt_pct(r.ehp_delta_pct),
            );
            if !r.res_uncapped.is_empty() {
                sub.push_str(&format!("  ·  Uncaps {}", r.res_uncapped.join(", ")));
            }
            let sub_l = Label::new(Some(&sub));
            sub_l.set_xalign(0.0);
            sub_l.set_wrap(true);
            sub_l.add_css_class("subtitle");
            row.append(&sub_l);
        }

        let mod_line = r.line.clone();
        let dps = r.dps_delta_pct;
        let ehp = r.ehp_delta_pct;
        let mh = r.max_hit_delta;
        let uncap = r.res_uncapped.clone();
        let is_whittle = r.is_whittle_target;
        let is_frac = r.is_fractured;
        tips.attach_dynamic(&row, move || {
            Some(explain_mod_risk_row(
                &mod_line, dps, ehp, mh, &uncap, is_whittle, is_frac,
            ))
        });
        list.append(&row);
    }
    container.append(&list);
}

fn build_pre_lock_guard(
    container: &GtkBox,
    checklist: &[PreLockCheckItem],
    show_details: bool,
    tips: &TooltipManager,
) {
    let applicable: Vec<&PreLockCheckItem> = checklist.iter().filter(|c| c.applicable).collect();
    if applicable.is_empty() {
        return;
    }
    container.append(&craft_section_header(
        "PRE-SANCTIFY / PRE-VAAL GUARD",
        RichTooltip::new(
            "Pre-Lock 4-Point Guard",
            "mechanic",
            "Checks Quality, Artificer Sockets, Amulet Anoint, and socketed Runes before you permanently lock the item with a Vaal Orb or [[sanctification|Omen of Sanctification]].",
        )
        .keywords(&["sanctification", "corrupted", "quality", "sockets_runes", "amulet_anoint"]),
        tips,
    ));

    let flow = FlowBox::new();
    flow.add_css_class("stage-flow");
    flow.set_selection_mode(SelectionMode::None);
    flow.set_homogeneous(false);
    flow.set_row_spacing(4);
    flow.set_column_spacing(5);
    flow.set_min_children_per_line(1);
    flow.set_max_children_per_line(6);

    for item in &applicable {
        let pill = Label::new(Some(&short_prelock_pill_text(item)));
        pill.add_css_class("craft-lock-pill");
        pill.add_css_class(if item.passed { "done" } else { "todo" });
        let lbl = item.label.clone();
        let passed = item.passed;
        let detail = item.detail.clone();
        tips.attach_dynamic(&pill, move || {
            Some(explain_pre_lock_item(&lbl, passed, &detail))
        });
        flow.insert(&pill, -1);
    }
    container.append(&flow);

    if show_details {
        for item in &applicable {
            if !item.passed {
                let dl = Label::new(Some(&format!("  ↳ {}", item.detail)));
                dl.set_xalign(0.0);
                dl.set_wrap(true);
                dl.add_css_class("subtitle");
                let lbl = item.label.clone();
                let detail = item.detail.clone();
                tips.attach_dynamic(&dl, move || Some(explain_pre_lock_item(&lbl, false, &detail)));
                container.append(&dl);
            }
        }
    }
}

fn build_essence_row(ess: &EssenceGuaranteeView, tips: &TooltipManager) -> GtkBox {
    let row = GtkBox::new(Orientation::Horizontal, 6);
    row.add_css_class("craft-ess-row");
    if !ess.applies_to_current_rarity {
        row.add_css_class("dim");
    }

    let (slot_code, side_cls) = slot_short_code(ess.mod_slot);
    let slot_l = Label::new(Some(slot_code));
    slot_l.add_css_class("affix-kind");
    if let Some(c) = side_cls {
        slot_l.add_css_class(c);
    }
    slot_l.set_valign(Align::Center);
    row.append(&slot_l);

    let text_col = GtkBox::new(Orientation::Vertical, 0);
    text_col.set_hexpand(true);

    let name_l = Label::new(Some(&ess.essence_name));
    name_l.set_xalign(0.0);
    name_l.set_ellipsize(EllipsizeMode::End);
    name_l.set_max_width_chars(28);
    name_l.add_css_class("tbl-new");
    text_col.append(&name_l);

    let stat_l = Label::new(Some(&ess.guaranteed_stat));
    stat_l.set_xalign(0.0);
    stat_l.set_wrap(true);
    stat_l.set_max_width_chars(40);
    stat_l.add_css_class("advice-text");
    text_col.append(&stat_l);
    row.append(&text_col);

    let tier_lbl = essence_tier_label(ess.tier);
    let tag_txt = if ess.applies_to_current_rarity {
        format!("{tier_lbl} · Now")
    } else if ess.tier.is_magic_only() {
        "Magic".to_string()
    } else {
        "Rare".to_string()
    };
    let tag_l = Label::new(Some(&tag_txt));
    tag_l.add_css_class("craft-risk-tag");
    if ess.applies_to_current_rarity {
        tag_l.add_css_class("locked");
    }
    tag_l.set_valign(Align::Center);
    row.append(&tag_l);

    let e_name = ess.essence_name.clone();
    let e_stat = ess.guaranteed_stat.clone();
    let e_note = ess.note.clone();
    let applies = ess.applies_to_current_rarity;
    tips.attach_dynamic(&row, move || {
        Some(explain_essence_guarantee(
            &e_name, tier_lbl, &e_stat, applies, &e_note,
        ))
    });
    row
}

/// **Mode 1 — Compact `⚒ Craft` View** (`510px × <=48%h`, ZERO text inputs, `KeyboardMode::None`).
fn build_compact_craft_view(
    body: &GtkBox,
    report: &DeterministicCraftReport,
    ui: OverlayUi,
    tips: &TooltipManager,
    scroll_max_h: i32,
) {
    let inner = GtkBox::new(Orientation::Vertical, 4);

    // 1. Craft Status Strip + `⤢ Expand Pool & Bench` button
    let status_strip = GtkBox::new(Orientation::Horizontal, 6);
    status_strip.add_css_class("craft-strip");
    status_strip.add_css_class(if report.craftable { "gold" } else { "warn" });

    let status_l = Label::new(Some(&report.status_label));
    status_l.set_xalign(0.0);
    status_l.set_hexpand(true);
    status_l.set_ellipsize(EllipsizeMode::End);
    status_l.set_max_width_chars(22);
    status_l.add_css_class("tbl-new");
    tips.attach(
        &status_l,
        RichTooltip::new(
            format!("Craft Status: {}", report.status_label),
            "mechanic",
            format!(
                "{} (iLv {}) · Affix cap {}P / {}S ({}P / {}S open).",
                report.item.base_name,
                report.item.ilvl,
                report.item.max_prefixes,
                report.item.max_suffixes,
                report.item.open_prefixes,
                report.item.open_suffixes,
            ),
        )
        .keywords(&["craft_base_caps", "ilvl_breakpoints"]),
    );
    status_strip.append(&status_l);

    if report.item.ilvl > 0 {
        let ilv_chip = Label::new(Some(&format!("iLv {}", report.item.ilvl)));
        ilv_chip.add_css_class("base-hint-badge");
        if report.base_hint.worth_crafting {
            ilv_chip.add_css_class("good");
        }
        ilv_chip.set_valign(Align::Center);
        tips.attach(&ilv_chip, explain_base_craft_hint(&report.base_hint));
        status_strip.append(&ilv_chip);
    }

    let expand_btn = Button::with_label("⤢ Expand Pool & Bench");
    expand_btn.add_css_class("craft-expand-btn");
    expand_btn.set_valign(Align::Center);
    tips.attach(&expand_btn, explain_craft_expand_button(false));
    {
        let ui_c = ui.clone();
        expand_btn.connect_clicked(move |_| ui_c.toggle_craft_expand());
    }
    status_strip.append(&expand_btn);
    inner.append(&status_strip);

    // 2. Safety Warnings (ONLY if non-empty)
    if !report.safety_warnings.is_empty() {
        build_safety_warnings(&inner, &report.safety_warnings, tips);
    }

    // 3. Whittling & Fracture Snapshot (2 compact rows)
    let mut side_notes = Vec::new();
    if let Some(ref sin) = report.whittling_sinistral
        && sin.target_indices != report.whittling.target_indices
        && let Some(line) = sin.target_lines.first()
    {
        let lvl = sin
            .target_ilvl
            .map(|l| format!(" (iLv {l})"))
            .unwrap_or_default();
        side_notes.push(format!("Sinistral Prefix: {line}{lvl}"));
    }
    if let Some(ref dex) = report.whittling_dextral
        && dex.target_indices != report.whittling.target_indices
        && let Some(line) = dex.target_lines.first()
    {
        let lvl = dex
            .target_ilvl
            .map(|l| format!(" (iLv {l})"))
            .unwrap_or_default();
        side_notes.push(format!("Dextral Suffix: {line}{lvl}"));
    }
    let side_note = (!side_notes.is_empty()).then(|| side_notes.join("  ·  "));
    build_whittling_strip(&inner, "WHITTLING TARGET", &report.whittling, side_note, tips);
    build_fracture_strip(&inner, report, tips);

    // 4. Exact PoB Mod Risk Ladder (Cheapest -> Costliest to Lose)
    build_mod_risk_ladder(&inner, report, false, tips);

    // 4b. Ranked Top 3 Next Crafting Moves + Weight Provenance Badge
    if !report.next_moves.is_empty() {
        build_next_moves_section(
            &inner,
            &report.next_moves,
            report.weight_provenance,
            3,
            false,
            tips,
        );
    }

    // 5. Pre-Sanctify / Pre-Vaal 4-Point Guard
    build_pre_lock_guard(&inner, &report.pre_lock_checklist, false, tips);

    // 6. Applicable Essences Preview (top 3) + Expand CTA
    let counts = compute_pool_counts(report);
    if !report.available_essences.is_empty() || counts.all > 0 {
        inner.append(&craft_section_header(
            &format!("GUARANTEED ESSENCES ({})", report.available_essences.len()),
            RichTooltip::new(
                "Applicable Essences Preview",
                "mechanic",
                "Guaranteed Essences for this item base. Lesser/Normal/Greater upgrade Magic items to Rare; Perfect/Corrupted replace 1 mod on Rares.",
            )
            .keywords(&["crystallisation", "magic_item", "rare_item"]),
            tips,
        ));

        let mut ordered: Vec<&EssenceGuaranteeView> = report.available_essences.iter().collect();
        ordered.sort_by_key(|e| (!e.applies_to_current_rarity, e.essence_name.as_str()));

        let ebox = GtkBox::new(Orientation::Vertical, 2);
        for ess in ordered.into_iter().take(3) {
            ebox.append(&build_essence_row(ess, tips));
        }
        inner.append(&ebox);

        let cta = Button::with_label(&format!(
            "Browse all {} mod groups & {} essences in ⤢",
            counts.all,
            report.available_essences.len()
        ));
        cta.add_css_class("craft-expand-btn");
        cta.set_halign(Align::Start);
        cta.set_margin_top(2);
        tips.attach(&cta, explain_craft_expand_button(false));
        {
            let ui_c = ui;
            cta.connect_clicked(move |_| ui_c.toggle_craft_expand());
        }
        inner.append(&cta);
    }

    wrap_craft_scroll_scaled(body, &inner, scroll_max_h);
}

/// **Mode 2 — In-Place Expanded Craft Bench** (auto-pinned).
#[allow(clippy::too_many_arguments)]
fn build_expanded_craft_bench(
    body: &GtkBox,
    report: Rc<DeterministicCraftReport>,
    sub_tab: CraftSubTab,
    pool_filter: CraftPoolFilter,
    search_query: &str,
    wallet: &WalletState,
    divine_ex_rate: f64,
    ui: OverlayUi,
    craft_state: Rc<RefCell<CraftUiState>>,
    tips: &TooltipManager,
    scroll_max_h: i32,
) {
    let counts = compute_pool_counts(&report);

    // Top bar: Sub-tab pills + `⤡ Compact Craft` collapse button
    let top_bar = GtkBox::new(Orientation::Horizontal, 5);
    top_bar.set_margin_bottom(2);

    let subtab_specs = [
        (
            CraftSubTab::Pool,
            format!("1. Mod Pool ({})", counts.all),
            "Browse every legal modifier group rollable at this item's iLvl, with best rollable tier, required iLv, and group-blocking status.",
        ),
        (
            CraftSubTab::Essences,
            format!("2. Essences ({})", report.available_essences.len()),
            "Inspect every Essence applicable to this base, split cleanly between Magic→Rare upgrades and Rare Perfect/Corrupted swaps.",
        ),
        (
            CraftSubTab::Audit,
            "3. Audit".to_string(),
            "Full 2-column crafting audit: Top 5 Next Moves, exact PoB 2 mod-removal deltas, Safety Guards, Pre-Lock checks, Sinistral/Dextral Whittling, Fracture odds, and iLv breakpoints.",
        ),
        (
            CraftSubTab::Wallet,
            format!("4. Wallet ({})", wallet.owned.len()),
            "Configure Trade Liquid budget vs SSF Owned-Only mode, Opportunity Cost vs Owned=Free valuation, and manage currency stacks passively captured via Ctrl+C in stash.",
        ),
    ];

    for (tab_id, lbl, tip_body) in subtab_specs {
        let btn = Button::with_label(&lbl);
        btn.add_css_class("craft-subtab");
        if sub_tab == tab_id {
            btn.add_css_class("active");
        }
        tips.attach(
            &btn,
            RichTooltip::new(lbl.clone(), "control", tip_body)
                .keywords(&["whittling", "fracturing_orb", "ilvl_breakpoints"]),
        );
        let st_c = Rc::clone(&craft_state);
        let ui_c = ui.clone();
        btn.connect_clicked(move |_| {
            let changed = {
                let mut st = st_c.borrow_mut();
                if st.sub_tab == tab_id {
                    false
                } else {
                    st.sub_tab = tab_id;
                    true
                }
            };
            if changed {
                ui_c.rerender_craft_panel();
            }
        });
        top_bar.append(&btn);
    }

    let spacer = GtkBox::new(Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    top_bar.append(&spacer);

    let status_lbl = Label::new(Some(&format!(
        "{} · iLv {}",
        report.status_label, report.item.ilvl
    )));
    status_lbl.add_css_class("subtitle");
    status_lbl.set_valign(Align::Center);
    tips.attach(
        &status_lbl,
        RichTooltip::new(
            format!("Craft Status: {}", report.status_label),
            "mechanic",
            format!(
                "{} (iLv {}) · Affix cap {}P / {}S ({}P / {}S open).",
                report.item.base_name,
                report.item.ilvl,
                report.item.max_prefixes,
                report.item.max_suffixes,
                report.item.open_prefixes,
                report.item.open_suffixes,
            ),
        )
        .keywords(&["craft_base_caps", "ilvl_breakpoints"]),
    );
    top_bar.append(&status_lbl);

    let collapse_btn = Button::with_label("⤡ Compact Craft");
    collapse_btn.add_css_class("craft-expand-btn");
    collapse_btn.set_valign(Align::Center);
    tips.attach(&collapse_btn, explain_craft_expand_button(true));
    {
        let ui_c = ui.clone();
        collapse_btn.connect_clicked(move |_| ui_c.toggle_craft_expand());
    }
    top_bar.append(&collapse_btn);
    body.append(&top_bar);
    body.append(&rule());

    match sub_tab {
        CraftSubTab::Pool => build_pool_explorer_subtab(
            body,
            report,
            counts,
            pool_filter,
            search_query,
            ui,
            craft_state,
            tips,
            scroll_max_h,
        ),
        CraftSubTab::Essences => build_essences_subtab(body, &report, tips, scroll_max_h),
        CraftSubTab::Audit => build_audit_subtab(body, &report, tips, scroll_max_h),
        CraftSubTab::Wallet => build_wallet_subtab(body, wallet, divine_ex_rate, ui, tips, scroll_max_h),
    }
}

/// Sub-tab 1: Mod Pool Explorer with filter pills and live in-place search `Entry`.
#[allow(clippy::too_many_arguments)]
fn build_pool_explorer_subtab(
    body: &GtkBox,
    report: Rc<DeterministicCraftReport>,
    counts: PoolFilterCounts,
    initial_filter: CraftPoolFilter,
    initial_query: &str,
    ui: OverlayUi,
    craft_state: Rc<RefCell<CraftUiState>>,
    tips: &TooltipManager,
    scroll_max_h: i32,
) {
    let controls = GtkBox::new(Orientation::Horizontal, 5);
    controls.set_margin_top(2);
    controls.set_margin_bottom(2);

    let filter_specs = [
        (CraftPoolFilter::All, format!("All ({})", counts.all)),
        (CraftPoolFilter::Prefix, format!("Prefix ({})", counts.prefix)),
        (CraftPoolFilter::Suffix, format!("Suffix ({})", counts.suffix)),
        (
            CraftPoolFilter::Bloodmarked,
            format!("Bloodmarked ({})", counts.bloodmarked),
        ),
        (
            CraftPoolFilter::Desecrated,
            format!("Desecrated ({})", counts.desecrated),
        ),
    ];

    let mut filter_btns: Vec<(CraftPoolFilter, Button)> = Vec::with_capacity(filter_specs.len());
    for (fid, flbl) in filter_specs {
        let btn = Button::with_label(&flbl);
        btn.add_css_class("craft-filter-pill");
        if initial_filter == fid {
            btn.add_css_class("active");
        }
        let tip_summary = match fid {
            CraftPoolFilter::All => "Show all legal Prefix, Suffix, Desecrated, and Bloodmarked modifier groups for this base and iLvl.",
            CraftPoolFilter::Prefix => "Filter to rollable Prefix modifier groups (standard + Desecrated Prefixes).",
            CraftPoolFilter::Suffix => "Filter to rollable Suffix modifier groups (standard + Desecrated Suffixes).",
            CraftPoolFilter::Bloodmarked => "Filter to PoE 2 1.0 [[bloodmarked|Bloodmarked]] suffix modifiers from Bloodvials.",
            CraftPoolFilter::Desecrated => "Filter to [[desecrated_mods|Desecrated / Abyssal]] Well of Souls unveil modifiers.",
        };
        tips.attach(
            &btn,
            RichTooltip::new(flbl, "control", tip_summary)
                .keywords(&["ilvl_breakpoints", "bloodmarked", "desecrated_mods"]),
        );
        controls.append(&btn);
        filter_btns.push((fid, btn));
    }

    let search_entry = Entry::new();
    search_entry.add_css_class("filter-min-entry");
    search_entry.set_hexpand(true);
    search_entry.set_width_chars(18);
    gtk4::prelude::EntryExt::set_alignment(&search_entry, 0.0);
    search_entry.set_placeholder_text(Some("Filter mod, stat, or tag…"));
    if !initial_query.is_empty() {
        search_entry.set_text(initial_query);
    }
    tips.attach(
        &search_entry,
        RichTooltip::new(
            "Filter Legal Mod Pool",
            "control",
            "Type space-separated keywords (e.g. **life**, **fire res**, **speed**, **chaos**, **prefix**) to filter legal mod groups live. Press **Esc** while typing in this box to collapse back to compact HUD.",
        )
        .keywords(&["ilvl_breakpoints", "mod_tier"]),
    );
    {
        let focus_ctrl = EventControllerFocus::new();
        let ui_f = ui;
        focus_ctrl.connect_enter(move |_| {
            ui_f.ensure_keyboard_on_demand();
        });
        search_entry.add_controller(focus_ctrl);
    }
    controls.append(&search_entry);
    body.append(&controls);

    let count_lbl = Label::new(None);
    count_lbl.set_xalign(0.0);
    count_lbl.add_css_class("subtitle");
    body.append(&count_lbl);

    let list_box = GtkBox::new(Orientation::Vertical, 2);
    populate_pool_rows(
        &list_box,
        &count_lbl,
        &report,
        initial_filter,
        initial_query,
        tips,
    );

    // Wire filter pill clicks to repopulate ONLY `list_box` + `count_lbl` in-place (keeps Entry focus!).
    let weak_btns: Vec<(CraftPoolFilter, glib::WeakRef<Button>)> = filter_btns
        .iter()
        .map(|(fid, b)| (*fid, b.downgrade()))
        .collect();
    for (fid, btn) in filter_btns {
        let st_c = Rc::clone(&craft_state);
        let rep_c = Rc::clone(&report);
        let tips_c = tips.clone();
        let list_w = list_box.downgrade();
        let cnt_w = count_lbl.downgrade();
        let btns_w = weak_btns.clone();
        btn.connect_clicked(move |_| {
            let query = {
                let mut st = st_c.borrow_mut();
                st.pool_filter = fid;
                st.search_query.clone()
            };
            for (other_id, bw) in &btns_w {
                if let Some(b) = bw.upgrade() {
                    if *other_id == fid {
                        b.add_css_class("active");
                    } else {
                        b.remove_css_class("active");
                    }
                }
            }
            if let (Some(lb), Some(cl)) = (list_w.upgrade(), cnt_w.upgrade()) {
                populate_pool_rows(&lb, &cl, &rep_c, fid, &query, &tips_c);
            }
        });
    }

    // Debounced live search repopulating ONLY `list_box` + `count_lbl` in-place.
    let debounce_id: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
    {
        let st_c = Rc::clone(&craft_state);
        let rep_c = Rc::clone(&report);
        let tips_c = tips.clone();
        let list_w = list_box.downgrade();
        let cnt_w = count_lbl.downgrade();
        let deb_c = Rc::clone(&debounce_id);
        search_entry.connect_changed(move |entry| {
            let q = entry.text().to_string();
            let active_filter = {
                let mut st = st_c.borrow_mut();
                st.search_query = q.clone();
                st.pool_filter
            };
            if let Some(prev) = deb_c.borrow_mut().take() {
                prev.remove();
            }
            let rep_t = Rc::clone(&rep_c);
            let tips_t = tips_c.clone();
            let list_t = list_w.clone();
            let cnt_t = cnt_w.clone();
            let deb_clear = Rc::clone(&deb_c);
            let id = glib::timeout_add_local_once(
                std::time::Duration::from_millis(45),
                move || {
                    *deb_clear.borrow_mut() = None;
                    if let (Some(lb), Some(cl)) = (list_t.upgrade(), cnt_t.upgrade()) {
                        populate_pool_rows(&lb, &cl, &rep_t, active_filter, &q, &tips_t);
                    }
                },
            );
            *deb_c.borrow_mut() = Some(id);
        });
    }

    wrap_craft_scroll_scaled(body, &list_box, (scroll_max_h - 86).max(200));
}

fn populate_pool_rows(
    list_box: &GtkBox,
    count_lbl: &Label,
    report: &DeterministicCraftReport,
    filter: CraftPoolFilter,
    query: &str,
    tips: &TooltipManager,
) {
    clear_box(list_box);
    let matches = filter_grouped_pool(report, filter, query);
    let total = matches.len();
    let shown = total.min(MAX_POOL_ROWS);

    if total == 0 {
        count_lbl.set_text("0 matching mod groups");
        let empty = Label::new(Some(
            "No legal modifiers match the active filter and search query at this item's iLvl.",
        ));
        empty.set_xalign(0.0);
        empty.set_wrap(true);
        empty.add_css_class("subtitle");
        list_box.append(&empty);
        return;
    }

    if total > MAX_POOL_ROWS {
        count_lbl.set_text(&format!(
            "Showing {shown} of {total} legal mod groups at iLv {} (type to narrow · dimmed = group already on item)",
            report.item.ilvl
        ));
    } else {
        count_lbl.set_text(&format!(
            "Showing {total} legal mod groups at iLv {} (dimmed = group already on item)",
            report.item.ilvl
        ));
    }

    for entry in matches.into_iter().take(MAX_POOL_ROWS) {
        let row = GtkBox::new(Orientation::Horizontal, 6);
        row.add_css_class("craft-pool-row");
        if entry.already_on_item_group {
            row.add_css_class("blocked");
        }

        let (slot_code, side_cls) = slot_short_code(entry.slot);
        let slot_l = Label::new(Some(slot_code));
        slot_l.add_css_class("affix-kind");
        if let Some(c) = side_cls {
            slot_l.add_css_class(c);
        }
        slot_l.set_valign(Align::Center);
        row.append(&slot_l);

        let tier_txt = if entry.best_tier_rank > 0 && entry.total_tiers > 0 {
            if entry.worst_tier_rank > entry.best_tier_rank {
                format!("T{}-T{}/{}", entry.best_tier_rank, entry.worst_tier_rank, entry.total_tiers)
            } else {
                format!("T{}/{}", entry.best_tier_rank, entry.total_tiers)
            }
        } else {
            format!("{}t", entry.rollable_tiers)
        };
        let tier_l = Label::new(Some(&tier_txt));
        tier_l.add_css_class("craft-pool-tier");
        tier_l.set_xalign(0.0);
        tier_l.set_valign(Align::Center);
        row.append(&tier_l);

        let ilv_txt = if entry.min_ilvl < entry.best_ilvl {
            format!("iLv {}-{}", entry.min_ilvl, entry.best_ilvl)
        } else {
            format!("iLv {}", entry.best_ilvl)
        };
        let ilv_l = Label::new(Some(&ilv_txt));
        ilv_l.add_css_class("craft-pool-ilvl");
        ilv_l.set_xalign(0.0);
        ilv_l.set_valign(Align::Center);
        row.append(&ilv_l);

        let stat_l = Label::new(Some(&entry.stat_line));
        stat_l.set_xalign(0.0);
        stat_l.set_hexpand(true);
        stat_l.set_wrap(true);
        stat_l.set_max_width_chars(62);
        stat_l.add_css_class("advice-text");
        row.append(&stat_l);

        if entry.pool == ModPoolKind::Bloodmarked {
            let b = Label::new(Some("BLOOD"));
            b.add_css_class("craft-risk-tag");
            b.add_css_class("protect");
            b.set_valign(Align::Center);
            row.append(&b);
        } else if entry.pool == ModPoolKind::Veiled {
            let b = Label::new(Some("DESEC"));
            b.add_css_class("craft-risk-tag");
            b.add_css_class("locked");
            b.set_valign(Align::Center);
            row.append(&b);
        }

        if !entry.mod_tags.is_empty() {
            let tag_str = entry
                .mod_tags
                .iter()
                .take(3)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ");
            let tags_l = Label::new(Some(&tag_str));
            tags_l.add_css_class("craft-pool-tags");
            tags_l.set_valign(Align::Center);
            row.append(&tags_l);
        }

        if entry.already_on_item_group {
            let on_l = Label::new(Some("ON ITEM"));
            on_l.add_css_class("craft-risk-tag");
            on_l.set_valign(Align::Center);
            row.append(&on_l);
        }

        let stat_owned = entry.stat_line.clone();
        let group_owned = entry.group.clone();
        let best_ilvl = entry.best_ilvl;
        let best_rank = entry.best_tier_rank;
        let total_tiers = entry.total_tiers;
        let pk_label = pool_kind_label(entry.pool);
        let tags_owned = entry.mod_tags.clone();
        let blocked = entry.already_on_item_group;
        tips.attach_dynamic(&row, move || {
            Some(explain_pool_entry(
                &stat_owned,
                &group_owned,
                best_ilvl,
                best_rank,
                total_tiers,
                pk_label,
                &tags_owned,
                blocked,
            ))
        });
        list_box.append(&row);
    }
}

/// Sub-tab 2: Grouped Essences & Guarantees (Magic→Rare vs Rare Perfect/Corrupted + Crystallisation).
fn build_essences_subtab(
    body: &GtkBox,
    report: &DeterministicCraftReport,
    tips: &TooltipManager,
    scroll_max_h: i32,
) {
    let inner = GtkBox::new(Orientation::Vertical, 4);

    let note_strip = GtkBox::new(Orientation::Vertical, 1);
    note_strip.add_css_class("craft-strip");
    note_strip.add_css_class("gold");
    let nl = Label::new(Some(
        "Magic → Rare: Lesser / Normal / Greater add 1 guaranteed mod with 0 extra random mods.  Rare Only: Perfect / Corrupted remove 1 random non-fractured mod (pair with Sinistral or Dextral Crystallisation to protect Prefixes or Suffixes).",
    ));
    nl.set_xalign(0.0);
    nl.set_wrap(true);
    nl.set_max_width_chars(92);
    nl.add_css_class("advice-text");
    note_strip.append(&nl);
    tips.attach(
        &note_strip,
        RichTooltip::new(
            "PoE 2 Essence Crafting Rules",
            "mechanic",
            "Lesser, Normal, and Greater Essences upgrade a [[magic_item|Magic]] base to Rare with 1 guaranteed mod and zero extra random mods. Perfect and Corrupted Essences target [[rare_item|Rare]] items, swapping 1 random non-fractured mod (pair with Sinistral or Dextral [[crystallisation]] to lock one side).",
        )
        .keywords(&["crystallisation", "magic_item", "rare_item"]),
    );
    inner.append(&note_strip);

    if report.available_essences.is_empty() {
        let empty = Label::new(Some("No Essences target this item base."));
        empty.set_xalign(0.0);
        empty.add_css_class("subtitle");
        inner.append(&empty);
        wrap_craft_scroll_scaled(body, &inner, (scroll_max_h - 50).max(200));
        return;
    }

    let mut magic_ess: Vec<&EssenceGuaranteeView> = report
        .available_essences
        .iter()
        .filter(|e| e.tier.is_magic_only())
        .collect();
    let mut rare_ess: Vec<&EssenceGuaranteeView> = report
        .available_essences
        .iter()
        .filter(|e| e.tier.is_rare_only())
        .collect();
    magic_ess.sort_by(|a, b| a.essence_name.cmp(&b.essence_name));
    rare_ess.sort_by(|a, b| a.essence_name.cmp(&b.essence_name));

    // Put the section matching current item rarity first so immediately usable Essences sit on top!
    let rare_first = rare_ess.iter().any(|e| e.applies_to_current_rarity)
        && !magic_ess.iter().any(|e| e.applies_to_current_rarity);

    let sections: [(&str, &[&EssenceGuaranteeView]); 2] = if rare_first {
        [
            ("RARE ONLY · PERFECT & CORRUPTED ESSENCES (USE WITH CRYSTALLISATION)", &rare_ess),
            ("MAGIC → RARE · LESSER / NORMAL / GREATER ESSENCES", &magic_ess),
        ]
    } else {
        [
            ("MAGIC → RARE · LESSER / NORMAL / GREATER ESSENCES", &magic_ess),
            ("RARE ONLY · PERFECT & CORRUPTED ESSENCES (USE WITH CRYSTALLISATION)", &rare_ess),
        ]
    };

    for (heading, items) in sections {
        if items.is_empty() {
            continue;
        }
        inner.append(&craft_section_header(
            &format!("{heading} ({})", items.len()),
            RichTooltip::new(
                heading,
                "mechanic",
                "Guaranteed Essence outcomes resolved directly from PoB 2's PoE 2 1.0 Essence tables for this base.",
            )
            .keywords(&["crystallisation", "magic_item", "rare_item"]),
            tips,
        ));
        let box_w = GtkBox::new(Orientation::Vertical, 2);
        for ess in items {
            box_w.append(&build_essence_row(ess, tips));
        }
        inner.append(&box_w);
    }

    wrap_craft_scroll_scaled(body, &inner, (scroll_max_h - 50).max(200));
}

/// Sub-tab 3: Full 2-Column Risk & Lock Audit (`.craft-cols`).
fn build_audit_subtab(
    body: &GtkBox,
    report: &DeterministicCraftReport,
    tips: &TooltipManager,
    scroll_max_h: i32,
) {
    let cols = GtkBox::new(Orientation::Horizontal, 12);
    cols.add_css_class("craft-cols");
    cols.set_homogeneous(true);

    // ── Left Column: Safety Warnings + Full Mod Risk Ladder + Pre-Lock 4-Point Guard ──
    let left = GtkBox::new(Orientation::Vertical, 4);
    if !report.safety_warnings.is_empty() {
        left.append(&craft_section_header(
            "CRAFTING SAFETY GUARDS",
            RichTooltip::new(
                "Crafting Safety Guards",
                "mechanic",
                "Deterministic PoE 2 1.0 warnings that catch irreversible bricks before you spend currency.",
            )
            .keywords(&["bloodmarked", "desecrated_mods", "whittling", "sanctification"]),
            tips,
        ));
        build_safety_warnings(&left, &report.safety_warnings, tips);
    }
    build_mod_risk_ladder(&left, report, true, tips);
    build_pre_lock_guard(&left, &report.pre_lock_checklist, true, tips);

    // ── Right Column: Top 5 Next Moves + Whittling + Sinistral/Dextral + Fracture + Base iLvl Breakpoints ──
    let right = GtkBox::new(Orientation::Vertical, 4);
    if !report.next_moves.is_empty() {
        build_next_moves_section(
            &right,
            &report.next_moves,
            report.weight_provenance,
            5,
            true,
            tips,
        );
    }
    right.append(&craft_section_header(
        "WHITTLING & ERASURE TARGETS",
        RichTooltip::new(
            "Omen of Whittling + Erasure Targets",
            "mechanic",
            "Shows exact removal targets for plain [[whittling|Omen of Whittling]], Sinistral Erasure (Prefix only), and Dextral Erasure (Suffix only).",
        )
        .keywords(&["whittling", "prefix", "suffix", "fracturing_orb"]),
        tips,
    ));
    build_whittling_strip(&right, "OMEN OF WHITTLING (ALL MODS)", &report.whittling, None, tips);
    if let Some(ref sin) = report.whittling_sinistral {
        build_whittling_strip(&right, "WHITTLING + SINISTRAL ERASURE (PREFIX)", sin, None, tips);
    }
    if let Some(ref dex) = report.whittling_dextral {
        build_whittling_strip(&right, "WHITTLING + DEXTRAL ERASURE (SUFFIX)", dex, None, tips);
    }

    right.append(&craft_section_header(
        "FRACTURING ORB EXACT ODDS",
        RichTooltip::new(
            "Fracturing Orb Rules",
            "mechanic",
            "Checks PoE 2's 4-mod minimum and the 1-in-3 (33.3%) unrevealed Desecrated mod trick.",
        )
        .keywords(&["fracturing_orb", "desecrated_mods"]),
        tips,
    ));
    build_fracture_strip(&right, report, tips);

    // Base & iLvl Breakpoints
    right.append(&craft_section_header(
        "BASE & ILVL BREAKPOINTS",
        explain_base_craft_hint(&report.base_hint),
        tips,
    ));
    let base_box = GtkBox::new(Orientation::Vertical, 2);
    base_box.add_css_class("craft-strip");
    if report.base_hint.worth_crafting {
        base_box.add_css_class("good");
    } else if !report.base_hint.missed_breakpoints.is_empty() {
        base_box.add_css_class("warn");
    }

    let base_hdr = Label::new(Some(&format!(
        "{} · iLv {} · Cap {}P / {}S ({}P / {}S open)",
        report.item.base_name,
        report.item.ilvl,
        report.item.max_prefixes,
        report.item.max_suffixes,
        report.item.open_prefixes,
        report.item.open_suffixes,
    )));
    base_hdr.set_xalign(0.0);
    base_hdr.set_wrap(true);
    base_hdr.add_css_class("tbl-new");
    base_box.append(&base_hdr);

    if !report.base_hint.headline.trim().is_empty() {
        let hl = Label::new(Some(report.base_hint.headline.trim()));
        hl.set_xalign(0.0);
        hl.set_wrap(true);
        hl.add_css_class("advice-text");
        base_box.append(&hl);
    }
    for u in &report.base_hint.unlocked_highlights {
        let l = Label::new(Some(&format!("✓ {u}")));
        l.set_xalign(0.0);
        l.set_wrap(true);
        l.add_css_class("diff-pos");
        base_box.append(&l);
    }
    for m in &report.base_hint.missed_breakpoints {
        let l = Label::new(Some(&format!("⚠ {m}")));
        l.set_xalign(0.0);
        l.set_wrap(true);
        l.add_css_class("diff-warn");
        base_box.append(&l);
    }
    if let Some(ref dt) = report.base_hint.drop_tier_note {
        let l = Label::new(Some(&format!("ℹ {dt}")));
        l.set_xalign(0.0);
        l.set_wrap(true);
        l.add_css_class("subtitle");
        base_box.append(&l);
    }
    tips.attach(&base_box, explain_base_craft_hint(&report.base_hint));
    right.append(&base_box);

    cols.append(&left);
    cols.append(&right);
    wrap_craft_scroll_scaled(body, &cols, (scroll_max_h - 50).max(200));
}

fn provenance_ui_meta(prov: WeightProvenance) -> (&'static str, &'static str, &'static str) {
    match prov {
        WeightProvenance::Deterministic => ("Det", "det", "det"),
        WeightProvenance::CalibratedEst => ("Cal Est.", "cal", "cal"),
        WeightProvenance::UnweightedRange => ("Range Est.", "est", "est"),
    }
}

fn build_next_moves_section(
    container: &GtkBox,
    moves: &[NextMoveRecommendation],
    overall_prov: WeightProvenance,
    limit: usize,
    detailed: bool,
    tips: &TooltipManager,
) {
    let shown: Vec<&NextMoveRecommendation> = moves.iter().take(limit).collect();
    if shown.is_empty() {
        return;
    }

    let hdr_row = GtkBox::new(Orientation::Horizontal, 6);
    hdr_row.set_margin_top(2);
    let hdr = craft_section_header(
        "TOP NEXT MOVES",
        RichTooltip::new(
            "Top Next Crafting Moves",
            "mechanic",
            "Legal PoE 2 1.0 crafting steps ranked by expected build value per Exalt using your live PoB 2 sensitivities, Alva market prices, and Crafting Wallet.",
        )
        .keywords(&[
            "craft_weights_provenance",
            "craft_wallet",
            "whittling",
            "fracturing_orb",
        ]),
        tips,
    );
    hdr.set_hexpand(true);
    hdr_row.append(&hdr);

    let (prov_lbl, prov_cls, _) = provenance_ui_meta(overall_prov);
    let prov_pill = Label::new(Some(prov_lbl));
    prov_pill.add_css_class("prov-pill");
    prov_pill.add_css_class(prov_cls);
    prov_pill.set_valign(Align::Center);
    tips.attach(
        &prov_pill,
        RichTooltip::new(
            format!("Weight Provenance: {}", overall_prov.badge_label()),
            "mechanic",
            overall_prov.tooltip(),
        )
        .badge(prov_lbl)
        .keywords(&["craft_weights_provenance"]),
    );
    hdr_row.append(&prov_pill);
    container.append(&hdr_row);

    let list = GtkBox::new(Orientation::Vertical, 2);
    for mv in shown {
        let row = GtkBox::new(Orientation::Vertical, 1);
        row.add_css_class("craft-move-row");

        let top = GtkBox::new(Orientation::Horizontal, 5);
        let act_l = Label::new(Some(&mv.action_label));
        act_l.set_xalign(0.0);
        act_l.set_hexpand(true);
        act_l.set_ellipsize(EllipsizeMode::End);
        act_l.set_max_width_chars(if detailed { 28 } else { 20 });
        act_l.add_css_class("tbl-new");
        top.append(&act_l);

        let hit_l = Label::new(Some(&mv.hit_label));
        hit_l.add_css_class("diff-pos");
        hit_l.set_ellipsize(EllipsizeMode::End);
        hit_l.set_max_width_chars(if detailed { 26 } else { 16 });
        hit_l.set_valign(Align::Center);
        top.append(&hit_l);

        let (m_lbl, m_cls, m_key) = provenance_ui_meta(mv.provenance);
        if mv.provenance != overall_prov {
            let mp = Label::new(Some(m_lbl));
            mp.add_css_class("prov-pill");
            mp.add_css_class(m_cls);
            mp.set_valign(Align::Center);
            top.append(&mp);
        }

        let cost_l = Label::new(Some(&mv.cost_label));
        cost_l.add_css_class("subtitle");
        cost_l.set_valign(Align::Center);
        top.append(&cost_l);

        if mv.owned_all {
            let own_l = Label::new(Some("✓"));
            own_l.add_css_class("wallet-owned-tag");
            own_l.set_valign(Align::Center);
            top.append(&own_l);
        }
        row.append(&top);

        let note_txt = match (mv.gain_note.trim(), mv.risk_note.trim()) {
            ("", "") => String::new(),
            (g, "") => g.to_string(),
            ("", r) => r.to_string(),
            (g, r) => format!("{g} · {r}"),
        };
        if !note_txt.is_empty() {
            let nl = Label::new(Some(&note_txt));
            nl.set_xalign(0.0);
            if detailed {
                nl.set_wrap(true);
                nl.set_max_width_chars(56);
            } else {
                nl.set_ellipsize(EllipsizeMode::End);
                nl.set_max_width_chars(36);
            }
            nl.add_css_class("subtitle");
            row.append(&nl);
        }

        let action = mv.action_label.clone();
        let hit = mv.hit_label.clone();
        let cost_ex = mv.cost_ex;
        let owned = mv.owned_all;
        let gain = mv.gain_note.clone();
        let risk = mv.risk_note.clone();
        tips.attach_dynamic(&row, move || {
            Some(explain_next_craft_move(
                &action, &hit, m_key, cost_ex, owned, &gain, &risk,
            ))
        });
        list.append(&row);
    }
    container.append(&list);
}

fn wallet_mode_tip_key(mode: BudgetMode) -> &'static str {
    match mode {
        BudgetMode::TradeLiquid => "liquid",
        BudgetMode::SsfOwnedOnly => "owned",
    }
}

fn wallet_valuation_tip_key(val: WalletValuationMode) -> &'static str {
    match val {
        WalletValuationMode::OpportunityCost => "market",
        WalletValuationMode::OwnedFree => "sunk",
    }
}

pub(crate) fn budget_preset_matches(active: Option<f64>, preset: Option<f64>) -> bool {
    match (active, preset) {
        (None, None) => true,
        (Some(a), Some(b)) if a.is_finite() && b.is_finite() => (a - b).abs() <= 1.5,
        _ => false,
    }
}

pub(crate) fn format_wallet_currency_name(canon_lower: &str) -> String {
    canon_lower
        .split_whitespace()
        .enumerate()
        .map(|(i, word)| {
            if i > 0 && matches!(word, "of" | "the" | "and" | "to") {
                word.to_string()
            } else {
                let mut chars = word.chars();
                match chars.next() {
                    Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
                    None => String::new(),
                }
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn wallet_currency_importance(canon_lower: &str) -> u8 {
    if canon_lower.contains("mirror")
        || canon_lower.contains("fracturing")
        || canon_lower.contains("divine")
        || canon_lower.contains("whittling")
        || canon_lower.contains("perfect ")
        || canon_lower.contains("ancient ")
        || canon_lower.contains("concentrated liquid")
        || canon_lower.starts_with("omen of sinistral")
        || canon_lower.starts_with("omen of dextral")
        || canon_lower.starts_with("omen of greater")
        || canon_lower.starts_with("omen of abyssal")
    {
        0
    } else if canon_lower.contains("greater ")
        || canon_lower.contains("annulment")
        || canon_lower.contains("chaos orb")
        || canon_lower.contains("preserved ")
        || canon_lower.starts_with("omen of ")
        || canon_lower.contains("liquid ")
        || canon_lower.starts_with("distilled ")
    {
        1
    } else {
        2
    }
}

/// Sorts owned wallet stacks by crafting tier importance, then count descending, then name.
pub(crate) fn sort_wallet_stacks(wallet: &WalletState) -> Vec<(String, String, u32)> {
    let mut rows: Vec<(String, String, u32)> = wallet
        .owned
        .iter()
        .filter(|(_, qty)| **qty > 0)
        .map(|(canon, &qty)| (canon.clone(), format_wallet_currency_name(canon), qty))
        .collect();
    rows.sort_by(|a, b| {
        wallet_currency_importance(&a.0)
            .cmp(&wallet_currency_importance(&b.0))
            .then_with(|| b.2.cmp(&a.2))
            .then_with(|| a.1.cmp(&b.1))
    });
    rows
}

/// Sub-tab 4: 2-Tier Crafting Wallet (`Trade Liquid` / `SSF Owned Only`, Valuation, Presets, Stash Stacks).
/// Zero text inputs — strictly `KeyboardMode::None` on Wayland!
fn build_wallet_subtab(
    body: &GtkBox,
    wallet: &WalletState,
    divine_ex_rate: f64,
    ui: OverlayUi,
    tips: &TooltipManager,
    scroll_max_h: i32,
) {
    let div_rate = if divine_ex_rate.is_finite() && divine_ex_rate > 1.0 {
        divine_ex_rate
    } else {
        100.0
    };
    let inner = GtkBox::new(Orientation::Vertical, 6);
    let owned_count = wallet.owned.len();

    // 1. Wallet Policy Card (Mode + Valuation + Budget Presets)
    let policy = GtkBox::new(Orientation::Vertical, 5);
    policy.add_css_class("craft-strip");
    policy.add_css_class("gold");

    let mode_lbl = match wallet.mode {
        BudgetMode::TradeLiquid => "Trade Liquid",
        BudgetMode::SsfOwnedOnly => "SSF Owned Only",
    };
    let val_lbl = match wallet.valuation {
        WalletValuationMode::OpportunityCost => "Opportunity Cost",
        WalletValuationMode::OwnedFree => "Owned = Free",
    };
    let budget_lbl = match wallet.budget_ex {
        Some(b) if b.is_finite() && b > 0.0 => format_price_ex(b, div_rate),
        _ => "Uncapped".to_string(),
    };
    let summary_l = Label::new(Some(&format!(
        "Wallet ({}) · {mode_lbl} · {val_lbl} · Cap: {budget_lbl} · {owned_count} stacks",
        if wallet.league.is_empty() {
            "Standard"
        } else {
            wallet.league.as_str()
        }
    )));
    summary_l.set_xalign(0.0);
    summary_l.set_wrap(true);
    summary_l.add_css_class("tbl-new");
    tips.attach(
        &summary_l,
        explain_wallet_mode(
            wallet_mode_tip_key(wallet.mode),
            wallet_valuation_tip_key(wallet.valuation),
            wallet.budget_ex,
            owned_count,
        ),
    );
    policy.append(&summary_l);

    // Mode pills row
    let mode_row = GtkBox::new(Orientation::Horizontal, 5);
    let ml = Label::new(Some("MODE"));
    ml.add_css_class("tbl-hdr");
    ml.set_valign(Align::Center);
    ml.set_width_chars(10);
    ml.set_xalign(0.0);
    mode_row.append(&ml);

    for (target_mode, label) in [
        (BudgetMode::TradeLiquid, "Trade Liquid"),
        (BudgetMode::SsfOwnedOnly, "SSF Owned Only"),
    ] {
        let btn = Button::with_label(label);
        btn.add_css_class("wallet-pill");
        if wallet.mode == target_mode {
            btn.add_css_class("active");
        }
        tips.attach(
            &btn,
            explain_wallet_mode(
                wallet_mode_tip_key(target_mode),
                wallet_valuation_tip_key(wallet.valuation),
                wallet.budget_ex,
                owned_count,
            ),
        );
        let ui_c = ui.clone();
        btn.connect_clicked(move |_| ui_c.request_set_wallet_mode(target_mode));
        mode_row.append(&btn);
    }
    policy.append(&mode_row);

    // Valuation pills row
    let val_row = GtkBox::new(Orientation::Horizontal, 5);
    let vl = Label::new(Some("VALUATION"));
    vl.add_css_class("tbl-hdr");
    vl.set_valign(Align::Center);
    vl.set_width_chars(10);
    vl.set_xalign(0.0);
    val_row.append(&vl);

    for (target_val, label) in [
        (WalletValuationMode::OpportunityCost, "Opportunity Cost"),
        (WalletValuationMode::OwnedFree, "Owned = Free"),
    ] {
        let btn = Button::with_label(label);
        btn.add_css_class("wallet-pill");
        if wallet.valuation == target_val {
            btn.add_css_class("active");
        }
        tips.attach(
            &btn,
            explain_wallet_mode(
                wallet_mode_tip_key(wallet.mode),
                wallet_valuation_tip_key(target_val),
                wallet.budget_ex,
                owned_count,
            ),
        );
        let ui_c = ui.clone();
        btn.connect_clicked(move |_| ui_c.request_set_wallet_valuation(target_val));
        val_row.append(&btn);
    }
    policy.append(&val_row);

    // Budget presets row (when TradeLiquid)
    if wallet.mode == BudgetMode::TradeLiquid {
        let bud_row = GtkBox::new(Orientation::Horizontal, 5);
        let bl = Label::new(Some("BUDGET CAP"));
        bl.add_css_class("tbl-hdr");
        bl.set_valign(Align::Center);
        bl.set_width_chars(10);
        bl.set_xalign(0.0);
        bud_row.append(&bl);

        let presets = WalletState::budget_presets(div_rate);
        let flow = FlowBox::new();
        flow.add_css_class("stage-flow");
        flow.set_selection_mode(SelectionMode::None);
        flow.set_homogeneous(false);
        flow.set_row_spacing(4);
        flow.set_column_spacing(4);
        flow.set_min_children_per_line(1);
        flow.set_max_children_per_line(6);
        flow.set_hexpand(true);

        for (label, preset_ex) in presets {
            let btn = Button::with_label(label);
            btn.add_css_class("wallet-pill");
            if budget_preset_matches(wallet.budget_ex, preset_ex) {
                btn.add_css_class("active");
            }
            tips.attach(
                &btn,
                explain_wallet_mode(
                    wallet_mode_tip_key(wallet.mode),
                    wallet_valuation_tip_key(wallet.valuation),
                    preset_ex,
                    owned_count,
                ),
            );
            let ui_c = ui.clone();
            btn.connect_clicked(move |_| ui_c.request_set_wallet_budget(preset_ex));
            flow.insert(&btn, -1);
            if let Some(fc) = btn.parent() {
                fc.set_focusable(false);
            }
        }
        bud_row.append(&flow);
        policy.append(&bud_row);
    }
    inner.append(&policy);

    // 2. Captured Stash Stacks section
    inner.append(&craft_section_header(
        &format!("CAPTURED STASH STACKS ({owned_count})"),
        explain_wallet_mode(
            wallet_mode_tip_key(wallet.mode),
            wallet_valuation_tip_key(wallet.valuation),
            wallet.budget_ex,
            owned_count,
        ),
        tips,
    ));

    let tip_l = Label::new(Some(
        "Hover any orb, omen, essence, or bone stack in stash and press Ctrl+C to sync counts automatically.",
    ));
    tip_l.set_xalign(0.0);
    tip_l.set_wrap(true);
    tip_l.set_max_width_chars(90);
    tip_l.add_css_class("subtitle");
    inner.append(&tip_l);

    let stacks = sort_wallet_stacks(wallet);
    if stacks.is_empty() {
        let empty = GtkBox::new(Orientation::Vertical, 2);
        empty.add_css_class("craft-strip");
        let el = Label::new(Some(
            "No stash currency stacks recorded yet for this league. Press Ctrl+C on your Exalted Orbs, Omens, Essences, or Abyssal Bones in stash to populate.",
        ));
        el.set_xalign(0.0);
        el.set_wrap(true);
        el.set_max_width_chars(88);
        el.add_css_class("advice-text");
        empty.append(&el);
        inner.append(&empty);
    } else {
        let list = GtkBox::new(Orientation::Vertical, 2);
        for (_canon, display, qty) in stacks {
            let row = GtkBox::new(Orientation::Horizontal, 6);
            row.add_css_class("craft-pool-row");

            let name_l = Label::new(Some(&display));
            name_l.set_xalign(0.0);
            name_l.set_hexpand(true);
            name_l.set_ellipsize(EllipsizeMode::End);
            name_l.set_max_width_chars(44);
            name_l.add_css_class("advice-text");

            let qty_l = Label::new(Some(&format!("×{qty}")));
            qty_l.add_css_class("wallet-owned-tag");
            qty_l.set_valign(Align::Center);

            let stack_tip = RichTooltip::new(
                format!("{display} (×{qty})"),
                "mechanic",
                format!(
                    "Tracked in your [[craft_wallet|Crafting Wallet]] for this league. Press Ctrl+C on your **{display}** stack in stash to refresh automatically, or use −1 / +1 mid-craft."
                ),
            )
            .keywords(&["craft_wallet"]);
            tips.attach(&name_l, stack_tip.clone());
            tips.attach(&qty_l, stack_tip);

            row.append(&name_l);
            row.append(&qty_l);

            let minus_btn = Button::with_label("−1");
            minus_btn.add_css_class("wallet-pill");
            minus_btn.set_valign(Align::Center);
            tips.attach(
                &minus_btn,
                RichTooltip::new(
                    format!("Deduct 1× {display}"),
                    "control",
                    "Decrements your tracked stack by 1 after clicking an orb, Omen, Essence, or Bone mid-craft.",
                )
                .keywords(&["craft_wallet"]),
            );
            {
                let ui_c = ui.clone();
                let nm = display.clone();
                minus_btn.connect_clicked(move |_| ui_c.request_adjust_wallet_stack(nm.clone(), -1));
            }
            row.append(&minus_btn);

            let plus_btn = Button::with_label("+1");
            plus_btn.add_css_class("wallet-pill");
            plus_btn.set_valign(Align::Center);
            tips.attach(
                &plus_btn,
                RichTooltip::new(
                    format!("Add 1× {display}"),
                    "control",
                    "Increments your tracked stack by 1.",
                )
                .keywords(&["craft_wallet"]),
            );
            {
                let ui_c = ui.clone();
                let nm = display.clone();
                plus_btn.connect_clicked(move |_| ui_c.request_adjust_wallet_stack(nm.clone(), 1));
            }
            row.append(&plus_btn);

            list.append(&row);
        }
        inner.append(&list);
    }

    wrap_craft_scroll_scaled(body, &inner, (scroll_max_h - 50).max(200));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::craft::{CraftItemState, FractureOutcome, ItemRarity};
    use crate::types::BaseCraftHint;

    fn mk_mod(
        index: usize,
        slot: AffixSlot,
        line: &str,
        tier_ilvl: Option<u8>,
        is_fractured: bool,
    ) -> ResolvedCraftMod {
        ResolvedCraftMod {
            index,
            mod_id: None,
            group: format!("G{index}"),
            slot,
            affix_name: None,
            tier_rank: Some(2),
            tier_ilvl,
            is_fractured,
            is_desecrated: false,
            is_unrevealed_desecrated: false,
            is_bloodmarked: false,
            grants_skill: false,
            mod_tags: Vec::new(),
            added_tags: Vec::new(),
            line: line.to_string(),
        }
    }

    fn mk_report(mods: Vec<ResolvedCraftMod>, risks: Vec<ModRemovalDelta>) -> DeterministicCraftReport {
        let item = CraftItemState {
            item_class: "Boots".to_string(),
            item_type: "Boots".to_string(),
            rarity: ItemRarity::Rare,
            item_name: "Storm Stride".to_string(),
            base_name: "Satin Slippers".to_string(),
            ilvl: 82,
            drop_tier: None,
            unidentified: false,
            max_prefixes: 3,
            max_suffixes: 3,
            rare_max_prefixes: 3,
            rare_max_suffixes: 3,
            open_prefixes: 1,
            open_suffixes: 1,
            quality: 20,
            max_quality: 20,
            catalyst_kind: None,
            sockets: 1,
            max_sockets: 1,
            filled_rune_sockets: 1,
            empty_sockets: 0,
            runes: vec!["+12% Fire Res".to_string()],
            anoint: None,
            corrupted: false,
            mirrored: false,
            sanctified: false,
            runeforged: false,
            is_advanced_copy: true,
            implicit_lines: Vec::new(),
            enchant_lines: Vec::new(),
            explicit_mods: mods,
            effective_tags: std::collections::HashSet::new(),
            hybrid_ambiguous: false,
            hybrid_warning: None,
        };
        let whittling = item.whittling_target();
        DeterministicCraftReport {
            item,
            craftable: true,
            status_label: "Craftable (1/3P · 1/3S open)".to_string(),
            whittling,
            whittling_sinistral: None,
            whittling_dextral: None,
            fracture: FractureOutcome {
                eligible: true,
                ineligible_reason: None,
                total_explicit_mods: 4,
                fracturable_mod_indices: vec![0, 1, 2, 3],
                per_mod_probability: 0.25,
                uses_unrevealed_desecrated_trick: false,
                summary: "1 in 4".to_string(),
            },
            safety_warnings: Vec::new(),
            pre_lock_checklist: Vec::new(),
            base_hint: BaseCraftHint::default(),
            available_essences: Vec::new(),
            prefix_pool: Vec::new(),
            suffix_pool: Vec::new(),
            bloodmarked_pool: Vec::new(),
            mod_removal_risks: risks,
            next_moves: Vec::new(),
            weight_provenance: crate::craft::WeightProvenance::Deterministic,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn mk_pool_entry(
        mod_id: &str,
        pool: ModPoolKind,
        slot: AffixSlot,
        group: &str,
        stat: &str,
        ilvl: u8,
        rank: u8,
        total: u8,
        tags: &[&str],
        already_on: bool,
    ) -> PoolEntryView {
        PoolEntryView {
            mod_id: mod_id.to_string(),
            pool,
            slot,
            affix_name: mod_id.to_string(),
            group: group.to_string(),
            stat_line: stat.to_string(),
            required_ilvl: ilvl,
            tier_rank: rank,
            total_tiers: total,
            mod_tags: tags.iter().map(|s| (*s).to_string()).collect(),
            added_tags: Vec::new(),
            trade_hashes: Vec::new(),
            already_on_item_group: already_on,
        }
    }

    #[test]
    fn mod_risk_ladder_sorts_cheapest_to_costliest_and_tags_roles() {
        let mods = vec![
            mk_mod(0, AffixSlot::Prefix, "+120 to maximum Life", Some(75), true),
            mk_mod(1, AffixSlot::Suffix, "+42% to Fire Resistance", Some(72), false),
            mk_mod(2, AffixSlot::Prefix, "35% increased Movement Speed", Some(82), false),
            mk_mod(3, AffixSlot::Suffix, "+10% Light Radius", Some(12), false),
            mk_mod(4, AffixSlot::Prefix, "+25 to Energy Shield", Some(35), false),
        ];
        let risks = vec![
            ModRemovalDelta {
                mod_index: 0,
                mod_line: "+120 to maximum Life".to_string(),
                dps_delta_pct: 0.0,
                ehp_delta_pct: -18.0,
                max_hit_delta: -600.0,
                res_uncapped: Vec::new(),
            },
            ModRemovalDelta {
                mod_index: 1,
                mod_line: "+42% to Fire Resistance".to_string(),
                dps_delta_pct: 0.0,
                ehp_delta_pct: -12.0,
                max_hit_delta: -500.0,
                res_uncapped: vec!["Fire".to_string()],
            },
            ModRemovalDelta {
                mod_index: 2,
                mod_line: "35% increased Movement Speed".to_string(),
                dps_delta_pct: -24.5,
                ehp_delta_pct: 0.0,
                max_hit_delta: 0.0,
                res_uncapped: Vec::new(),
            },
            ModRemovalDelta {
                mod_index: 3,
                mod_line: "+10% Light Radius".to_string(),
                dps_delta_pct: 0.0,
                ehp_delta_pct: 0.0,
                max_hit_delta: 0.0,
                res_uncapped: Vec::new(),
            },
            ModRemovalDelta {
                mod_index: 4,
                mod_line: "+25 to Energy Shield".to_string(),
                dps_delta_pct: 0.0,
                ehp_delta_pct: -3.2,
                max_hit_delta: -80.0,
                res_uncapped: Vec::new(),
            },
        ];

        let report = mk_report(mods, risks);
        let ranked = rank_mod_risks(&report);

        // Order: Light Radius (0%, Whittle) -> ES (-3.2%, Caution) -> Move Speed (-24.5%, ★ Protect)
        //        -> Fire Res (Uncaps Fire) -> Fractured Life (Locked at end)
        let order: Vec<usize> = ranked.iter().map(|r| r.mod_index).collect();
        assert_eq!(order, vec![3, 4, 2, 1, 0]);
        assert_eq!(ranked[0].role_label, "Whittle");
        assert!(ranked[0].is_whittle_target);
        assert_eq!(ranked[1].role_label, "Caution");
        assert_eq!(ranked[2].role_label, "★ Protect");
        assert_eq!(ranked[3].role_label, "Uncaps Res");
        assert_eq!(ranked[4].role_label, "Locked");
        assert!(ranked[4].is_fractured);
    }

    #[test]
    fn pool_grouping_filtering_and_multi_term_search_work() {
        let mut rep = mk_report(Vec::new(), Vec::new());
        rep.prefix_pool = vec![
            mk_pool_entry(
                "Life1",
                ModPoolKind::Item,
                AffixSlot::Prefix,
                "IncreasedLife",
                "+(100-119) to maximum Life",
                75,
                1,
                8,
                &["resource", "life"],
                true,
            ),
            mk_pool_entry(
                "Life2",
                ModPoolKind::Item,
                AffixSlot::Prefix,
                "IncreasedLife",
                "+(80-99) to maximum Life",
                64,
                2,
                8,
                &["resource", "life"],
                true,
            ),
            mk_pool_entry(
                "MoveSpd1",
                ModPoolKind::Item,
                AffixSlot::Prefix,
                "MovementVelocity",
                "35% increased Movement Speed",
                82,
                1,
                7,
                &["speed"],
                false,
            ),
            mk_pool_entry(
                "DesecLife",
                ModPoolKind::Veiled,
                AffixSlot::Prefix,
                "AbyssLife",
                "+(60-75) to maximum Life / +(10-15)% Chaos Resistance",
                78,
                1,
                2,
                &["life", "chaos"],
                false,
            ),
        ];
        rep.suffix_pool = vec![mk_pool_entry(
            "FireRes1",
            ModPoolKind::Item,
            AffixSlot::Suffix,
            "FireResistance",
            "+(41-45)% to Fire Resistance",
            72,
            1,
            8,
            &["elemental", "fire", "resistance"],
            false,
        )];
        rep.bloodmarked_pool = vec![mk_pool_entry(
            "BloodSkill1",
            ModPoolKind::Bloodmarked,
            AffixSlot::Suffix,
            "BloodOffering",
            "Grants Skill: Level 18 Blood Offering",
            78,
            1,
            1,
            &["blood"],
            false,
        )];

        let counts = compute_pool_counts(&rep);
        assert_eq!(counts.prefix, 3); // Life1+Life2 merged into 1 group!
        assert_eq!(counts.suffix, 1);
        assert_eq!(counts.bloodmarked, 1);
        assert_eq!(counts.desecrated, 1);
        assert_eq!(counts.all, 5);

        // Non-blocked appear before blocked (`already_on_item_group`)
        let pre = filter_grouped_pool(&rep, CraftPoolFilter::Prefix, "");
        assert_eq!(pre.len(), 3);
        assert_eq!(pre[0].group, "MovementVelocity");
        assert_eq!(pre[1].group, "AbyssLife");
        assert_eq!(pre[2].group, "IncreasedLife");
        assert!(pre[2].already_on_item_group);
        assert_eq!(pre[2].best_tier_rank, 1);
        assert_eq!(pre[2].worst_tier_rank, 2);
        assert_eq!(pre[2].min_ilvl, 64);
        assert_eq!(pre[2].best_ilvl, 75);

        // Multi-term case-insensitive search across tags & stats
        let fire_res = filter_grouped_pool(&rep, CraftPoolFilter::All, "FIRE resistance");
        assert_eq!(fire_res.len(), 1);
        assert_eq!(fire_res[0].group, "FireResistance");

        let blood = filter_grouped_pool(&rep, CraftPoolFilter::Bloodmarked, "offering");
        assert_eq!(blood.len(), 1);
        assert_eq!(blood[0].group, "BloodOffering");

        let desec = filter_grouped_pool(&rep, CraftPoolFilter::Desecrated, "chaos");
        assert_eq!(desec.len(), 1);
        assert_eq!(desec[0].group, "AbyssLife");
    }

    #[test]
    fn expanded_width_clamps_safely_across_monitor_sizes() {
        // 1920x1080 at 1.0x with 510px compact -> ~842px
        let w_1080 = compute_expanded_card_width(
            510,
            1.0,
            MonitorMetrics { width: 1920, height: 1080 },
        );
        assert_eq!(w_1080, 842);

        // Very narrow compact width (400px) at 1.0x -> floored at 760px when monitor allows
        let w_floor = compute_expanded_card_width(
            400,
            1.0,
            MonitorMetrics { width: 1920, height: 1080 },
        );
        assert_eq!(w_floor, 760);

        // Large 4K at 1.0x with 650px compact (1073px desired) -> capped at 960px
        let w_cap = compute_expanded_card_width(
            650,
            1.0,
            MonitorMetrics { width: 3840, height: 2160 },
        );
        assert_eq!(w_cap, 960);

        // 2560x1440 at 1.28x zoom -> clamp bounds scale proportionally so width grows cleanly
        let w_1440 = compute_expanded_card_width(
            653,
            1.28,
            MonitorMetrics { width: 2560, height: 1440 },
        );
        assert_eq!(w_1440, 1077);

        // Small monitor (800px wide) at 1.0x -> clamped safely to mon.width - 24 = 776px
        let w_small = compute_expanded_card_width(
            510,
            1.0,
            MonitorMetrics { width: 800, height: 600 },
        );
        assert_eq!(w_small, 776);

        // Expanded scroll height reserves scaled chrome headroom (330*scale) so total fits viewport
        let h_1080 = compute_expanded_scroll_max_height(
            380,
            1.0,
            MonitorMetrics { width: 1920, height: 1080 },
        );
        assert_eq!(h_1080, 670);
        assert!(h_1080 + expanded_chrome_headroom(1.0) <= 1080);

        // High zoom (1.5x) on 1080p caps scroll height so scaled chrome never clips bottom edge
        let h_1080_zoom = compute_expanded_scroll_max_height(
            518,
            1.5,
            MonitorMetrics { width: 1920, height: 1080 },
        );
        assert!(h_1080_zoom + expanded_chrome_headroom(1.5) <= 1080);

        // Steam Deck (1280x800 at 0.78x) fits with headroom
        let h_deck = compute_expanded_scroll_max_height(
            296,
            0.78,
            MonitorMetrics { width: 1280, height: 800 },
        );
        assert_eq!(h_deck, 496);
        assert!(h_deck + expanded_chrome_headroom(0.78) <= 800);
    }

    #[test]
    fn has_editable_entries_gating_keeps_compact_mode_keyboard_none() {
        // Compact mode ALWAYS false (KeyboardMode::None) regardless of sub-tab or report
        assert!(!craft_has_editable_entries(false, CraftSubTab::Pool, true));
        assert!(!craft_has_editable_entries(false, CraftSubTab::Essences, true));
        assert!(!craft_has_editable_entries(false, CraftSubTab::Audit, true));
        assert!(!craft_has_editable_entries(false, CraftSubTab::Pool, false));

        // Expanded mode ONLY true on Pool with a loaded report!
        assert!(craft_has_editable_entries(true, CraftSubTab::Pool, true));
        assert!(!craft_has_editable_entries(true, CraftSubTab::Pool, false));
        assert!(!craft_has_editable_entries(true, CraftSubTab::Essences, true));
        assert!(!craft_has_editable_entries(true, CraftSubTab::Audit, true));
        assert!(!craft_has_editable_entries(true, CraftSubTab::Wallet, true));
        assert!(!craft_has_editable_entries(false, CraftSubTab::Wallet, true));
    }

    #[test]
    fn wallet_stack_sorting_title_casing_and_preset_matching() {
        let mut w = WalletState::new("Standard");
        w.add_to_stack("Exalted Orb", 120);
        w.add_to_stack("Omen of Whittling", 2);
        w.add_to_stack("Greater Exalted Orb", 14);
        w.add_to_stack("Divine Orb", 6);
        w.add_to_stack("Orb of Annulment", 9);

        let sorted = sort_wallet_stacks(&w);
        assert_eq!(sorted.len(), 5);
        // Tier 0 high-impact first (Divine 6 > Whittling 2), then Tier 1 (Greater Exalt 14 > Annul 9), then Tier 2 (Exalt 120)
        assert_eq!(sorted[0].1, "Divine Orb");
        assert_eq!(sorted[1].1, "Omen of Whittling");
        assert_eq!(sorted[2].1, "Greater Exalted Orb");
        assert_eq!(sorted[3].1, "Orb of Annulment");
        assert_eq!(sorted[4].1, "Exalted Orb");

        assert_eq!(
            format_wallet_currency_name("omen of sinistral exaltation"),
            "Omen of Sinistral Exaltation"
        );
        assert_eq!(
            format_wallet_currency_name("essence of the abyss"),
            "Essence of the Abyss"
        );

        assert!(budget_preset_matches(None, None));
        assert!(!budget_preset_matches(Some(100.0), None));
        assert!(budget_preset_matches(Some(300.0), Some(300.0)));
        assert!(budget_preset_matches(Some(301.0), Some(300.0)));
        assert!(!budget_preset_matches(Some(500.0), Some(300.0)));
    }

    #[test]
    fn craft_ui_state_rejects_stale_item_and_slot_mismatch() {
        let rep = Rc::new(mk_report(Vec::new(), Vec::new()));
        let mut st = CraftUiState {
            report: Some(("item_a".to_string(), Rc::clone(&rep))),
            report_slot: Some("Ring 1".to_string()),
            loading_raw: Some("item_b".to_string()),
            loading_slot: Some("Ring 2".to_string()),
            ..Default::default()
        };

        assert!(st.report_for("item_a", "Ring 1").is_some());
        assert!(st.report_for("item_a", "Ring 2").is_none());
        assert!(st.report_for("item_b", "Ring 1").is_none());
        assert!(st.report_for("", "Ring 1").is_none());

        assert!(st.is_loading_for("item_b", "Ring 2"));
        assert!(!st.is_loading_for("item_b", "Ring 1"));
        assert!(!st.is_loading_for("item_a", "Ring 2"));

        st.invalidate_report();
        assert!(st.report_for("item_a", "Ring 1").is_none());
        assert!(!st.is_loading_for("item_b", "Ring 2"));

        // Clear loading respects generation matching & wildcard 0
        let gen1 = st.start_background_refresh("item_c", "Boots");
        assert!(st.is_loading_for("item_c", "Boots"));
        assert!(!st.clear_loading(gen1 + 77));
        assert!(st.is_loading_for("item_c", "Boots"));
        assert!(st.clear_loading(gen1));
        assert!(!st.is_loading_for("item_c", "Boots"));

        let _gen2 = st.start_background_refresh("item_d", "Helmet");
        assert!(st.clear_loading(0));
        assert!(!st.is_loading_for("item_d", "Helmet"));

        // Reset pool search clears query and restores All filter
        st.search_query = "chaos res".to_string();
        st.pool_filter = CraftPoolFilter::Suffix;
        st.reset_pool_search();
        assert!(st.search_query.is_empty());
        assert_eq!(st.pool_filter, CraftPoolFilter::All);
    }

    #[test]
    fn mod_risk_handles_whittle_uncap_hazard_and_non_finite_deltas() {
        let mods = vec![
            mk_mod(0, AffixSlot::Suffix, "+38% to Cold Resistance", Some(15), false),
            mk_mod(1, AffixSlot::Prefix, "+15 Strength", Some(50), false),
        ];
        let risks = vec![
            ModRemovalDelta {
                mod_index: 0,
                mod_line: "+38% to Cold Resistance".to_string(),
                dps_delta_pct: 0.0,
                ehp_delta_pct: -10.0,
                max_hit_delta: -400.0,
                res_uncapped: vec!["Cold".to_string()],
            },
            ModRemovalDelta {
                mod_index: 1,
                mod_line: "+15 Strength".to_string(),
                dps_delta_pct: f64::NAN,
                ehp_delta_pct: f64::NEG_INFINITY,
                max_hit_delta: f64::INFINITY,
                res_uncapped: Vec::new(),
            },
        ];
        let rep = mk_report(mods, risks);
        let ranked = rank_mod_risks(&rep);
        assert_eq!(ranked.len(), 2);
        // NaN/Inf sanitized to 0 -> Safe and sorted first
        assert_eq!(ranked[0].mod_index, 1);
        assert_eq!(ranked[0].role_label, "Safe");
        assert!(ranked[0].loss_score.is_finite());
        // Cold Res is BOTH the lowest-iLv Whittling target AND uncaps Cold -> danger tag!
        assert_eq!(ranked[1].mod_index, 0);
        assert!(ranked[1].is_whittle_target);
        assert_eq!(ranked[1].role_label, "⚠ Whittle · Uncaps");
        assert_eq!(ranked[1].role_css, "protect");
    }

    #[test]
    fn prelock_pills_distinguish_sockets_and_runes_socketed() {
        let sock_item = PreLockCheckItem {
            label: "Max Artificer Sockets (2/2)".into(),
            applicable: true,
            passed: true,
            detail: "2/2 sockets".into(),
        };
        let rune_item = PreLockCheckItem {
            label: "Runes / Soul Cores Socketed".into(),
            applicable: true,
            passed: false,
            detail: "1 empty socket".into(),
        };
        assert_eq!(short_prelock_pill_text(&sock_item), "✓ Sockets");
        assert_eq!(short_prelock_pill_text(&rune_item), "⚠ Runes");
    }
}
