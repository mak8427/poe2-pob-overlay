use super::price_queue::{PriceQueueUiState, build_ange_safety_strip, build_price_queue_view};
use super::{format_price_meta_demand_line, should_show_meta_demand};
use crate::types::{
    ComparableListing, ComparisonResult, PriceConfidence, PriceEstimate, PriceFilterSpec,
    PriceQueryOptions, PriceSource,
};
use crate::ui::OverlayUi;
use crate::ui::assets::{
    CdnWarmState, ICON_CERT_ORANGE, ICON_CERT_RED, ICON_FIXER_WARN, ICON_MERCHANT, ICON_SYNC,
    ICON_TRADE_EXT, currency_orb_widget, icon_button, icon_widget,
};
use crate::ui::format::{
    diff_cls, fmt_pct, format_age_hours, format_price_alt, format_price_ex, format_wait_hours,
    has_price_spread, is_offline_estimate, make_kpi, section_header_with_tip, wrap_scroll_scaled,
};
use crate::ui::scaling::scale_px;
use crate::ui::tooltip::TooltipManager;
use crate::ui::tooltip_content::{
    RichTooltip, explain_comp_listing, explain_control, explain_dump_queue_button,
    explain_histogram_bucket, explain_meta_demand, explain_price_error, explain_price_filter_row,
    explain_price_kpi, explain_reforge_ev, explain_sellability_strip, glossary_tooltip,
};
use gtk4::glib;
use gtk4::prelude::*;
use gtk4::{
    Align, Box as GtkBox, Button, Entry, EventControllerFocus, FlowBox, Label, Orientation,
    ProgressBar, SelectionMode,
};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

#[derive(Clone)]
pub(crate) struct PriceDraft {
    pub(crate) filters: Vec<PriceFilterSpec>,
    pub filters_edited: bool,
    pub filters_expanded: bool,
    pub(crate) same_base: bool,
    pub(crate) instant_only: bool,
    pub(crate) match_corrupted: bool,
    pub(crate) min_roll_ratio: f64,
}

impl PriceDraft {
    pub(crate) fn from_estimate(p: &PriceEstimate) -> Self {
        let filters = if !p.active_filters.is_empty() {
            p.active_filters.clone()
        } else if let Some(custom) = &p.options.custom_filters {
            custom.clone()
        } else {
            Vec::new()
        };
        Self {
            filters,
            filters_edited: p.options.custom_filters.is_some(),
            filters_expanded: false,
            same_base: p.options.same_base,
            instant_only: p.options.instant_only,
            match_corrupted: p.options.match_corrupted,
            min_roll_ratio: if p.options.min_roll_ratio.is_finite()
                && p.options.min_roll_ratio > 0.0
            {
                p.options.min_roll_ratio
            } else {
                0.85
            },
        }
    }
}

/// Expected number of filters hydrated by [`PriceDraft::from_estimate`].
fn expected_estimate_filter_len(p: &PriceEstimate) -> usize {
    if !p.active_filters.is_empty() {
        p.active_filters.len()
    } else {
        p.options.custom_filters.as_ref().map_or(0, Vec::len)
    }
}

/// Returns `true` when an existing `PriceDraft` in `draft_store` still matches `candidate_raw`
/// and the estimate's filter list length (including `options.custom_filters` fallback).
pub(super) fn should_reuse_price_draft(
    stored: Option<&(String, PriceDraft)>,
    candidate_raw: &str,
    p: &PriceEstimate,
) -> bool {
    let expected_len = expected_estimate_filter_len(p);
    stored.is_some_and(|(raw, d)| raw == candidate_raw && d.filters.len() == expected_len)
}

fn format_expand_filters_label(expanded: bool, enabled_cnt: usize, total_filters: usize) -> String {
    if expanded {
        format!("Show top 2 ▴ ({enabled_cnt}/{total_filters} active)")
    } else {
        format!("Edit all ({total_filters}) ▾")
    }
}

/// Indices of filters to show in the compact (collapsed) `SEARCH CRITERIA` preview:
/// up to 2 rows, preferring enabled filters first so the active query criteria are always shown.
pub(super) fn visible_filter_indices(filters: &[PriceFilterSpec], expanded: bool) -> Vec<usize> {
    if expanded || filters.len() <= 2 {
        return (0..filters.len()).collect();
    }
    let mut picked: Vec<usize> = filters
        .iter()
        .enumerate()
        .filter(|(_, f)| f.enabled)
        .map(|(i, _)| i)
        .take(2)
        .collect();
    if picked.len() < 2 {
        for i in 0..filters.len() {
            if !picked.contains(&i) {
                picked.push(i);
                if picked.len() == 2 {
                    break;
                }
            }
        }
    }
    picked
}

fn short_confidence(conf: PriceConfidence) -> &'static str {
    match conf {
        PriceConfidence::High => "HIGH",
        PriceConfidence::Medium => "MED",
        PriceConfidence::Low | PriceConfidence::None => "LOW",
    }
}

fn confidence_badge_class(conf: PriceConfidence) -> &'static str {
    match conf {
        PriceConfidence::High => "conf-high",
        PriceConfidence::Medium => "conf-med",
        PriceConfidence::Low | PriceConfidence::None => "conf-low",
    }
}

fn confidence_kpi_tone(conf: PriceConfidence) -> &'static str {
    match conf {
        PriceConfidence::High => "pos",
        PriceConfidence::Medium => "warn",
        PriceConfidence::Low | PriceConfidence::None => "neg",
    }
}

fn scaled_min_value(item_value: f64, ratio: f64) -> f64 {
    if !item_value.is_finite() || item_value <= 0.0 {
        return 0.0;
    }
    let raw = item_value * ratio;
    if (item_value - item_value.round()).abs() < 0.01 {
        raw.floor().max(1.0)
    } else {
        ((raw * 10.0).floor() / 10.0).max(0.1)
    }
}

fn format_filter_number(v: f64) -> String {
    if !v.is_finite() || v < 0.0 {
        return String::new();
    }
    if (v - v.round()).abs() < 0.05 {
        format!("{:.0}", v.round())
    } else {
        format!("{v:.1}")
    }
}

pub(super) fn format_min_entry_value(min_value: Option<f64>) -> String {
    match min_value {
        Some(v) if v.is_finite() && v >= 0.0 => format_filter_number(v),
        _ => String::new(),
    }
}

fn is_upper_bound_filter(id: &str) -> bool {
    id == "req.lvl_max" || id == "type.ilvl_max" || id.ends_with("#max")
}

pub(super) fn format_item_roll_suffix(spec: &PriceFilterSpec) -> Option<String> {
    if !spec.item_value.is_finite() || spec.item_value <= 0.0 {
        return None;
    }
    let num = format_filter_number(spec.item_value);
    if spec.id == "req.lvl_max" {
        Some(format!("(Lv {num})"))
    } else if spec.label.contains('%') {
        Some(format!("({num}%)"))
    } else {
        Some(format!("({num})"))
    }
}

fn parse_min_entry_text(text: &str) -> Result<Option<f64>, ()> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.starts_with('+') || trimmed.starts_with('-') {
        return Err(());
    }
    match trimmed.parse::<f64>() {
        Ok(v) if v.is_finite() && v >= 0.0 => Ok(Some(v)),
        _ => Err(()),
    }
}

/// Applies an editable min-value `Entry` text change into `spec`.
/// Returns `Ok(true)` when typing a valid number into a disabled row auto-enabled it,
/// `Ok(false)` on valid update/clear without changing enabled state, or `Err(())` on invalid input.
pub(super) fn apply_min_entry_edit(spec: &mut PriceFilterSpec, text: &str) -> Result<bool, ()> {
    match parse_min_entry_text(text)? {
        Some(v) => {
            spec.min_value = Some(v);
            let auto_enabled = !spec.enabled;
            if auto_enabled {
                spec.enabled = true;
            }
            Ok(auto_enabled)
        }
        None => {
            spec.min_value = None;
            Ok(false)
        }
    }
}

/// Toggles filter `index` inside `draft`, marking `filters_edited = true`.
pub(super) fn apply_draft_filter_toggle(draft: &mut PriceDraft, index: usize) -> Option<bool> {
    let f = draft.filters.get_mut(index)?;
    f.enabled = !f.enabled;
    draft.filters_edited = true;
    Some(f.enabled)
}

/// Applies a user `min_entry` text edit to filter `index` inside `draft`, marking
/// `filters_edited = true` only when the edit parses cleanly.
pub(super) fn apply_draft_min_entry_edit(
    draft: &mut PriceDraft,
    index: usize,
    text: &str,
) -> Option<Result<bool, ()>> {
    let f = draft.filters.get_mut(index)?;
    let res = apply_min_entry_edit(f, text);
    if res.is_ok() {
        draft.filters_edited = true;
    }
    Some(res)
}

/// Recomputes each numeric filter's `min_value` proportionally from `item_value * ratio`,
/// marks `filters_edited = true`, and returns `(filter_index, formatted_entry_text)` pairs
/// for syncing visible `Entry` widgets.
pub(super) fn apply_roll_ratio_to_draft(
    draft: &mut PriceDraft,
    ratio: f64,
) -> Vec<(usize, String)> {
    draft.min_roll_ratio = ratio;
    draft.filters_edited = true;
    let mut updates = Vec::new();
    for (fi, spec) in draft.filters.iter_mut().enumerate() {
        // Keep Item Level, Character Level Cap, and small integer +Skills/Charm Slot anchors
        // intact when adjusting stat roll floor tolerance (so 75% never floors +2 Skills to +1).
        if matches!(spec.id.as_str(), "type.ilvl" | "misc.ilvl" | "req.lvl_max") {
            continue;
        }
        let lbl_low = spec.label.to_ascii_lowercase();
        if spec.item_value <= 2.0
            && (lbl_low.contains("level of") || lbl_low.contains("charm slot"))
        {
            continue;
        }
        if spec.min_value.is_some() && spec.item_value.is_finite() && spec.item_value > 0.0 {
            let scaled = scaled_min_value(spec.item_value, ratio);
            spec.min_value = Some(scaled);
            updates.push((fi, format_min_entry_value(spec.min_value)));
        }
    }
    updates
}

pub(super) fn build_reprice_options(d: &PriceDraft) -> PriceQueryOptions {
    PriceQueryOptions {
        same_base: d.same_base,
        instant_only: d.instant_only,
        match_corrupted: d.match_corrupted,
        min_roll_ratio: d.min_roll_ratio,
        custom_filters: if d.filters_edited && !d.filters.is_empty() {
            Some(d.filters.clone())
        } else {
            None
        },
    }
}

pub(super) fn price_body_has_editable_entries(
    price: Option<&PriceEstimate>,
    price_only: bool,
    compact: bool,
    filter_count: usize,
) -> bool {
    let Some(p) = price else {
        return false;
    };
    if p.loading {
        return false;
    }
    let show_editor = !compact && (filter_count > 0 || !price_only);
    show_editor && filter_count > 0
}

/// Finds the single histogram bucket containing `fair_ex` using half-open `[min_ex, max_ex)`
/// intervals for all non-final buckets (and closed `[min_ex, max_ex]` for the final bucket or
/// zero-width single-price buckets) so boundary values never highlight two adjacent buckets.
pub(super) fn fair_histogram_bucket_index(
    buckets: &[crate::types::PriceBucket],
    fair_ex: f64,
) -> Option<usize> {
    if !fair_ex.is_finite() || fair_ex <= 0.0 || buckets.is_empty() {
        return None;
    }
    let last = buckets.len() - 1;
    buckets.iter().enumerate().find_map(|(i, b)| {
        let lo = if i == 0 {
            b.min_ex * (1.0 - 1e-9)
        } else {
            b.min_ex
        };
        let hi = if i == last {
            b.max_ex * (1.0 + 1e-9)
        } else {
            b.max_ex
        };
        let in_bucket = if i == last || b.min_ex >= b.max_ex {
            fair_ex >= lo && fair_ex <= hi
        } else {
            fair_ex >= lo && fair_ex < hi
        };
        in_bucket.then_some(i)
    })
}

/// Picks the histogram bar to highlight for `fair_ex`: prefers exact containment via
/// `fair_histogram_bucket_index`, and if slope adjustment or discrete price collapsing places
/// `fair_ex` slightly beside a discrete bar (within 3× of the histogram span), highlights the
/// nearest populated bar in log-price space so Fair Value is still anchored visually.
pub(super) fn highlight_histogram_bucket_index(
    buckets: &[crate::types::PriceBucket],
    fair_ex: f64,
) -> Option<usize> {
    if let Some(exact) = fair_histogram_bucket_index(buckets, fair_ex) {
        return Some(exact);
    }
    if !fair_ex.is_finite() || fair_ex <= 0.0 || buckets.is_empty() {
        return None;
    }
    let min_all = buckets
        .iter()
        .filter(|b| b.count > 0 && b.min_ex > 0.0)
        .map(|b| b.min_ex)
        .fold(f64::INFINITY, f64::min);
    let max_all = buckets
        .iter()
        .filter(|b| b.count > 0 && b.max_ex > 0.0)
        .map(|b| b.max_ex)
        .fold(0.0_f64, f64::max);
    if !min_all.is_finite() || max_all <= 0.0 || fair_ex < min_all / 3.0 || fair_ex > max_all * 3.0
    {
        return None;
    }
    let fair_ln = fair_ex.ln();
    buckets
        .iter()
        .enumerate()
        .filter(|(_, b)| b.count > 0 && b.min_ex > 0.0 && b.max_ex > 0.0)
        .min_by(|(_, a), (_, b)| {
            let mid_a = (a.min_ex * a.max_ex).sqrt().ln();
            let mid_b = (b.min_ex * b.max_ex).sqrt().ln();
            (mid_a - fair_ln).abs().total_cmp(&(mid_b - fair_ln).abs())
        })
        .map(|(i, _)| i)
}

fn has_invalid_filter_entry(entries: &[glib::WeakRef<Entry>]) -> bool {
    entries.iter().any(|w| {
        w.upgrade()
            .is_some_and(|e| e.has_css_class("filter-entry-invalid"))
    })
}

fn trigger_reprice(
    ui: &OverlayUi,
    raw_c: &str,
    draft_store: &Rc<RefCell<Option<(String, PriceDraft)>>>,
    fallback_snap: &PriceDraft,
    entries: &Rc<RefCell<Vec<glib::WeakRef<Entry>>>>,
    persist_prefs: bool,
) {
    if has_invalid_filter_entry(&entries.borrow()) {
        ui.show_status_toast("Fix invalid filter number before re-pricing", true);
        return;
    }
    let options = {
        let guard = draft_store.borrow();
        let d = guard
            .as_ref()
            .filter(|(stored_raw, _)| stored_raw == raw_c)
            .map_or(fallback_snap, |(_, d)| d);
        build_reprice_options(d)
    };
    ui.request_price_item(raw_c.to_string(), Some(options), persist_prefs);
}

fn format_filter_pill_label(f: &PriceFilterSpec) -> String {
    let mark = if f.enabled { "✓" } else { "○" };
    let op = if is_upper_bound_filter(&f.id) {
        "≤"
    } else {
        "≥"
    };
    match f.min_value {
        Some(mv) if mv.is_finite() && mv > 0.0 => {
            format!("{mark} {} {op} {}", f.label, format_filter_number(mv))
        }
        _ => format!("{mark} {}", f.label),
    }
}

fn price_alt_or_fallback(ex: f64, rate: f64, fallback: &str) -> String {
    let alt = format_price_alt(ex, rate);
    if alt.is_empty() {
        fallback.to_string()
    } else {
        alt
    }
}

/// Turns a `make_kpi` box into the smoky Trade-style price hero: caption on top, then
/// `[official orb artwork] value` (cached Divine / Exalted art, SVG fallback).
fn kpi_with_orb(kpi: &GtkBox, ex: f64, divine_ex_rate: f64, scale: f64, cdn_warm: &CdnWarmState) {
    kpi.add_css_class("price-plate");
    let Some(caption) = kpi.first_child() else {
        return;
    };
    let Some(value) = caption.next_sibling() else {
        return;
    };
    kpi.remove(&value);
    let row = GtkBox::new(Orientation::Horizontal, 4);
    row.add_css_class("kpi-icon-row");
    row.add_css_class("price-hero-row");
    let img = currency_orb_widget(ex, divine_ex_rate, scale_px(20, scale, 14), cdn_warm);
    img.set_valign(Align::Center);
    row.append(&img);
    row.append(&value);
    kpi.insert_child_after(&row, Some(&caption));
}

/// Compact top KPI strip used on Price-Only Market Cards (Currency / Runes / Essences / Uniques).
pub(crate) fn build_price_kpis(
    container: &GtkBox,
    p: &PriceEstimate,
    tips: &TooltipManager,
    scale: f64,
    cdn_warm: &CdnWarmState,
) {
    if p.loading && !p.ok {
        let sub = if p.league.is_empty() {
            "searching market"
        } else {
            &p.league
        };
        let b = make_kpi("MARKET", "Pricing…", sub, "", true);
        tips.attach(&b, explain_price_kpi("MARKET", p));
        container.append(&b);
        return;
    }

    if !p.ok {
        let sub = if p.source == PriceSource::Unknown {
            "check trade"
        } else {
            p.source.as_str()
        };
        let b = make_kpi("VALUATION", "No match", sub, "warn", true);
        tips.attach(&b, explain_price_kpi("VALUATION", p));
        container.append(&b);
        return;
    }

    let rate = p.divine_ex_rate;
    let offline_est = is_offline_estimate(p);
    let spread = has_price_spread(p.quick_sell_ex, p.fair_ex, p.patient_ex, rate);
    let has_stack = p.stack_size.is_some_and(|s| s > 1);

    if spread {
        let q25 = p.quick_sell_ex;
        let q75 = p.patient_ex;
        let (q25_hdr, q50_hdr, q75_hdr) = if offline_est {
            ("EST. QUICK-SELL", "OFFLINE EST.", "EST. PATIENT")
        } else {
            ("QUICK-SELL", "FAIR VALUE", "PATIENT")
        };
        let q25_b = make_kpi(
            q25_hdr,
            &format_price_ex(q25, rate),
            &price_alt_or_fallback(q25, rate, ""),
            "",
            true,
        );
        tips.attach(&q25_b, explain_price_kpi("QUICK-SELL", p));
        container.append(&q25_b);

        let fair_box = make_kpi(
            q50_hdr,
            &format!("~{}", format_price_ex(p.fair_ex, rate)),
            &price_alt_or_fallback(
                p.fair_ex,
                rate,
                if offline_est { "no live comps" } else { "" },
            ),
            "price-fair-val",
            false,
        );
        fair_box.remove_css_class("sep");
        fair_box.add_css_class("price-kpi-fair");
        kpi_with_orb(&fair_box, p.fair_ex, rate, scale, cdn_warm);
        tips.attach(&fair_box, explain_price_kpi("FAIR VALUE", p));
        container.append(&fair_box);

        let q75_b = make_kpi(
            q75_hdr,
            &format_price_ex(q75, rate),
            &price_alt_or_fallback(q75, rate, ""),
            "",
            false,
        );
        q75_b.remove_css_class("sep");
        tips.attach(&q75_b, explain_price_kpi("PATIENT", p));
        container.append(&q75_b);
    } else {
        let (unit_lbl, tip_key, val_txt) = if has_stack {
            ("UNIT VALUE", "UNIT VALUE", format_price_ex(p.fair_ex, rate))
        } else if offline_est {
            (
                "OFFLINE EST.",
                "FAIR VALUE",
                format!("~{}", format_price_ex(p.fair_ex, rate)),
            )
        } else {
            ("FAIR VALUE", "FAIR VALUE", format_price_ex(p.fair_ex, rate))
        };
        let fair_box = make_kpi(
            unit_lbl,
            &val_txt,
            &price_alt_or_fallback(
                p.fair_ex,
                rate,
                if offline_est {
                    "no live comps"
                } else {
                    "market median"
                },
            ),
            "price-fair-val",
            true,
        );
        fair_box.add_css_class("price-kpi-fair");
        kpi_with_orb(&fair_box, p.fair_ex, rate, scale, cdn_warm);
        tips.attach(&fair_box, explain_price_kpi(tip_key, p));
        container.append(&fair_box);

        if let Some(stack) = p.stack_size
            && stack > 1
        {
            let total_ex = p.fair_ex * stack as f64;
            let st_b = make_kpi(
                &format!("STACK ({stack}×)"),
                &format!("≈ {}", format_price_ex(total_ex, rate)),
                &price_alt_or_fallback(total_ex, rate, ""),
                "pos",
                false,
            );
            tips.attach(&st_b, explain_price_kpi("STACK", p));
            container.append(&st_b);
        }
    }

    if let Some(trend) = p.trend_7d_pct
        && trend.is_finite()
    {
        let t_tone = if trend > 1.0 {
            "pos"
        } else if trend < -1.0 {
            "neg"
        } else {
            ""
        };
        let tr_b = make_kpi("7D TREND", &fmt_pct(trend), "", t_tone, false);
        tips.attach(&tr_b, explain_price_kpi("7D TREND", p));
        container.append(&tr_b);
    }

    if !spread {
        let src = if p.source == PriceSource::Unknown {
            "market"
        } else {
            p.source.as_str()
        };
        let (val, sub, tone) = if p.confidence_pct > 0 {
            (
                format!("{} {}%", short_confidence(p.confidence), p.confidence_pct),
                src,
                confidence_kpi_tone(p.confidence),
            )
        } else {
            (
                src.to_string(),
                if p.league.is_empty() {
                    "live"
                } else {
                    &p.league
                },
                "",
            )
        };
        let src_b = make_kpi("SOURCE", &val, sub, tone, false);
        tips.attach(&src_b, explain_price_kpi("SOURCE", p));
        container.append(&src_b);
        // Strip `.sep` from the column immediately following `.price-kpi-fair` to prevent double seams
        if let Some(first_child) = container.first_child()
            && first_child.has_css_class("price-kpi-fair")
            && let Some(next_col) = first_child.next_sibling()
        {
            next_col.remove_css_class("sep");
        }
    } else if !p.trend_7d_pct.is_some_and(f64::is_finite) {
        if let Some(stack) = p.stack_size
            && stack > 1
        {
            let total_ex = p.fair_ex * stack as f64;
            let st_b = make_kpi(
                &format!("STACK ({stack}×)"),
                &format!("≈ {}", format_price_ex(total_ex, rate)),
                &price_alt_or_fallback(total_ex, rate, ""),
                "pos",
                false,
            );
            tips.attach(&st_b, explain_price_kpi("STACK", p));
            container.append(&st_b);
        } else if p.confidence_pct > 0 {
            let src = if p.source == PriceSource::Unknown {
                "trade"
            } else {
                p.source.as_str()
            };
            let cf_b = make_kpi(
                "CONFIDENCE",
                &format!("{} {}%", short_confidence(p.confidence), p.confidence_pct),
                src,
                confidence_kpi_tone(p.confidence),
                false,
            );
            tips.attach(&cf_b, explain_price_kpi("CONFIDENCE", p));
            container.append(&cf_b);
        }
    }
}

fn build_comps_section(
    container: &GtkBox,
    comps: &[ComparableListing],
    rate: f64,
    ui: &OverlayUi,
    tips: &TooltipManager,
    scale: f64,
) {
    let accepted: Vec<&ComparableListing> = comps
        .iter()
        .filter(|c| c.rejected_reason.is_none())
        .collect();
    let rejected: Vec<&ComparableListing> = comps
        .iter()
        .filter(|c| c.rejected_reason.is_some())
        .collect();

    let rej_cap = rejected.len().min(2);
    let acc_cap = (8 - rej_cap).min(accepted.len());
    let extra_rej = (8 - acc_cap).min(rejected.len());

    let shown: Vec<&ComparableListing> = accepted
        .into_iter()
        .take(acc_cap)
        .chain(rejected.into_iter().take(extra_rej))
        .collect();

    if shown.is_empty() {
        return;
    }

    container.append(&section_header_with_tip("TOP COMPARABLE LISTINGS", tips));
    let list_box = GtkBox::new(Orientation::Vertical, 3);

    for comp in shown {
        let is_rejected = comp.rejected_reason.is_some();
        let row = GtkBox::new(Orientation::Horizontal, 6);
        row.add_css_class("comp-row");
        if is_rejected {
            row.add_css_class("comp-rejected");
        } else if comp.is_instant {
            row.add_css_class("comp-instant");
        }

        // Non-overlapping info box owns the listing tooltip while the optional `↗` button
        // sits as a sibling on the right (R10-4: no nested tooltip triggers).
        let info_box = GtkBox::new(Orientation::Vertical, 1);
        info_box.set_hexpand(true);

        let top = GtkBox::new(Orientation::Horizontal, 6);

        let price_txt = if comp.price_display.trim().is_empty() {
            format_price_ex(comp.price_ex, rate)
        } else {
            comp.price_display.clone()
        };
        let price_lbl = Label::new(Some(&price_txt));
        price_lbl.add_css_class("comp-price");
        price_lbl.set_xalign(0.0);
        top.append(&price_lbl);

        let sim_lbl = Label::new(Some(&format!("Sim {}%", comp.similarity_pct)));
        sim_lbl.add_css_class("comp-sim");
        if !is_rejected && comp.similarity_pct >= 80 {
            sim_lbl.add_css_class("diff-pos");
        }
        top.append(&sim_lbl);

        let (badge_icon, badge_txt, badge_cls) = if comp.is_instant {
            (Some(ICON_MERCHANT), "Instant", "comp-instant")
        } else if comp.is_afk {
            (None, "AFK", "comp-afk")
        } else {
            (None, "● Online", "comp-online")
        };
        if let Some(icon) = badge_icon {
            let ic = icon_widget(icon, scale_px(12, scale, 10));
            ic.set_valign(Align::Center);
            top.append(&ic);
        }
        let badge_lbl = Label::new(Some(badge_txt));
        badge_lbl.add_css_class("comp-badge");
        badge_lbl.add_css_class(badge_cls);
        top.append(&badge_lbl);

        let age_txt = if comp.age_label.trim().is_empty() {
            format_age_hours(comp.age_hours)
        } else {
            comp.age_label.clone()
        };
        let age_lbl = Label::new(Some(&age_txt));
        age_lbl.add_css_class("comp-age");
        age_lbl.set_hexpand(true);
        age_lbl.set_xalign(1.0);
        top.append(&age_lbl);
        info_box.append(&top);

        let stat_line = match (comp.base_type.trim(), comp.summary.trim()) {
            ("", "") => None,
            (base, "") => Some(base.to_string()),
            ("", sum) => Some(sum.to_string()),
            (base, sum) => Some(format!("{base} · {sum}")),
        };
        if let Some(txt) = stat_line {
            let sl = Label::new(Some(&txt));
            sl.add_css_class("comp-summary");
            sl.set_xalign(0.0);
            sl.set_wrap(true);
            sl.set_max_width_chars(62);
            info_box.append(&sl);
        }

        if let Some(reason) = comp
            .rejected_reason
            .as_deref()
            .map(str::trim)
            .filter(|r| !r.is_empty())
        {
            let rl = Label::new(Some(&format!("✕ Filtered: {reason}")));
            rl.add_css_class("comp-reject-reason");
            rl.set_xalign(0.0);
            rl.set_wrap(true);
            rl.set_max_width_chars(62);
            info_box.append(&rl);
        }

        let comp_owned = comp.clone();
        tips.attach_dynamic(&info_box, move || {
            Some(explain_comp_listing(&comp_owned, rate))
        });
        row.append(&info_box);

        if let Some(url) = comp
            .listing_url
            .as_deref()
            .map(str::trim)
            .filter(|u| !u.is_empty())
        {
            let open_btn = Button::with_label("↗");
            open_btn.add_css_class("comp-open-btn");
            open_btn.set_valign(Align::Start);
            open_btn.set_focusable(false);
            tips.attach_lazy(&open_btn, || {
                RichTooltip::new(
                    "Inspect Exact Listing on Trade",
                    "control",
                    "Opens this specific seller's listing on the official PoE 2 Trade site so you can view its full mods, rolls, sockets, and buyout.",
                )
                .keywords(&["instant_buyout", "fair_value"])
            });
            let url_owned = url.to_string();
            let ui_open = ui.clone();
            open_btn.connect_clicked(move |_| ui_open.request_open_url(url_owned.clone()));
            row.append(&open_btn);
        }

        list_box.append(&row);
    }

    container.append(&list_box);
}

/// Interactive `💰 Price` tab body with valuation KPIs, Anti-Snipe Ange Safe Floor, trust/anti-fixer banner,
/// distribution histogram, toggleable mod filters, Re-price / Open on Trade / Dump Queue actions, and comps.
/// Returns `true` ONLY when editable `min_entry` widgets were actually constructed.
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_price_body(
    body: &GtkBox,
    res: &ComparisonResult,
    ui: OverlayUi,
    draft_store: Rc<RefCell<Option<(String, PriceDraft)>>>,
    queue_state: Rc<RefCell<PriceQueueUiState>>,
    show_headline_kpis: bool,
    compact: bool,
    tips: &TooltipManager,
    scale: f64,
    scroll_max_h: i32,
    cdn_warm: &CdnWarmState,
) -> bool {
    let (queue_expanded, queue_len) = {
        let qs = queue_state.borrow();
        (qs.expanded, qs.len())
    };
    if queue_expanded {
        build_price_queue_view(body, queue_state, ui, tips, scroll_max_h);
        return false;
    }

    let icon_sm = scale_px(12, scale, 10);
    let slot_hint = res
        .slots
        .get(res.best_slot_index)
        .map(|s| s.slot.as_str())
        .or_else(|| {
            let c = res.item_header.item_class.trim();
            (!c.is_empty()).then_some(c)
        });

    let Some(p) = &res.price else {
        let box_w = GtkBox::new(Orientation::Vertical, 6);
        box_w.add_css_class("advice-box");
        let l = Label::new(Some("No market price loaded for this item yet."));
        l.set_xalign(0.0);
        l.set_wrap(true);
        l.add_css_class("advice-text");
        box_w.append(&l);

        let btn_row = GtkBox::new(Orientation::Horizontal, 6);
        let fetch_btn = icon_button(ICON_SYNC, icon_sm, "Check Price");
        fetch_btn.add_css_class("equip-btn");
        fetch_btn.add_css_class("price-action-btn");
        fetch_btn.add_css_class("trade-btn");
        tips.attach_lazy_key(&fetch_btn, |k| explain_control(k, None), "act_reprice");
        let raw_c = res.candidate_raw.clone();
        let ui_fetch = ui.clone();
        fetch_btn.connect_clicked(move |_| {
            ui_fetch.request_price_item(raw_c.clone(), None, false);
        });
        btn_row.append(&fetch_btn);

        if queue_len > 0 {
            let q_btn = Button::with_label(&format!("⤢ Dump Queue ({queue_len})"));
            q_btn.add_css_class("craft-expand-btn");
            tips.attach(&q_btn, explain_dump_queue_button(queue_len));
            q_btn.connect_clicked(move |_| ui.toggle_price_queue_expand());
            btn_row.append(&q_btn);
        }
        box_w.append(&btn_row);
        body.append(&box_w);
        return false;
    };

    let inner = GtkBox::new(Orientation::Vertical, 4);
    let rate = p.divine_ex_rate;
    let offline_est = is_offline_estimate(p);

    // 1. Headline Valuation Strip (3 KPI cards: Quick-Sell Q25 · Fair Value Q50 · Patient Q75)
    // Shown immediately even while `p.loading == true` whenever an instant offline estimate
    // (or previous live estimate during Re-price) is available!
    if show_headline_kpis && p.ok {
        let q25 = if p.quick_sell_ex > 0.0 {
            p.quick_sell_ex
        } else {
            p.fair_ex
        };
        let q75 = if p.patient_ex > 0.0 {
            p.patient_ex
        } else {
            p.fair_ex
        };

        let (q25_hdr, q50_hdr, q75_hdr) = if offline_est {
            ("EST. QUICK-SELL", "OFFLINE EST.", "EST. PATIENT")
        } else {
            ("QUICK-SELL", "FAIR VALUE", "PATIENT")
        };

        let kpi_row = GtkBox::new(Orientation::Horizontal, 0);
        kpi_row.add_css_class("price-kpi-strip");
        kpi_row.set_homogeneous(true);

        let q25_k = make_kpi(
            q25_hdr,
            &format_price_ex(q25, rate),
            &price_alt_or_fallback(q25, rate, ""),
            "",
            true,
        );
        tips.attach(&q25_k, explain_price_kpi("QUICK-SELL", p));
        kpi_row.append(&q25_k);

        let fair_kpi = make_kpi(
            q50_hdr,
            &format!("~{}", format_price_ex(p.fair_ex, rate)),
            &price_alt_or_fallback(
                p.fair_ex,
                rate,
                if offline_est { "no live comps" } else { "" },
            ),
            "price-fair-val",
            false,
        );
        fair_kpi.remove_css_class("sep");
        fair_kpi.add_css_class("price-kpi-fair");
        kpi_with_orb(&fair_kpi, p.fair_ex, rate, scale, cdn_warm);
        tips.attach(&fair_kpi, explain_price_kpi("FAIR VALUE", p));
        kpi_row.append(&fair_kpi);

        let q75_k = make_kpi(
            q75_hdr,
            &format_price_ex(q75, rate),
            &price_alt_or_fallback(q75, rate, ""),
            "",
            false,
        );
        q75_k.remove_css_class("sep");
        tips.attach(&q75_k, explain_price_kpi("PATIENT", p));
        kpi_row.append(&q75_k);
        inner.append(&kpi_row);

        let has_stack = p.stack_size.is_some_and(|s| s > 1);
        let has_trend = p.trend_7d_pct.is_some_and(f64::is_finite);
        let has_rate = rate.is_finite() && rate > 0.0;
        if has_stack || has_trend || has_rate {
            let sub_row = GtkBox::new(Orientation::Horizontal, 8);
            sub_row.add_css_class("price-sub-strip");

            if let Some(stack) = p.stack_size
                && stack > 1
            {
                let total = format_price_ex(p.fair_ex * stack as f64, rate);
                let sl = Label::new(Some(&format!("{stack}× ≈ {total}")));
                sl.add_css_class("price-stack-lbl");
                tips.attach(&sl, explain_price_kpi("STACK", p));
                sub_row.append(&sl);
            }

            if let Some(trend) = p.trend_7d_pct
                && trend.is_finite()
            {
                let tl = Label::new(Some(&format!("7d {}", fmt_pct(trend))));
                tl.add_css_class(diff_cls(trend, 0.5));
                tips.attach(&tl, explain_price_kpi("7D TREND", p));
                sub_row.append(&tl);
            }

            let sp = GtkBox::new(Orientation::Horizontal, 0);
            sp.set_hexpand(true);
            sub_row.append(&sp);

            if has_rate {
                let rl = Label::new(Some(&format!("1 Div ≈ {:.0} Ex", rate.round())));
                rl.add_css_class("subtitle");
                if let Some(t) = glossary_tooltip("divine_exalt_rate") {
                    tips.attach(&rl, t);
                }
                sub_row.append(&rl);
            }

            inner.append(&sub_row);
        }
    }

    // 1b. Reforging Bench 3-to-1 Upgrade EV Strip (Liquid Emotions / Essences / Runes / Waystones)
    if let Some(ev) = p.reforge_ev.as_ref() {
        let output = if ev.output_name.trim().is_empty() {
            "Next Tier"
        } else {
            ev.output_name.trim()
        };
        let profit = if ev.profit_ex.is_finite() {
            ev.profit_ex
        } else {
            0.0
        };
        let roi = if ev.roi_pct.is_finite() {
            ev.roi_pct
        } else {
            0.0
        };

        let rbox = GtkBox::new(Orientation::Horizontal, 6);
        if ev.profitable {
            rbox.add_css_class("reforge-ev-strip");
            let badge = Label::new(Some("⚒ REFORGE 3:1"));
            badge.add_css_class("reforge-ev-badge");
            badge.set_valign(Align::Center);
            rbox.append(&badge);

            let txt = Label::new(Some(&format!("to {output}: +{profit:.1} Ex (+{roi:.0}%)")));
            txt.set_xalign(0.0);
            txt.set_hexpand(true);
            txt.set_wrap(true);
            txt.set_max_width_chars(46);
            txt.add_css_class("diff-pos");
            rbox.append(&txt);
        } else {
            rbox.add_css_class("craft-strip");
            let txt = Label::new(Some(&format!(
                "Reforge 3:1 to {output}: {profit:+.1} Ex (sell as-is)"
            )));
            txt.set_xalign(0.0);
            txt.set_hexpand(true);
            txt.set_wrap(true);
            txt.set_max_width_chars(56);
            txt.add_css_class("subtitle");
            rbox.append(&txt);
        }
        tips.attach(&rbox, explain_reforge_ev(ev));
        inner.append(&rbox);
    }

    // 1c. Anti-Snipe Ange Merchant Tab Safe Floor & Meta Sleeper Strip
    // Suppress non-sleeper floor guidance on dead dump-floor items where clearing value is below trade friction.
    let dead_non_sleeper = p
        .sellability
        .as_ref()
        .is_some_and(|s| s.below_trade_friction);
    if let Some(ange) = p.ange_safety.as_ref().filter(|a| {
        (!dead_non_sleeper || a.is_meta_sleeper)
            && ((a.safe_floor_ex.is_finite() && a.safe_floor_ex > 0.0)
                || (a.patient_list_ex.is_finite() && a.patient_list_ex > 0.0)
                || a.is_meta_sleeper
                || a.fixer_callout
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty()))
    }) {
        build_ange_safety_strip(&inner, ange, rate, tips);
    }

    // 2. Loading state banner + active filter preview while live Trade2 comps fetch in background
    if p.loading {
        let lbox = GtkBox::new(Orientation::Vertical, 2);
        lbox.add_css_class("price-loading-box");
        let headline = if offline_est {
            "⏳ Offline estimate · checking live Trade2…"
        } else if p.ok {
            "⏳ Updating live Trade2 comparables…"
        } else if res.price_only {
            "⏳ Checking PoE 2 Market prices…"
        } else {
            "⏳ Searching Trade2 comparables…"
        };
        let ll = Label::new(Some(headline));
        ll.add_css_class("price-loading-text");
        ll.set_xalign(0.0);
        ll.set_wrap(true);
        ll.set_max_width_chars(60);
        lbox.append(&ll);
        if offline_est && let Some(t) = glossary_tooltip("offline_estimate") {
            tips.attach(&lbox, t);
        }
        inner.append(&lbox);

        let enabled_filters: Vec<&PriceFilterSpec> =
            p.active_filters.iter().filter(|f| f.enabled).collect();
        if !compact && !enabled_filters.is_empty() {
            inner.append(&section_header_with_tip("QUERYING MOD FILTERS", tips));
            let flow = FlowBox::new();
            flow.add_css_class("filter-flow");
            flow.set_selection_mode(SelectionMode::None);
            flow.set_homogeneous(false);
            flow.set_row_spacing(4);
            flow.set_column_spacing(4);
            flow.set_min_children_per_line(1);
            flow.set_max_children_per_line(2);
            for f in enabled_filters {
                let chip = Label::new(Some(&format_filter_pill_label(f)));
                chip.add_css_class("filter-pill");
                chip.add_css_class("filter-pill-on");
                chip.set_ellipsize(gtk4::pango::EllipsizeMode::End);
                chip.set_max_width_chars(32);
                tips.attach(&chip, explain_price_filter_row(f, slot_hint));
                flow.insert(&chip, -1);
                if let Some(fc) = chip.parent() {
                    fc.set_focusable(false);
                }
            }
            inner.append(&flow);
        }

        let trade_url_opt = p
            .trade_url
            .as_deref()
            .map(str::trim)
            .filter(|u| !u.is_empty());
        if trade_url_opt.is_some() || queue_len > 0 {
            let row = GtkBox::new(Orientation::Horizontal, 6);
            row.add_css_class("price-actions-row");
            if let Some(url) = trade_url_opt {
                let trade_btn = icon_button(ICON_TRADE_EXT, icon_sm, "Open on Trade");
                trade_btn.add_css_class("equip-btn");
                trade_btn.add_css_class("price-trade-btn");
                trade_btn.add_css_class("trade-btn");
                tips.attach_lazy_key(&trade_btn, |k| explain_control(k, None), "act_open_trade");
                let url_owned = url.to_string();
                let ui_open = ui.clone();
                trade_btn.connect_clicked(move |_| ui_open.request_open_url(url_owned.clone()));
                row.append(&trade_btn);
            }
            if queue_len > 0 {
                let q_btn = Button::with_label(&format!("⤢ Dump Queue ({queue_len})"));
                q_btn.add_css_class("craft-expand-btn");
                tips.attach(&q_btn, explain_dump_queue_button(queue_len));
                q_btn.connect_clicked(move |_| ui.toggle_price_queue_expand());
                row.append(&q_btn);
            }
            inner.append(&row);
        }

        if compact {
            body.append(&inner);
        } else {
            wrap_scroll_scaled(body, &inner, scroll_max_h);
        }
        return false;
    }

    // 2b. Compact 1-line Meta Demand chip explaining cross-build demand behind the valuation
    if let Some(demand) = res
        .item_demand
        .as_ref()
        .filter(|d| should_show_meta_demand(d))
        && let Some(line) = format_price_meta_demand_line(demand)
    {
        let mchip = GtkBox::new(Orientation::Horizontal, 6);
        mchip.add_css_class("price-meta-demand");
        let is_enabler = demand.features.combo_enabler_score >= 0.72;
        if is_enabler {
            mchip.add_css_class("meta-enabler");
        }
        tips.attach(&mchip, explain_meta_demand(demand, false));

        let badge = Label::new(Some(if is_enabler {
            "★ ENABLER"
        } else {
            "META DEMAND"
        }));
        badge.add_css_class("meta-pill");
        if is_enabler {
            badge.add_css_class("meta-pill-enabler");
        }
        badge.set_valign(Align::Center);
        mchip.append(&badge);

        let txt = Label::new(Some(&line));
        txt.add_css_class("price-meta-demand-text");
        txt.set_xalign(0.0);
        txt.set_hexpand(true);
        txt.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        txt.set_max_width_chars(34);
        mchip.append(&txt);
        inner.append(&mchip);
    }

    // 3. Metadata & Anti-Fixer Trust Row
    let meta_row = GtkBox::new(Orientation::Horizontal, 6);
    meta_row.add_css_class("price-meta-row");
    if offline_est {
        let conf_lbl = Label::new(Some(&format!("OFFLINE EST. · {}%", p.confidence_pct)));
        conf_lbl.add_css_class("price-conf-badge");
        conf_lbl.add_css_class("conf-offline");
        conf_lbl.set_valign(Align::Center);
        meta_row.append(&conf_lbl);
    } else if p.ok || p.confidence_pct > 0 {
        let conf_lbl = Label::new(Some(&format!(
            "{} {}%",
            short_confidence(p.confidence),
            p.confidence_pct
        )));
        conf_lbl.add_css_class("price-conf-badge");
        conf_lbl.add_css_class(confidence_badge_class(p.confidence));
        conf_lbl.set_valign(Align::Center);
        meta_row.append(&conf_lbl);
    }

    let source_summary = if offline_est {
        if !p.league.is_empty() {
            format!("0 live comps · {}", p.league)
        } else {
            "0 live comps".to_string()
        }
    } else if p.comp_count > 0 {
        let mut s = format!(
            "{} comps · {}⚡\u{FE0E} Instant · {} In-Person",
            p.comp_count, p.instant_count, p.in_person_count
        );
        if p.total_matches > p.comp_count as u64 {
            s.push_str(&format!(" ({} total)", p.total_matches));
        }
        if p.source != crate::types::PriceSource::Unknown
            && p.source != crate::types::PriceSource::Trade2Comps
        {
            s = format!("{} · {s}", p.source);
        }
        s
    } else if p.source != crate::types::PriceSource::Unknown {
        if !p.league.is_empty() {
            format!("{} · {}", p.source, p.league)
        } else {
            p.source.as_str().to_string()
        }
    } else {
        p.league.clone()
    };
    if !source_summary.is_empty() {
        let ml = Label::new(Some(&source_summary));
        ml.add_css_class("price-meta-text");
        ml.set_xalign(0.0);
        ml.set_hexpand(true);
        ml.set_wrap(true);
        ml.set_max_width_chars(52);
        meta_row.append(&ml);
    }
    if meta_row.first_child().is_some() {
        tips.attach(&meta_row, explain_price_kpi("CONFIDENCE", p));
        inner.append(&meta_row);
    }

    // 3b. First-principles Sellability & Fast-Clear ("Steal") strip when asking floor is stalled
    if let Some(s) = p.sellability.as_ref().filter(|s| {
        s.below_trade_friction || (s.sell_prob_24h < 0.25 && s.clear_price_ex < p.fair_ex * 0.88)
    }) {
        let sbox = GtkBox::new(Orientation::Horizontal, 6);
        sbox.add_css_class("price-sellability-strip");
        let clear_str = format_price_ex(s.clear_price_ex, rate);
        let p24 = (s.sell_prob_24h * 100.0).round() as u32;
        let p24_txt = if p24 < 1 {
            "<1%".to_string()
        } else {
            format!("~{p24}%")
        };
        let (icon_name, msg) = if s.below_trade_friction {
            sbox.add_css_class("sell-dead");
            let dom_part = if s.dominating_front_count > 0 && s.dominating_share >= 0.25 {
                format!(" · {:.0}% stronger comps", s.dominating_share * 100.0)
            } else {
                String::new()
            };
            (
                ICON_CERT_RED,
                format!(
                    "Almost unsellable ({p24_txt} / 24h{dom_part}) · Clearing ~{clear_str} · Vendor"
                ),
            )
        } else {
            sbox.add_css_class("sell-stalled");
            let wait = format_wait_hours(s.expected_sell_hours);
            (
                ICON_CERT_ORANGE,
                format!(
                    "Stalled asking floor ({p24_txt} / 24h · {wait} wait) · Fast-Clear: ~{clear_str}"
                ),
            )
        };
        let sigil = icon_widget(icon_name, scale_px(14, scale, 12));
        sigil.set_valign(Align::Center);
        sbox.append(&sigil);

        let sl = Label::new(Some(&msg));
        sl.add_css_class("price-sellability-text");
        sl.set_xalign(0.0);
        sl.set_hexpand(true);
        sl.set_wrap(true);
        sl.set_max_width_chars(56);
        sbox.append(&sl);

        tips.attach(
            &sbox,
            explain_sellability_strip(s, p.fair_ex, p.total_matches, rate),
        );
        inner.append(&sbox);
    }

    if let Some(note) = p
        .relaxation_note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let nl = Label::new(Some(&format!("↳ {note}")));
        nl.add_css_class("price-relax-note");
        nl.set_xalign(0.0);
        nl.set_wrap(true);
        nl.set_max_width_chars(62);
        tips.attach(
            &nl,
            RichTooltip::new(
                "Automatic Iterative Relaxation",
                "pricing",
                "Started strict (matching every checked mod via AND) and stepped down only until enough live listings matched.",
            )
            .section(
                "Applied Change",
                format!(
                    "◈ {note}\n• Edit any [[roll_floor|Roll Floor]] or filter below to lock a strict custom search.\n⚠ Fewer strict matches can lower [[confidence]]."
                ),
            )
            .keywords(&["roll_floor", "confidence"]),
        );
        inner.append(&nl);
    }

    if let Some(warn) = p
        .fixer_warning
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let wbox = GtkBox::new(Orientation::Horizontal, 6);
        wbox.add_css_class("price-warn-banner");
        let sigil = icon_widget(ICON_FIXER_WARN, scale_px(15, scale, 12));
        sigil.set_valign(Align::Start);
        wbox.append(&sigil);
        let msg = warn.trim_start_matches(['⚠', '\u{fe0f}', ' ']).trim();
        let wl = Label::new(Some(if msg.is_empty() { warn } else { msg }));
        wl.add_css_class("price-warn-text");
        wl.set_xalign(0.0);
        wl.set_wrap(true);
        wl.set_max_width_chars(60);
        wbox.append(&wl);
        if let Some(mut ft) = glossary_tooltip("price_fixer") {
            ft = ft.section(
                "Detected On This Query",
                if msg.is_empty() { warn } else { msg },
            );
            tips.attach(&wbox, ft);
        }
        inner.append(&wbox);
    }

    if let Some(err) = p.error.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let ebox = GtkBox::new(Orientation::Horizontal, 4);
        ebox.add_css_class(if offline_est {
            "price-warn-banner"
        } else {
            "price-err-banner"
        });
        let el = Label::new(Some(err));
        el.add_css_class(if offline_est {
            "price-warn-text"
        } else {
            "price-err-text"
        });
        el.set_xalign(0.0);
        el.set_wrap(true);
        el.set_max_width_chars(60);
        ebox.append(&el);
        tips.attach(&ebox, explain_price_error(err));
        inner.append(&ebox);
    }

    // 4. Price Distribution Histogram
    if !compact && !p.histogram.is_empty() {
        inner.append(&section_header_with_tip("PRICE DISTRIBUTION", tips));
        let max_count = p
            .histogram
            .iter()
            .map(|b| b.count)
            .max()
            .unwrap_or(1)
            .max(1);
        let hbox = GtkBox::new(Orientation::Vertical, 3);
        hbox.add_css_class("hist-card");
        let exact_fair_idx = if p.ok {
            fair_histogram_bucket_index(&p.histogram, p.fair_ex)
        } else {
            None
        };
        let fair_idx = if p.ok {
            exact_fair_idx.or_else(|| highlight_histogram_bucket_index(&p.histogram, p.fair_ex))
        } else {
            None
        };
        for (i, bucket) in p.histogram.iter().enumerate() {
            let is_fair = fair_idx == Some(i);
            let is_exact_fair = exact_fair_idx == Some(i);
            let row = GtkBox::new(Orientation::Horizontal, 8);
            row.add_css_class("hist-row");
            if is_fair {
                row.add_css_class("hist-fair");
            }
            if bucket.count == 0 {
                row.add_css_class("hist-zero");
            }

            let lbl = Label::new(Some(&bucket.label));
            lbl.add_css_class("hist-label");
            lbl.set_xalign(1.0);
            lbl.set_valign(Align::Center);
            row.append(&lbl);

            let bar = ProgressBar::new();
            bar.add_css_class("hist-bar");
            bar.set_hexpand(true);
            bar.set_valign(Align::Center);
            bar.set_show_text(false);
            if is_fair {
                bar.add_css_class("hist-bar-fair");
            }
            let frac = if bucket.count == 0 {
                0.0
            } else {
                (bucket.count as f64 / max_count as f64).clamp(0.04, 1.0)
            };
            bar.set_fraction(frac);
            row.append(&bar);

            let cnt_txt = if bucket.instant_count > 0 {
                format!("{} ({}⚡\u{FE0E})", bucket.count, bucket.instant_count)
            } else {
                format!("{}", bucket.count)
            };
            let cnt = Label::new(Some(&cnt_txt));
            cnt.add_css_class("hist-count");
            cnt.set_xalign(0.0);
            cnt.set_valign(Align::Center);
            row.append(&cnt);

            let bucket_owned = bucket.clone();
            tips.attach_dynamic(&row, move || {
                Some(explain_histogram_bucket(
                    &bucket_owned,
                    is_fair,
                    is_exact_fair,
                ))
            });
            hbox.append(&row);
        }
        inner.append(&hbox);
    }

    // 5. Interactive Search Criteria Editor (mod filter pills + option toggles + roll floor)
    // Persist unsaved edits across re-renders (Sell: strictness click, Ring 1/2 switch, SyncDone)
    // as long as the displayed candidate_raw has not changed.
    let draft_snap: PriceDraft = {
        let mut store = draft_store.borrow_mut();
        let reuse = should_reuse_price_draft(store.as_ref(), &res.candidate_raw, p);
        if !reuse {
            *store = Some((res.candidate_raw.clone(), PriceDraft::from_estimate(p)));
        }
        store.as_ref().expect("draft just initialized").1.clone()
    };

    let show_editor = !compact && (!draft_snap.filters.is_empty() || !res.price_only);
    let mut built_editable_entries = false;
    let all_entries: Rc<RefCell<Vec<glib::WeakRef<Entry>>>> =
        Rc::new(RefCell::new(Vec::with_capacity(draft_snap.filters.len())));
    if show_editor {
        let crit_hdr = GtkBox::new(Orientation::Horizontal, 6);
        let sh = section_header_with_tip("SEARCH CRITERIA", tips);
        sh.set_hexpand(true);
        crit_hdr.append(&sh);

        type WeakFilterRows = Rc<RefCell<Vec<(usize, glib::WeakRef<GtkBox>)>>>;
        let total_filters = draft_snap.filters.len();
        let filter_rows: WeakFilterRows = Rc::new(RefCell::new(Vec::with_capacity(total_filters)));
        let mut exp_btn_weak: Option<glib::WeakRef<Button>> = None;
        if total_filters > 2 {
            let expanded = draft_snap.filters_expanded;
            let enabled_cnt = draft_snap.filters.iter().filter(|f| f.enabled).count();
            let toggle_lbl = format_expand_filters_label(expanded, enabled_cnt, total_filters);
            let exp_btn = Button::with_label(&toggle_lbl);
            exp_btn.add_css_class("hdr-btn");
            exp_btn.set_focusable(false);
            exp_btn.set_focus_on_click(false);
            if expanded {
                exp_btn.add_css_class("active");
            }
            exp_btn.set_valign(Align::Center);
            {
                let draft_c = Rc::clone(&draft_store);
                let raw_c = res.candidate_raw.clone();
                tips.attach_dynamic(&exp_btn, move || {
                    let is_exp = draft_c
                        .try_borrow()
                        .ok()
                        .and_then(|g| {
                            g.as_ref()
                                .filter(|(stored_raw, _)| *stored_raw == raw_c)
                                .map(|(_, d)| d.filters_expanded)
                        })
                        .unwrap_or(expanded);
                    Some(
                        RichTooltip::new(
                            if is_exp {
                                "Collapse Modifier Filters"
                            } else {
                                "Edit All Modifier Filters"
                            },
                            "control",
                            if is_exp {
                                "Hide extra rows and show only the top 2 active search modifiers."
                            } else {
                                "Show every item modifier so you can toggle filters and tune [[roll_floor|minimum rolls]]."
                            },
                        )
                        .section(
                            "In Practice",
                            "✓ Check high-value mods and uncheck weak filler to tighten [[fair_value|Fair Value]] accuracy.\n◈ Typing a custom number locks a strict search on Re-price.",
                        )
                        .keywords(&["roll_floor", "fair_value"]),
                    )
                });
            }
            {
                let draft_c = Rc::clone(&draft_store);
                let raw_c = res.candidate_raw.clone();
                let ui_c = ui.clone();
                let rows_c = Rc::clone(&filter_rows);
                exp_btn.connect_clicked(move |btn| {
                    let toggled = {
                        let mut guard = draft_c.borrow_mut();
                        if let Some((stored_raw, d)) = guard.as_mut()
                            && *stored_raw == raw_c
                        {
                            d.filters_expanded = !d.filters_expanded;
                            let vis = visible_filter_indices(&d.filters, d.filters_expanded);
                            let enabled_cnt = d.filters.iter().filter(|f| f.enabled).count();
                            Some((d.filters_expanded, vis, enabled_cnt, d.filters.len()))
                        } else {
                            None
                        }
                    };
                    if let Some((expanded, vis, enabled_cnt, total_cnt)) = toggled {
                        // Toggle rows in place without tearing down the ScrolledWindow so
                        // expanding/collapsing never jumps the Price tab back to the top.
                        for (idx, rw) in rows_c.borrow().iter() {
                            if let Some(row) = rw.upgrade() {
                                row.set_visible(vis.contains(idx));
                            }
                        }
                        btn.set_label(&format_expand_filters_label(
                            expanded,
                            enabled_cnt,
                            total_cnt,
                        ));
                        if expanded {
                            btn.add_css_class("active");
                        } else {
                            btn.remove_css_class("active");
                        }
                        ui_c.reset_hide_timer();
                    }
                });
            }
            exp_btn_weak = Some(exp_btn.downgrade());
            crit_hdr.append(&exp_btn);
        }
        inner.append(&crit_hdr);

        let syncing_entries = Rc::new(Cell::new(false));
        let visible_indices =
            visible_filter_indices(&draft_snap.filters, draft_snap.filters_expanded);
        let mut filter_entries: Vec<(usize, Entry)> = Vec::with_capacity(draft_snap.filters.len());
        if !draft_snap.filters.is_empty() {
            let filter_list = GtkBox::new(Orientation::Vertical, 2);
            filter_list.add_css_class("filter-scroll");
            filter_list.add_css_class("filter-list");

            for (i, spec) in draft_snap.filters.iter().enumerate() {
                let row = GtkBox::new(Orientation::Horizontal, 5);
                row.add_css_class("filter-row");
                row.add_css_class(if spec.enabled {
                    "filter-row-on"
                } else {
                    "filter-row-off"
                });
                row.set_visible(visible_indices.contains(&i));

                let toggle_btn = Button::with_label(if spec.enabled { "✓" } else { "○" });
                toggle_btn.add_css_class("filter-toggle");
                if spec.enabled {
                    toggle_btn.add_css_class("filter-toggle-on");
                }
                toggle_btn.set_valign(Align::Center);

                let mod_lbl = Label::new(Some(&spec.label));
                mod_lbl.add_css_class("filter-mod-lbl");
                mod_lbl.set_xalign(0.0);
                mod_lbl.set_hexpand(true);
                mod_lbl.set_valign(Align::Center);
                mod_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
                mod_lbl.set_max_width_chars(34);

                // Dynamic filter tooltip reflects live checkbox / min-value / Roll% edits.
                let live_filter_tip = {
                    let draft_c = Rc::clone(&draft_store);
                    let raw_c = res.candidate_raw.clone();
                    let fallback_spec = spec.clone();
                    let slot_owned = slot_hint.map(str::to_string);
                    move || {
                        let live_spec = draft_c
                            .try_borrow()
                            .ok()
                            .and_then(|g| {
                                g.as_ref()
                                    .filter(|(stored_raw, _)| *stored_raw == raw_c)
                                    .and_then(|(_, d)| d.filters.get(i).cloned())
                            })
                            .unwrap_or_else(|| fallback_spec.clone());
                        Some(explain_price_filter_row(&live_spec, slot_owned.as_deref()))
                    }
                };
                tips.attach_dynamic(&mod_lbl, live_filter_tip);

                row.append(&toggle_btn);
                row.append(&mod_lbl);

                if let Some(roll_txt) = format_item_roll_suffix(spec) {
                    let roll_lbl = Label::new(Some(&roll_txt));
                    roll_lbl.add_css_class("filter-roll-lbl");
                    roll_lbl.set_valign(Align::Center);
                    row.append(&roll_lbl);
                }

                let op_txt = if is_upper_bound_filter(&spec.id) {
                    "≤"
                } else {
                    "≥"
                };
                let ge_lbl = Label::new(Some(op_txt));
                ge_lbl.add_css_class("filter-ge-lbl");
                ge_lbl.set_valign(Align::Center);
                row.append(&ge_lbl);

                let min_entry = Entry::new();
                min_entry.add_css_class("filter-min-entry");
                min_entry.set_width_chars(5);
                min_entry.set_max_width_chars(7);
                min_entry.set_valign(Align::Center);
                gtk4::prelude::EntryExt::set_alignment(&min_entry, 1.0);
                min_entry.set_placeholder_text(Some("any"));
                min_entry.set_text(&format_min_entry_value(spec.min_value));
                tips.attach_dynamic(&min_entry, || {
                    Some(
                        RichTooltip::new(
                            "Minimum Roll Threshold",
                            "control",
                            "Set the lowest [[roll_floor|roll value]] a comparable listing must match on Trade.",
                        )
                        .section(
                            "Controls",
                            "• Type a number and press **Enter** to re-price immediately.\n• Leave blank to match any roll on this modifier.\n⚠ Setting minimums too close to max can leave zero live listings.",
                        )
                        .keywords(&["roll_floor", "fair_value"]),
                    )
                });
                row.append(&min_entry);

                // Downgrade sibling/ancestor widget handles to WeakRef to guarantee zero
                // GObject reference cycles across Price tab re-renders.
                let weak_row = row.downgrade();
                {
                    let draft_c = Rc::clone(&draft_store);
                    let raw_c = res.candidate_raw.clone();
                    let row_w = weak_row.clone();
                    let exp_w = exp_btn_weak.clone();
                    toggle_btn.connect_clicked(move |b| {
                        let update = {
                            let mut guard = draft_c.borrow_mut();
                            if let Some((stored_raw, d)) = guard.as_mut()
                                && *stored_raw == raw_c
                            {
                                apply_draft_filter_toggle(d, i).map(|enabled| {
                                    let active_cnt = d.filters.iter().filter(|f| f.enabled).count();
                                    (enabled, d.filters_expanded, active_cnt, d.filters.len())
                                })
                            } else {
                                None
                            }
                        };
                        if let Some((enabled, expanded, active_cnt, total_cnt)) = update {
                            b.set_label(if enabled { "✓" } else { "○" });
                            if enabled {
                                b.add_css_class("filter-toggle-on");
                            } else {
                                b.remove_css_class("filter-toggle-on");
                            }
                            if let Some(r) = row_w.upgrade() {
                                if enabled {
                                    r.add_css_class("filter-row-on");
                                    r.remove_css_class("filter-row-off");
                                } else {
                                    r.add_css_class("filter-row-off");
                                    r.remove_css_class("filter-row-on");
                                }
                            }
                            if let Some(eb) = exp_w.as_ref().and_then(|w| w.upgrade()) {
                                eb.set_label(&format_expand_filters_label(
                                    expanded, active_cnt, total_cnt,
                                ));
                            }
                        }
                    });
                }

                // Ensure Wayland layer-shell grants on-demand keyboard input when an Entry focuses.
                {
                    let focus_ctrl = EventControllerFocus::new();
                    let ui_focus = ui.clone();
                    focus_ctrl.connect_enter(move |_| {
                        ui_focus.ensure_keyboard_on_demand();
                    });
                    min_entry.add_controller(focus_ctrl);
                }

                {
                    let draft_c = Rc::clone(&draft_store);
                    let raw_c = res.candidate_raw.clone();
                    let sync_flag = Rc::clone(&syncing_entries);
                    let row_w = weak_row;
                    let toggle_w = toggle_btn.downgrade();
                    let exp_w = exp_btn_weak.clone();
                    min_entry.connect_changed(move |entry| {
                        if sync_flag.get() {
                            return;
                        }
                        let txt = entry.text();
                        let edit_res = {
                            let mut guard = draft_c.borrow_mut();
                            if let Some((stored_raw, d)) = guard.as_mut()
                                && *stored_raw == raw_c
                            {
                                apply_draft_min_entry_edit(d, i, txt.as_str()).map(|res| {
                                    let active_cnt = d.filters.iter().filter(|f| f.enabled).count();
                                    (res, d.filters_expanded, active_cnt, d.filters.len())
                                })
                            } else {
                                None
                            }
                        };
                        match edit_res {
                            Some((Ok(auto_enabled), expanded, active_cnt, total_cnt)) => {
                                entry.remove_css_class("filter-entry-invalid");
                                if auto_enabled {
                                    if let Some(tb) = toggle_w.upgrade() {
                                        tb.set_label("✓");
                                        tb.add_css_class("filter-toggle-on");
                                    }
                                    if let Some(r) = row_w.upgrade() {
                                        r.add_css_class("filter-row-on");
                                        r.remove_css_class("filter-row-off");
                                    }
                                    if let Some(eb) = exp_w.as_ref().and_then(|w| w.upgrade()) {
                                        eb.set_label(&format_expand_filters_label(
                                            expanded, active_cnt, total_cnt,
                                        ));
                                    }
                                }
                            }
                            Some((Err(()), _, _, _)) => {
                                entry.add_css_class("filter-entry-invalid");
                            }
                            None => {}
                        }
                    });
                }

                {
                    let ui_c = ui.clone();
                    let raw_c = res.candidate_raw.clone();
                    let draft_c = Rc::clone(&draft_store);
                    let fallback_snap = draft_snap.clone();
                    let entries_c = Rc::clone(&all_entries);
                    min_entry.connect_activate(move |_| {
                        trigger_reprice(&ui_c, &raw_c, &draft_c, &fallback_snap, &entries_c, false);
                    });
                }

                all_entries.borrow_mut().push(min_entry.downgrade());
                filter_rows.borrow_mut().push((i, row.downgrade()));
                filter_list.append(&row);
                filter_entries.push((i, min_entry));
                built_editable_entries = true;
            }

            inner.append(&filter_list);
        }

        // Compact option toggles row: Same Base · Instant Only · Corrupted · Roll 75%/85%/95%
        let opt_row = GtkBox::new(Orientation::Horizontal, 4);
        opt_row.add_css_class("price-opt-row");

        let base_btn = Button::with_label("Same Base");
        base_btn.add_css_class("filter-pill");
        if draft_snap.same_base {
            base_btn.add_css_class("filter-pill-on");
        }
        tips.attach_lazy_key(&base_btn, |k| explain_control(k, None), "opt_same_base");
        {
            let draft_c = Rc::clone(&draft_store);
            let raw_c = res.candidate_raw.clone();
            base_btn.connect_clicked(move |b| {
                let mut guard = draft_c.borrow_mut();
                if let Some((stored_raw, d)) = guard.as_mut()
                    && *stored_raw == raw_c
                {
                    d.same_base = !d.same_base;
                    if d.same_base {
                        b.add_css_class("filter-pill-on");
                    } else {
                        b.remove_css_class("filter-pill-on");
                    }
                }
            });
        }
        opt_row.append(&base_btn);

        let inst_btn = Button::with_label("Instant Only");
        inst_btn.add_css_class("filter-pill");
        if draft_snap.instant_only {
            inst_btn.add_css_class("filter-pill-on");
        }
        tips.attach_lazy_key(&inst_btn, |k| explain_control(k, None), "opt_instant");
        {
            let draft_c = Rc::clone(&draft_store);
            let raw_c = res.candidate_raw.clone();
            inst_btn.connect_clicked(move |b| {
                let mut guard = draft_c.borrow_mut();
                if let Some((stored_raw, d)) = guard.as_mut()
                    && *stored_raw == raw_c
                {
                    d.instant_only = !d.instant_only;
                    if d.instant_only {
                        b.add_css_class("filter-pill-on");
                    } else {
                        b.remove_css_class("filter-pill-on");
                    }
                }
            });
        }
        opt_row.append(&inst_btn);

        let corr_btn = Button::with_label("Corrupted");
        corr_btn.add_css_class("filter-pill");
        if draft_snap.match_corrupted {
            corr_btn.add_css_class("filter-pill-on");
        }
        tips.attach_lazy_key(&corr_btn, |k| explain_control(k, None), "opt_corrupted");
        {
            let draft_c = Rc::clone(&draft_store);
            let raw_c = res.candidate_raw.clone();
            corr_btn.connect_clicked(move |b| {
                let mut guard = draft_c.borrow_mut();
                if let Some((stored_raw, d)) = guard.as_mut()
                    && *stored_raw == raw_c
                {
                    d.match_corrupted = !d.match_corrupted;
                    if d.match_corrupted {
                        b.add_css_class("filter-pill-on");
                    } else {
                        b.remove_css_class("filter-pill-on");
                    }
                }
            });
        }
        opt_row.append(&corr_btn);

        let sp = GtkBox::new(Orientation::Horizontal, 0);
        sp.set_hexpand(true);
        opt_row.append(&sp);

        let roll_lbl = Label::new(Some("Roll:"));
        roll_lbl.add_css_class("price-opt-lbl");
        roll_lbl.set_valign(Align::Center);
        tips.attach_lazy_key(&roll_lbl, |k| explain_control(k, None), "opt_roll");
        opt_row.append(&roll_lbl);

        const ROLL_STEPS: [(f64, &str); 3] = [(0.75, "75%"), (0.85, "85%"), (0.95, "95%")];
        let init_ratio = draft_snap.min_roll_ratio;
        let active_roll_idx = ROLL_STEPS
            .iter()
            .copied()
            .enumerate()
            .min_by(|(_, (a, _)), (_, (b, _))| {
                (a - init_ratio).abs().total_cmp(&(b - init_ratio).abs())
            })
            .map_or(1, |(i, _)| i);

        let mut roll_btns: Vec<(f64, Button)> = Vec::with_capacity(ROLL_STEPS.len());
        for (i, (ratio, lbl)) in ROLL_STEPS.iter().copied().enumerate() {
            let rb = Button::with_label(lbl);
            rb.add_css_class("filter-pill");
            if i == active_roll_idx {
                rb.add_css_class("filter-pill-on");
            }
            tips.attach_lazy_key(&rb, |k| explain_control(k, None), "opt_roll");
            opt_row.append(&rb);
            roll_btns.push((ratio, rb));
        }

        // Downgrade widget handles to WeakRef before moving into signal closures so buttons
        // never create GObject strong reference cycles across Price tab re-renders.
        let weak_entries: Vec<(usize, glib::WeakRef<Entry>)> = filter_entries
            .iter()
            .map(|(fi, e)| (*fi, e.downgrade()))
            .collect();
        let weak_rbtns: Vec<glib::WeakRef<Button>> =
            roll_btns.iter().map(|(_, b)| b.downgrade()).collect();
        for (idx, (ratio, rb)) in roll_btns.iter().enumerate() {
            let ratio = *ratio;
            let draft_c = Rc::clone(&draft_store);
            let raw_c = res.candidate_raw.clone();
            let entries_c = weak_entries.clone();
            let rbtns_c = weak_rbtns.clone();
            let sync_flag = Rc::clone(&syncing_entries);
            rb.connect_clicked(move |_| {
                let updates = {
                    let mut guard = draft_c.borrow_mut();
                    let Some((stored_raw, d)) = guard.as_mut() else {
                        return;
                    };
                    if *stored_raw != raw_c {
                        return;
                    }
                    apply_roll_ratio_to_draft(d, ratio)
                };
                // Update visible Entry widgets AFTER dropping draft_store borrow and under
                // sync_flag so connect_changed never recurses or auto-enables disabled rows.
                sync_flag.set(true);
                for (fi, txt) in updates {
                    if let Some((_, we)) = entries_c.iter().find(|(idx_e, _)| *idx_e == fi)
                        && let Some(entry) = we.upgrade()
                    {
                        entry.remove_css_class("filter-entry-invalid");
                        entry.set_text(&txt);
                    }
                }
                sync_flag.set(false);
                for (ri, wb) in rbtns_c.iter().enumerate() {
                    if let Some(b) = wb.upgrade() {
                        if ri == idx {
                            b.add_css_class("filter-pill-on");
                        } else {
                            b.remove_css_class("filter-pill-on");
                        }
                    }
                }
            });
        }

        inner.append(&opt_row);
    }

    // 6. Action buttons row (Re-price / Retry + Trade + Queue)
    let act_row = GtkBox::new(Orientation::Horizontal, 4);
    act_row.add_css_class("price-actions-row");

    let reprice_lbl = if p.error.is_some() || !p.ok {
        "Retry"
    } else if offline_est {
        "Check Live"
    } else {
        "Re-price"
    };
    let reprice_btn = icon_button(ICON_SYNC, icon_sm, reprice_lbl);
    reprice_btn.add_css_class("equip-btn");
    reprice_btn.add_css_class("price-action-btn");
    reprice_btn.add_css_class("trade-btn");
    reprice_btn.set_valign(Align::Center);
    tips.attach_lazy_key(&reprice_btn, |k| explain_control(k, None), "act_reprice");
    {
        let ui_c = ui.clone();
        let raw_c = res.candidate_raw.clone();
        let draft_c = Rc::clone(&draft_store);
        let fallback_snap = draft_snap.clone();
        let entries_c = Rc::clone(&all_entries);
        reprice_btn.connect_clicked(move |_| {
            trigger_reprice(&ui_c, &raw_c, &draft_c, &fallback_snap, &entries_c, false);
        });
    }
    act_row.append(&reprice_btn);

    if let Some(url) = p
        .trade_url
        .as_deref()
        .map(str::trim)
        .filter(|u| !u.is_empty())
    {
        let trade_btn = icon_button(ICON_TRADE_EXT, icon_sm, "Trade");
        trade_btn.add_css_class("equip-btn");
        trade_btn.add_css_class("price-trade-btn");
        trade_btn.add_css_class("trade-btn");
        trade_btn.set_valign(Align::Center);
        tips.attach_lazy_key(&trade_btn, |k| explain_control(k, None), "act_open_trade");
        let url_owned = url.to_string();
        let raw_open = res.candidate_raw.clone();
        let league_open = p.league.clone();
        let orig_opts = p.options.clone();
        let draft_open = Rc::clone(&draft_store);
        let ui_open = ui.clone();
        trade_btn.connect_clicked(move |_| {
            // If the user tweaked Search Criteria filters/toggles without hitting Re-price yet,
            // build the exact live `?q=` Trade2 URL from the current draft so Trade matches screen.
            let target_url = {
                let guard = draft_open.borrow();
                if let Some((stored_raw, d)) = guard.as_ref()
                    && *stored_raw == raw_open
                    && !d.filters.is_empty()
                    && (d.filters_edited
                        || d.same_base != orig_opts.same_base
                        || d.instant_only != orig_opts.instant_only
                        || d.match_corrupted != orig_opts.match_corrupted)
                {
                    let hdr =
                        crate::pob::parse_item_header(raw_open.trim_start_matches('\u{feff}'));
                    let feat = crate::price::ItemFeatures::from_clipboard_light(&raw_open);
                    let opts = build_reprice_options(d);
                    crate::price::trade_api::build_trade_item_search_url(
                        &hdr,
                        &feat,
                        &d.filters,
                        &opts,
                        &league_open,
                    )
                } else {
                    url_owned.clone()
                }
            };
            ui_open.request_open_url(target_url);
        });
        act_row.append(&trade_btn);
    }

    // In-HUD Batch Dump-Tab Triage Queue toggle
    let queue_btn = Button::with_label(&format!("⤢ Queue ({queue_len})"));
    queue_btn.add_css_class("craft-expand-btn");
    queue_btn.set_valign(Align::Center);
    tips.attach(&queue_btn, explain_dump_queue_button(queue_len));
    {
        let ui_q = ui.clone();
        queue_btn.connect_clicked(move |_| ui_q.toggle_price_queue_expand());
    }
    act_row.append(&queue_btn);

    // Wealth-calibrated SELL! strictness quick-cycle toggle (right-aligned, gear only)
    if !res.price_only
        && let Some(thresh) = res.sell_threshold_ex
    {
        let sp_act = GtkBox::new(Orientation::Horizontal, 0);
        sp_act.set_hexpand(true);
        act_row.append(&sp_act);

        let strict_lbl = match res.sell_strictness.as_deref() {
            Some("relaxed") => "Relaxed",
            Some("strict") => "Strict",
            Some("uber_strict") => "Uber",
            Some("custom") => "Custom",
            _ => "Balanced",
        };
        let thresh_txt = format_price_ex(thresh, rate);
        let strict_btn = Button::with_label(&format!("Sell: {strict_lbl} ≥{thresh_txt}"));
        strict_btn.add_css_class("sell-strict-btn");
        strict_btn.set_valign(Align::Center);
        tips.attach(
            &strict_btn,
            explain_control("act_sell_strict", res.sell_hint.as_deref()),
        );
        let ui_s = ui.clone();
        strict_btn.connect_clicked(move |_| ui_s.request_cycle_sell_strictness());
        act_row.append(&strict_btn);
    }
    inner.append(&act_row);

    // 7. Top Comparable Listings Table
    if !compact && !p.comps.is_empty() {
        build_comps_section(&inner, &p.comps, rate, &ui, tips, scale);
    }

    if compact {
        body.append(&inner);
    } else {
        wrap_scroll_scaled(body, &inner, scroll_max_h);
    }
    debug_assert_eq!(
        built_editable_entries,
        price_body_has_editable_entries(Some(p), res.price_only, compact, draft_snap.filters.len())
    );
    built_editable_entries
}

#[cfg(test)]
mod tests {
    use super::fair_histogram_bucket_index;
    use crate::types::PriceBucket;

    #[test]
    fn fair_histogram_bucket_index_tolerates_log_exp_outer_endpoint_drift() {
        let drifted = 3.0_f64.ln().exp();
        assert_ne!(drifted, 3.0_f64);

        let buckets_lo = vec![
            PriceBucket {
                label: "3–10 Ex".into(),
                min_ex: drifted,
                max_ex: 10.0,
                count: 2,
                instant_count: 1,
            },
            PriceBucket {
                label: "10–30 Ex".into(),
                min_ex: 10.0,
                max_ex: 30.0,
                count: 4,
                instant_count: 3,
            },
        ];
        assert_eq!(fair_histogram_bucket_index(&buckets_lo, 3.0), Some(0));

        let buckets_hi = vec![
            PriceBucket {
                label: "1–2 Ex".into(),
                min_ex: 1.0,
                max_ex: 2.0,
                count: 2,
                instant_count: 1,
            },
            PriceBucket {
                label: "2–3 Ex".into(),
                min_ex: 2.0,
                max_ex: 3.0,
                count: 3,
                instant_count: 2,
            },
        ];
        assert_eq!(fair_histogram_bucket_index(&buckets_hi, drifted), Some(1));
        assert_eq!(fair_histogram_bucket_index(&buckets_hi, 0.99), None);
        assert_eq!(fair_histogram_bucket_index(&buckets_hi, 3.01), None);
    }

    #[test]
    fn highlight_histogram_bucket_falls_back_to_nearest_populated_discrete_bar() {
        let discrete = vec![
            PriceBucket {
                label: "0.28 Ex".into(),
                min_ex: 0.28,
                max_ex: 0.28,
                count: 1,
                instant_count: 1,
            },
            PriceBucket {
                label: "1 Ex".into(),
                min_ex: 1.0,
                max_ex: 1.0,
                count: 19,
                instant_count: 18,
            },
        ];
        // Slope-adjusted Fair Value 1.2 Ex sits slightly above discrete 1 Ex peak
        assert_eq!(fair_histogram_bucket_index(&discrete, 1.2), None);
        assert_eq!(
            super::highlight_histogram_bucket_index(&discrete, 1.2),
            Some(1)
        );
        // Wildly out-of-range estimate (>3x) does not highlight an unrelated bar
        assert_eq!(
            super::highlight_histogram_bucket_index(&discrete, 10.0),
            None
        );
    }
}
