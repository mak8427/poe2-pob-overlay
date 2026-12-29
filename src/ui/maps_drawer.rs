//! Native in-game GTK4 `Maps & Session` header drawer (`~840px`, `KeyboardMode::None`).
//!
//! 100% click-driven with ZERO text inputs (`set_selectable(false)` on preview label):
//! - Left column: Build-aware `<= 250`-byte PoE 2 Stash & Vendor Regex Builder
//!   (Waystones · Tablets · Relics · Vendors) auto-seeded from PoB 2 defenses & archetype.
//! - Right column: Conditional Precursor Tablet / Sekhema Relic Scanner card, live
//!   `Client.txt` Session KPI strip (`MAPS/HR`, `AVG TIME`, `DIV/HR`, `DEATHS`),
//!   Recent Maps mini-table, and Notable Drops (`Ctrl+C`) ledger.

use crate::maps::{
    BuildRegexContext, CompiledRegex, MAX_POE2_REGEX_LEN, MapSessionSnapshot, RegexCategory,
    RegexCompileRequest, RegexMode, RegexRule, TabletRelicKind, TabletRelicReport, TabletTier,
    TabletVerdict, compile_regex, default_selection_for_build, rules_for_mode,
};
use crate::ui::OverlayUi;
use crate::ui::format::{
    clear_box, format_price_ex, rule, set_css_class, sync_exclusive_css_class, wrap_scroll_scaled,
};
use crate::ui::tooltip::TooltipManager;
use crate::ui::tooltip_content::{
    RichTooltip, explain_maps_regex_budget, explain_maps_regex_chip, explain_maps_regex_mode,
    explain_maps_session_kpi, explain_tablet_relic_mod, explain_tablet_relic_report,
};
use gtk4::glib;
use gtk4::pango::{EllipsizeMode, WrapMode};
use gtk4::prelude::*;
use gtk4::{Align, Box as GtkBox, Button, FlowBox, Label, Orientation, ProgressBar, SelectionMode};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

/// Persistent UI state for the in-HUD `Maps & Session` header drawer.
#[derive(Debug, Clone)]
pub(crate) struct MapsDrawerUiState {
    pub open: bool,
    pub mode: RegexMode,
    pub selected_ids: HashMap<RegexMode, HashSet<String>>,
    pub user_customized: HashSet<RegexMode>,
    pub include_extra_danger: bool,
    pub build_ctx: BuildRegexContext,
    pub session: MapSessionSnapshot,
    pub client_log_configured: bool,
    pub last_tablet_relic: Option<TabletRelicReport>,
}

impl Default for MapsDrawerUiState {
    fn default() -> Self {
        let ctx = BuildRegexContext::default();
        let mut selected_ids = HashMap::new();
        for &m in RegexMode::ALL {
            let req = default_selection_for_build(m, &ctx);
            selected_ids.insert(m, req.selected_ids.into_iter().collect());
        }
        Self {
            open: false,
            mode: RegexMode::Waystones,
            selected_ids,
            user_customized: HashSet::new(),
            include_extra_danger: true,
            build_ctx: ctx,
            session: MapSessionSnapshot::default(),
            client_log_configured: false,
            last_tablet_relic: None,
        }
    }
}

impl MapsDrawerUiState {
    /// Collapses the Maps drawer if open. Returns `true` when state changed.
    pub(crate) fn collapse(&mut self) -> bool {
        if self.open {
            self.open = false;
            true
        } else {
            false
        }
    }

    /// Updates the PoB 2 build context and refreshes any regex mode the user hasn't manually edited.
    pub(crate) fn apply_build_context(&mut self, ctx: BuildRegexContext) {
        self.build_ctx = ctx;
        for &m in RegexMode::ALL {
            if !self.user_customized.contains(&m) {
                let req = default_selection_for_build(m, &self.build_ctx);
                self.selected_ids
                    .insert(m, req.selected_ids.into_iter().collect());
                if m == RegexMode::Waystones {
                    self.include_extra_danger = true;
                }
            }
        }
    }

    pub(crate) fn set_mode(&mut self, mode: RegexMode) {
        self.mode = mode;
    }

    pub(crate) fn is_selected(&self, id: &str) -> bool {
        self.selected_ids
            .get(&self.mode)
            .is_some_and(|set| set.contains(id))
    }

    pub(crate) fn toggle_rule(&mut self, id: &str) {
        let entry = self.selected_ids.entry(self.mode).or_default();
        if !entry.remove(id) {
            entry.insert(id.to_string());
        }
        self.user_customized.insert(self.mode);
    }

    pub(crate) fn reset_mode_to_build(&mut self) {
        self.user_customized.remove(&self.mode);
        let req = default_selection_for_build(self.mode, &self.build_ctx);
        self.selected_ids
            .insert(self.mode, req.selected_ids.into_iter().collect());
        if self.mode == RegexMode::Waystones {
            self.include_extra_danger = true;
        }
    }

    pub(crate) fn clear_mode(&mut self) {
        self.selected_ids.entry(self.mode).or_default().clear();
        self.user_customized.insert(self.mode);
        if self.mode == RegexMode::Waystones {
            self.include_extra_danger = false;
        }
    }

    pub(crate) fn compile_active(&self) -> CompiledRegex {
        let empty = HashSet::new();
        let active_set = self.selected_ids.get(&self.mode).unwrap_or(&empty);
        let selected_ids: Vec<String> = rules_for_mode(self.mode)
            .into_iter()
            .filter(|r| active_set.contains(r.id))
            .map(|r| r.id.to_string())
            .collect();
        let extra_excludes = if self.mode == RegexMode::Waystones && self.include_extra_danger {
            self.build_ctx.extra_danger_mods.clone()
        } else {
            Vec::new()
        };
        compile_regex(&RegexCompileRequest {
            mode: self.mode,
            selected_ids,
            positive_match_all: false,
            extra_excludes,
            extra_includes: Vec::new(),
            max_len: MAX_POE2_REGEX_LEN,
        })
    }
}

pub(crate) fn fmt_mm_ss(total_secs: u64) -> String {
    let hours = total_secs / 3600;
    let mins = (total_secs % 3600) / 60;
    let secs = total_secs % 60;
    if hours > 0 {
        format!("{hours}:{mins:02}:{secs:02}")
    } else {
        format!("{mins:02}:{secs:02}")
    }
}

fn format_pace_rate(div_per_hr: f64, ex_per_hr: f64) -> String {
    if !ex_per_hr.is_finite() || ex_per_hr <= 0.05 {
        return "—".to_string();
    }
    if div_per_hr.is_finite() && div_per_hr >= 1.0 {
        format!("{div_per_hr:.1} Div")
    } else if ex_per_hr >= 10.0 {
        format!("{ex_per_hr:.0} Ex")
    } else {
        format!("{ex_per_hr:.1} Ex")
    }
}

fn short_mode_pill_label(mode: RegexMode) -> &'static str {
    match mode {
        RegexMode::Waystones => "Waystones",
        RegexMode::PrecursorTablets => "Tablets",
        RegexMode::SekhemaRelics => "Relics",
        RegexMode::VendorGear => "Vendors",
    }
}

fn tier_badge_class(tier: TabletTier) -> &'static str {
    match tier {
        TabletTier::S => "tier-s",
        TabletTier::A => "tier-a",
        TabletTier::B => "tier-b",
        TabletTier::C => "tier-c",
    }
}

fn verdict_badge_parts(verdict: TabletVerdict) -> (&'static str, &'static str) {
    match verdict {
        TabletVerdict::KeepJuice => ("★ JUICE", "juice"),
        TabletVerdict::Sellable => ("SELLABLE", "sellable"),
        TabletVerdict::Reforge => ("REFORGE 3:1", "reforge"),
        TabletVerdict::Craft => ("CRAFT", "solid"),
        TabletVerdict::Solid => ("SOLID", "solid"),
    }
}

/// Shared crisp `.drawer-card.scanner` summary block for Precursor Tablets & Sekhema Relics.
/// Rendered both in the Maps drawer (conditional right column) and in the Summary tab.
pub(crate) fn build_tablet_relic_scanner_card(
    container: &GtkBox,
    rep: &TabletRelicReport,
    div_rate: f64,
    tips: &TooltipManager,
) {
    let card = GtkBox::new(Orientation::Vertical, 3);
    card.add_css_class("drawer-card");
    card.add_css_class("scanner");

    // Header + item identity/summary wrapper: owns the card-level report tooltip as a
    // non-overlapping sibling of the per-mod rows below (R10-4: no nested tooltip triggers).
    let hdr_summary_box = GtkBox::new(Orientation::Vertical, 4);

    // Header row: Mechanic/Shape + Tier badge + Verdict badge
    let top = GtkBox::new(Orientation::Horizontal, 5);
    let kind_hdr = match rep.kind {
        TabletRelicKind::PrecursorTablet => {
            if let Some(maps) = rep.maps_in_range {
                format!(
                    "{} TABLET · {maps} MAPS",
                    rep.mechanic.label().to_uppercase()
                )
            } else {
                format!("{} TABLET", rep.mechanic.label().to_uppercase())
            }
        }
        TabletRelicKind::SekhemaRelic => {
            let fp = rep
                .relic_shape
                .map(|s| format!(" ({})", s.footprint()))
                .unwrap_or_default();
            format!("SEKHEMA RELIC{fp}")
        }
    };
    let hdr_l = Label::new(Some(&kind_hdr));
    hdr_l.set_xalign(0.0);
    hdr_l.set_hexpand(true);
    hdr_l.set_ellipsize(EllipsizeMode::End);
    hdr_l.set_max_width_chars(28);
    hdr_l.add_css_class("section-header");
    hdr_l.set_margin_top(0);
    top.append(&hdr_l);

    let tier_l = Label::new(Some(&format!("{}-TIER", rep.tier)));
    tier_l.add_css_class("scanner-tier-badge");
    tier_l.add_css_class(tier_badge_class(rep.tier));
    tier_l.set_valign(Align::Center);
    top.append(&tier_l);

    let (v_txt, v_cls) = verdict_badge_parts(rep.verdict);
    let verdict_l = Label::new(Some(v_txt));
    verdict_l.add_css_class("scanner-verdict-badge");
    verdict_l.add_css_class(v_cls);
    verdict_l.set_valign(Align::Center);
    top.append(&verdict_l);
    hdr_summary_box.append(&top);

    // Item name + synergy / economy summary
    let mut sub_parts: Vec<String> = Vec::new();
    if !rep.name.trim().is_empty() {
        sub_parts.push(rep.name.trim().to_string());
    }
    if let Some(ex) = rep.economy_price_ex.filter(|v| v.is_finite() && *v > 0.0) {
        sub_parts.push(format!("~{}", format_price_ex(ex, div_rate)));
    }
    if !sub_parts.is_empty() {
        let name_l = Label::new(Some(&sub_parts.join(" · ")));
        name_l.set_xalign(0.0);
        name_l.set_ellipsize(EllipsizeMode::End);
        name_l.set_max_width_chars(46);
        name_l.add_css_class("tbl-new");
        hdr_summary_box.append(&name_l);
    }

    let syn_txt = if !rep.synergies.is_empty() {
        rep.synergies.join(" · ")
    } else {
        rep.plain_summary.clone()
    };
    if !syn_txt.trim().is_empty() {
        let syn_l = Label::new(Some(syn_txt.trim()));
        syn_l.set_xalign(0.0);
        syn_l.set_wrap(true);
        syn_l.set_max_width_chars(48);
        syn_l.add_css_class("subtitle");
        hdr_summary_box.append(&syn_l);
    }

    let rep_owned = rep.clone();
    tips.attach_dynamic(&hdr_summary_box, move || {
        Some(explain_tablet_relic_report(&rep_owned, div_rate))
    });
    card.append(&hdr_summary_box);

    // Up to 3 scored mods
    for m in rep.mods.iter().take(3) {
        let row = GtkBox::new(Orientation::Horizontal, 6);
        row.add_css_class("drawer-row");

        let m_tier = Label::new(Some(m.tier.as_str()));
        m_tier.add_css_class("scanner-tier-badge");
        m_tier.add_css_class(tier_badge_class(m.tier));
        m_tier.set_valign(Align::Center);
        row.append(&m_tier);

        let m_txt = Label::new(Some(&m.text));
        m_txt.set_xalign(0.0);
        m_txt.set_hexpand(true);
        m_txt.set_ellipsize(EllipsizeMode::End);
        m_txt.set_max_width_chars(38);
        m_txt.add_css_class("advice-text");
        row.append(&m_txt);

        let m_owned = m.clone();
        tips.attach_dynamic(&row, move || Some(explain_tablet_relic_mod(&m_owned)));
        card.append(&row);
    }

    container.append(&card);
}

/// Formats a compiled PoE 2 stash regex for visual wrapping by allowing clean line breaks
/// after `|` alternations instead of mid-character-class (e.g. never splitting `[do]` across lines).
pub(crate) fn format_display_regex(regex: &str) -> String {
    regex.replace('|', "|\u{200B}")
}

/// Structural fingerprint of the right-column Recent Maps / Notable Drops lists so periodic 5s
/// `MapSessionUpdate` ticks can mutate the live timer + 4 KPIs in-place (`0.03 ms`) without
/// tearing down lists, tooltips, or scroll position.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SessionListsSig {
    client_log_configured: bool,
    in_map: bool,
    active_zone: String,
    maps_completed: usize,
    deaths: u32,
    drops_logged: usize,
    div_rate_bits: u64,
    recent_len: usize,
    drops_len: usize,
    recent_head: Option<(String, u64, u32, u64)>,
    drop_head: Option<(String, u64, u64)>,
}

impl SessionListsSig {
    fn from_state(st: &MapsDrawerUiState) -> Self {
        let s = &st.session;
        Self {
            client_log_configured: st.client_log_configured,
            in_map: s.in_map,
            active_zone: s.active_zone.clone(),
            maps_completed: s.maps_completed,
            deaths: s.deaths,
            drops_logged: s.drops_logged,
            div_rate_bits: effective_div_rate(s.divine_exalt_rate).to_bits(),
            recent_len: s.recent_maps.len(),
            drops_len: s.notable_drops.len(),
            recent_head: s.recent_maps.first().map(|r| {
                (
                    r.zone.clone(),
                    r.duration_secs,
                    r.deaths,
                    r.loot_ex.to_bits(),
                )
            }),
            drop_head: s
                .notable_drops
                .first()
                .map(|d| (d.item_name.clone(), d.stack_size, d.value_ex.to_bits())),
        }
    }
}

/// Weak widget handles for the mounted `Maps & Session` drawer so chip clicks, Reset/Clear,
/// Scanner updates, and 5s `MapSessionUpdate` ticks update in-place without destroying the
/// 2-column widget tree, dismissing hovered tooltips, cancelling `✓ Copied!`, or resetting scroll.
pub(crate) struct MapsDrawerHandles {
    mode: RegexMode,
    compiled_regex: Rc<RefCell<String>>,
    copy_reset_timer: Rc<RefCell<Option<glib::SourceId>>>,
    zone_pill: glib::WeakRef<Label>,
    chip_btns: Vec<(&'static RegexRule, glib::WeakRef<Button>)>,
    incl_count_lbl: Option<glib::WeakRef<Label>>,
    count_l: glib::WeakRef<Label>,
    budget_bar: glib::WeakRef<ProgressBar>,
    preview_lbl: glib::WeakRef<Label>,
    copy_btn: glib::WeakRef<Button>,
    clear_btn: glib::WeakRef<Button>,
    status_l: glib::WeakRef<Label>,
    scanner_slot: glib::WeakRef<GtkBox>,
    kpi_mhr: (glib::WeakRef<Label>, glib::WeakRef<Label>),
    kpi_avg: (glib::WeakRef<Label>, glib::WeakRef<Label>),
    kpi_dhr: (glib::WeakRef<Label>, glib::WeakRef<Label>),
    kpi_rip: (glib::WeakRef<Label>, glib::WeakRef<Label>),
    session_lists_box: glib::WeakRef<GtkBox>,
    live_dur_lbl: Option<glib::WeakRef<Label>>,
    last_session_sig: SessionListsSig,
}

impl Drop for MapsDrawerHandles {
    fn drop(&mut self) {
        if let Some(id) = self.copy_reset_timer.borrow_mut().take() {
            id.remove();
        }
    }
}

impl MapsDrawerHandles {
    /// Updates regex chips, active inclusion count, byte counter, progress bar, monospace preview,
    /// Copy/Clear button sensitivity, and status text in-place for the current `RegexMode`.
    /// Returns `false` if the mode changed or the drawer was unmounted (caller falls back to rebuild).
    pub(crate) fn sync_regex_in_place(&self, st: &MapsDrawerUiState) -> bool {
        if self.mode != st.mode {
            return false;
        }
        let (
            Some(count_l),
            Some(bar),
            Some(preview_lbl),
            Some(copy_btn),
            Some(clear_btn),
            Some(status_l),
        ) = (
            self.count_l.upgrade(),
            self.budget_bar.upgrade(),
            self.preview_lbl.upgrade(),
            self.copy_btn.upgrade(),
            self.clear_btn.upgrade(),
            self.status_l.upgrade(),
        )
        else {
            return false;
        };

        let compiled = st.compile_active();
        let regex_changed = {
            let mut cur = self.compiled_regex.borrow_mut();
            if *cur != compiled.regex {
                *cur = compiled.regex.clone();
                true
            } else {
                false
            }
        };
        if regex_changed {
            if let Some(prev_id) = self.copy_reset_timer.borrow_mut().take() {
                prev_id.remove();
            }
            copy_btn.remove_css_class("copied");
            if copy_btn.label().as_deref() != Some("Copy Regex") {
                copy_btn.set_label("Copy Regex");
            }
        }

        let empty_set = HashSet::new();
        let selected_set = st.selected_ids.get(&st.mode).unwrap_or(&empty_set);
        let dropped_set: HashSet<&'static str> = compiled.dropped_ids.iter().copied().collect();

        let mut active_incl = 0usize;
        for (r, bw) in &self.chip_btns {
            let is_on = selected_set.contains(r.id);
            let is_drop = dropped_set.contains(r.id);
            let is_brick_group =
                r.exclude || matches!(r.category, RegexCategory::Brick | RegexCategory::Caution);
            if !is_brick_group && is_on {
                active_incl += 1;
            }
            if let Some(btn) = bw.upgrade() {
                let chip_lbl = format_chip_label(r, is_on);
                if btn.label().as_deref() != Some(chip_lbl.as_str()) {
                    btn.set_label(&chip_lbl);
                }
                set_css_class(&btn, "active", is_on);
                set_css_class(&btn, "dropped", is_drop);
            }
        }
        if let Some(cnt_l) = self.incl_count_lbl.as_ref().and_then(|w| w.upgrade()) {
            cnt_l.set_text(&format!("{active_incl} active"));
        }

        let total_dropped = compiled.dropped_ids.len() + compiled.dropped_custom_count;
        let has_dropped = total_dropped > 0;
        let is_over = compiled.byte_len > MAX_POE2_REGEX_LEN || has_dropped;
        let is_warn = !is_over && compiled.byte_len >= 210;

        let budget_state = if is_over {
            Some("over")
        } else if is_warn {
            Some("warn")
        } else {
            None
        };
        count_l.set_text(&format!("{} / {} ch", compiled.byte_len, compiled.max_len));
        sync_exclusive_css_class(&count_l, &["over", "warn"], budget_state);
        sync_exclusive_css_class(&bar, &["over", "warn"], budget_state);
        let frac = if compiled.max_len > 0 {
            (compiled.byte_len as f64 / compiled.max_len as f64).clamp(0.0, 1.0)
        } else {
            0.0
        };
        bar.set_fraction(frac);

        if compiled.regex.is_empty() {
            sync_exclusive_css_class(
                &preview_lbl,
                &["maps-regex-text", "maps-regex-placeholder"],
                Some("maps-regex-placeholder"),
            );
            preview_lbl.set_text("Select chips above to build a PoE 2 stash search…");
        } else {
            sync_exclusive_css_class(
                &preview_lbl,
                &["maps-regex-text", "maps-regex-placeholder"],
                Some("maps-regex-text"),
            );
            preview_lbl.set_text(&format_display_regex(&compiled.regex));
        }

        copy_btn.set_sensitive(!compiled.regex.is_empty());
        clear_btn.set_sensitive(!compiled.regex.is_empty() || !selected_set.is_empty());

        let (status_txt, status_cls) = regex_status_parts(&compiled);
        sync_exclusive_css_class(
            &status_l,
            &["subtitle", "diff-warn", "diff-pos"],
            Some(status_cls),
        );
        status_l.set_text(&status_txt);
        true
    }

    /// Updates live `Client.txt` zone pill, 4 session KPIs, and (only when lists actually changed)
    /// the Recent Maps / Notable Drops container WITHOUT calling `tips.hide_all()`, WITHOUT touching
    /// the Regex Builder column or `✓ Copied!` button, and WITHOUT resetting scroll.
    pub(crate) fn update_session_in_place(
        &mut self,
        st: &MapsDrawerUiState,
        tips: &TooltipManager,
    ) -> bool {
        let (Some(zone_pill), Some(lists_box)) =
            (self.zone_pill.upgrade(), self.session_lists_box.upgrade())
        else {
            return false;
        };
        let sess = &st.session;
        let div_rate = effective_div_rate(sess.divine_exalt_rate);

        // 1. Live Zone Pill
        let pill_txt = format_zone_pill_text(sess);
        if zone_pill.text().as_str() != pill_txt {
            zone_pill.set_text(&pill_txt);
        }
        set_css_class(&zone_pill, "in-map", sess.in_map);

        // 2. 4 Session KPIs
        let mhr_val = if sess.maps_per_hour > 0.05 {
            format!("{:.1}", sess.maps_per_hour)
        } else {
            "—".to_string()
        };
        update_kpi_labels(
            &self.kpi_mhr,
            &mhr_val,
            &format!("{} done", sess.maps_completed),
            if sess.maps_per_hour >= 10.0 {
                "pos"
            } else {
                ""
            },
        );

        let avg_val = if sess.avg_map_secs >= 1.0 {
            fmt_mm_ss(sess.avg_map_secs.round() as u64)
        } else {
            "—".to_string()
        };
        update_kpi_labels(
            &self.kpi_avg,
            &avg_val,
            &format!("HO {:.0}%", sess.hideout_pct.clamp(0.0, 100.0)),
            "",
        );

        let dhr_val = format_pace_rate(sess.div_per_hour, sess.ex_per_hour);
        let dhr_sub = if sess.gross_ex > 0.05 {
            format!("total {}", format_price_ex(sess.gross_ex, div_rate))
        } else {
            "0 drops".to_string()
        };
        update_kpi_labels(
            &self.kpi_dhr,
            &dhr_val,
            &dhr_sub,
            if sess.div_per_hour >= 1.0 { "pos" } else { "" },
        );

        update_kpi_labels(
            &self.kpi_rip,
            &format!("{}", sess.deaths),
            if sess.deaths == 0 {
                "deathless"
            } else {
                "total"
            },
            if sess.deaths == 0 { "pos" } else { "neg" },
        );

        // 3. Fast path vs list update
        let sig = SessionListsSig::from_state(st);
        let div_rate_changed = sig.div_rate_bits != self.last_session_sig.div_rate_bits;
        if sig == self.last_session_sig {
            if let Some(dl) = self.live_dur_lbl.as_ref().and_then(|w| w.upgrade()) {
                dl.set_text(&fmt_mm_ss(sess.active_map_secs));
            }
        } else {
            self.live_dur_lbl = populate_session_lists(&lists_box, st, div_rate, tips);
            if div_rate_changed {
                let _ = self.update_scanner_in_place(st, tips);
            }
            self.last_session_sig = sig;
        }
        true
    }

    /// Updates ONLY the conditional Tablet / Relic Scanner Card in-place without rebuilding regex chips.
    pub(crate) fn update_scanner_in_place(
        &self,
        st: &MapsDrawerUiState,
        tips: &TooltipManager,
    ) -> bool {
        let Some(slot) = self.scanner_slot.upgrade() else {
            return false;
        };
        clear_box(&slot);
        if let Some(ref tr) = st.last_tablet_relic {
            let div_rate = effective_div_rate(st.session.divine_exalt_rate);
            build_tablet_relic_scanner_card(&slot, tr, div_rate, tips);
            slot.set_visible(true);
        } else {
            slot.set_visible(false);
        }
        true
    }
}

fn effective_div_rate(rate: f64) -> f64 {
    if rate.is_finite() && rate > 1.0 {
        rate
    } else {
        100.0
    }
}

fn format_zone_pill_text(sess: &MapSessionSnapshot) -> String {
    if sess.in_map {
        let z = if sess.active_zone.trim().is_empty() {
            "In Map"
        } else {
            sess.active_zone.trim()
        };
        format!("● {z} · {}", fmt_mm_ss(sess.active_map_secs))
    } else if !sess.active_zone.trim().is_empty() {
        format!("○ {}", sess.active_zone.trim())
    } else {
        "○ Hideout".to_string()
    }
}

fn format_chip_label(r: &RegexRule, is_on: bool) -> String {
    if is_on && r.exclude {
        format!("✕ {}", r.label)
    } else if is_on {
        format!("✓ {}", r.label)
    } else {
        r.label.to_string()
    }
}

fn regex_status_parts(compiled: &CompiledRegex) -> (String, &'static str) {
    let total_dropped = compiled.dropped_ids.len() + compiled.dropped_custom_count;
    if compiled.regex.is_empty() {
        ("0 rules active".to_string(), "subtitle")
    } else if total_dropped > 0 {
        (
            format!("Dropped {total_dropped} low-priority rules"),
            "diff-warn",
        )
    } else {
        ("Fits stash box ✓".to_string(), "diff-pos")
    }
}

fn make_maps_kpi(
    label: &str,
    value: &str,
    sub: &str,
    tone: &str,
    first: bool,
) -> (GtkBox, Label, Label) {
    let k = GtkBox::new(Orientation::Vertical, 0);
    k.add_css_class("kpi");
    k.add_css_class(if first { "first" } else { "sep" });
    let l = Label::new(Some(label));
    l.set_xalign(0.0);
    l.add_css_class("kpi-label");
    let v = Label::new(Some(value));
    v.set_xalign(0.0);
    v.add_css_class("kpi-val");
    if !tone.is_empty() {
        v.add_css_class(tone);
    }
    let s = Label::new(Some(sub));
    s.set_xalign(0.0);
    s.add_css_class("kpi-sub");
    k.append(&l);
    k.append(&v);
    k.append(&s);
    (k, v, s)
}

fn update_kpi_labels(
    pair: &(glib::WeakRef<Label>, glib::WeakRef<Label>),
    val: &str,
    sub: &str,
    tone: &str,
) {
    if let Some(v) = pair.0.upgrade() {
        if v.text().as_str() != val {
            v.set_text(val);
        }
        sync_exclusive_css_class(
            &v,
            &["pos", "neg", "warn"],
            (!tone.is_empty()).then_some(tone),
        );
    }
    if let Some(s) = pair.1.upgrade()
        && s.text().as_str() != sub
    {
        s.set_text(sub);
    }
}

fn build_client_log_hint_card(tips: &TooltipManager) -> GtkBox {
    let warn_card = GtkBox::new(Orientation::Horizontal, 6);
    warn_card.add_css_class("drawer-card");
    warn_card.add_css_class("warn");
    let wl = Label::new(Some(
        "Set client_log_path in config.toml for live map timers (Ctrl+C loot tracking still works).",
    ));
    wl.set_xalign(0.0);
    wl.set_wrap(true);
    wl.set_max_width_chars(48);
    wl.add_css_class("subtitle");
    warn_card.append(&wl);
    tips.attach_dynamic(&warn_card, || {
        Some(
            RichTooltip::new(
                "Configure PoE 2 Client.txt",
                "waystone",
                "Link your PoE 2 Client.txt log to enable live [[map_session|map timers and pace]].",
            )
            .section(
                "Setup",
                "• Set **client_log_path** under **[sync]** in config.toml to your game's logs/Client.txt.\n✓ Unlocks zone detection, clear times, Maps/hr, and death tracking.\n◈ Ctrl+C drop logging works even without Client.txt.",
            )
            .keywords(&["map_session"]),
        )
    });
    warn_card
}

fn build_recent_maps_section(
    container: &GtkBox,
    sess: &MapSessionSnapshot,
    div_rate: f64,
) -> Option<glib::WeakRef<Label>> {
    let maps_hdr = Label::new(Some("RECENT MAPS"));
    maps_hdr.add_css_class("section-header");
    maps_hdr.set_xalign(0.0);
    container.append(&maps_hdr);

    if !sess.in_map && sess.recent_maps.is_empty() {
        let empty = Label::new(Some("Enter a map to track clear times & pace."));
        empty.set_xalign(0.0);
        empty.set_wrap(true);
        empty.set_max_width_chars(48);
        empty.add_css_class("subtitle");
        container.append(&empty);
        return None;
    }

    let mut live_dur_weak = None;
    let mlist = GtkBox::new(Orientation::Vertical, 2);
    if sess.in_map {
        let live_row = GtkBox::new(Orientation::Horizontal, 6);
        live_row.add_css_class("drawer-row");
        live_row.add_css_class("live");

        let z_name = if sess.active_zone.trim().is_empty() {
            "Active Map"
        } else {
            sess.active_zone.trim()
        };
        let zl = Label::new(Some(&format!("● {z_name}")));
        zl.set_xalign(0.0);
        zl.set_hexpand(true);
        zl.set_ellipsize(EllipsizeMode::End);
        zl.set_max_width_chars(22);
        zl.add_css_class("tbl-new");
        live_row.append(&zl);

        let dur_l = Label::new(Some(&fmt_mm_ss(sess.active_map_secs)));
        dur_l.add_css_class("diff-pos");
        dur_l.set_xalign(1.0);
        live_dur_weak = Some(dur_l.downgrade());
        live_row.append(&dur_l);

        let tag_l = Label::new(Some("LIVE"));
        tag_l.add_css_class("diff-pos");
        live_row.append(&tag_l);
        mlist.append(&live_row);
    }

    for run in sess.recent_maps.iter().take(5) {
        let row = GtkBox::new(Orientation::Horizontal, 6);
        row.add_css_class("drawer-row");
        if run.deaths > 0 {
            row.add_css_class("rip");
        }

        let zl = Label::new(Some(&run.zone));
        zl.set_xalign(0.0);
        zl.set_hexpand(true);
        zl.set_ellipsize(EllipsizeMode::End);
        zl.set_max_width_chars(20);
        zl.add_css_class("tbl-name");
        row.append(&zl);

        let dur_l = Label::new(Some(&fmt_mm_ss(run.duration_secs)));
        dur_l.add_css_class("tbl-num");
        dur_l.set_xalign(1.0);
        row.append(&dur_l);

        let loot_txt = if run.loot_ex > 0.05 {
            format_price_ex(run.loot_ex, div_rate)
        } else {
            "—".to_string()
        };
        let loot_l = Label::new(Some(&loot_txt));
        loot_l.add_css_class(if run.loot_ex >= div_rate {
            "diff-pos"
        } else {
            "tbl-num"
        });
        loot_l.set_xalign(1.0);
        loot_l.set_width_chars(7);
        row.append(&loot_l);

        let res_l = if run.deaths == 0 {
            let l = Label::new(Some("✓"));
            l.add_css_class("diff-pos");
            l
        } else {
            let l = Label::new(Some(&format!("✕ {}d", run.deaths)));
            l.add_css_class("diff-neg");
            l
        };
        res_l.set_xalign(1.0);
        res_l.set_width_chars(4);
        row.append(&res_l);

        mlist.append(&row);
    }
    container.append(&mlist);
    live_dur_weak
}

fn build_notable_drops_section(container: &GtkBox, sess: &MapSessionSnapshot, div_rate: f64) {
    let drops_hdr_row = GtkBox::new(Orientation::Horizontal, 6);
    let dhdr = Label::new(Some("NOTABLE DROPS (CTRL+C)"));
    dhdr.add_css_class("section-header");
    dhdr.set_xalign(0.0);
    dhdr.set_hexpand(true);
    drops_hdr_row.append(&dhdr);
    if sess.drops_logged > 0 {
        let dcnt = Label::new(Some(&format!("{} logged", sess.drops_logged)));
        dcnt.add_css_class("subtitle");
        dcnt.set_valign(Align::End);
        drops_hdr_row.append(&dcnt);
    }
    container.append(&drops_hdr_row);

    if sess.notable_drops.is_empty() {
        let empty = Label::new(Some("Ctrl+C drops (≥ 1 Ex) to log session loot."));
        empty.set_xalign(0.0);
        empty.set_wrap(true);
        empty.set_max_width_chars(48);
        empty.add_css_class("subtitle");
        container.append(&empty);
        return;
    }

    let dlist = GtkBox::new(Orientation::Vertical, 2);
    for drop in sess.notable_drops.iter().take(5) {
        let is_div = drop.value_ex >= div_rate;
        let row = GtkBox::new(Orientation::Horizontal, 6);
        row.add_css_class("drawer-row");
        if is_div {
            row.add_css_class("divine");
        }

        let display_item = if drop.stack_size > 1 {
            format!("{}× {}", drop.stack_size, drop.item_name)
        } else {
            drop.item_name.clone()
        };
        let il = Label::new(Some(&display_item));
        il.set_xalign(0.0);
        il.set_hexpand(true);
        il.set_ellipsize(EllipsizeMode::End);
        il.set_max_width_chars(24);
        il.add_css_class("tbl-new");
        row.append(&il);

        if !drop.zone.trim().is_empty() {
            let zl = Label::new(Some(drop.zone.trim()));
            zl.set_ellipsize(EllipsizeMode::End);
            zl.set_max_width_chars(14);
            zl.add_css_class("subtitle");
            row.append(&zl);
        }

        let vl = Label::new(Some(&format_price_ex(drop.value_ex, div_rate)));
        vl.set_xalign(1.0);
        vl.set_width_chars(7);
        vl.add_css_class(if is_div { "diff-pos" } else { "tbl-new" });
        row.append(&vl);

        dlist.append(&row);
    }
    container.append(&dlist);
}

fn populate_session_lists(
    container: &GtkBox,
    st: &MapsDrawerUiState,
    div_rate: f64,
    tips: &TooltipManager,
) -> Option<glib::WeakRef<Label>> {
    clear_box(container);
    if !st.client_log_configured {
        container.append(&build_client_log_hint_card(tips));
    }
    let live_dur_weak = build_recent_maps_section(container, &st.session, div_rate);
    build_notable_drops_section(container, &st.session, div_rate);
    live_dur_weak
}

#[allow(clippy::too_many_arguments)]
fn build_chip_flow(
    rules: &[&'static RegexRule],
    is_brick_group: bool,
    selected: &HashSet<String>,
    dropped: &HashSet<&'static str>,
    state: &Rc<RefCell<MapsDrawerUiState>>,
    ui: &OverlayUi,
    tips: &TooltipManager,
    out_btns: &mut Vec<(&'static RegexRule, glib::WeakRef<Button>)>,
) -> FlowBox {
    let flow = FlowBox::new();
    flow.add_css_class("stage-flow");
    flow.set_selection_mode(SelectionMode::None);
    flow.set_homogeneous(false);
    flow.set_row_spacing(3);
    flow.set_column_spacing(3);
    flow.set_min_children_per_line(1);
    flow.set_max_children_per_line(6);

    for &r in rules {
        let is_on = selected.contains(r.id);
        let is_drop = dropped.contains(r.id);
        let chip_lbl = format_chip_label(r, is_on);
        let btn = Button::with_label(&chip_lbl);
        btn.add_css_class("maps-chip");
        btn.add_css_class(if is_brick_group { "brick" } else { "juice" });
        if is_on {
            btn.add_css_class("active");
        }
        if is_drop {
            btn.add_css_class("dropped");
        }
        btn.set_valign(Align::Center);
        {
            let st_c = Rc::clone(state);
            tips.attach_dynamic(&btn, move || {
                let st = st_c.try_borrow().ok()?;
                let cur_on = st.is_selected(r.id);
                let cur_drop = cur_on && st.compile_active().dropped_ids.contains(&r.id);
                Some(explain_maps_regex_chip(r, cur_on, cur_drop))
            });
        }

        let ui_c = ui.clone();
        let rule_id = r.id;
        btn.connect_clicked(move |_| ui_c.toggle_maps_regex_rule(rule_id));
        out_btns.push((r, btn.downgrade()));
        flow.insert(&btn, -1);
        if let Some(fc) = btn.parent() {
            fc.set_focusable(false);
        }
    }
    flow
}

struct RegexCardHandles {
    count_l: Label,
    budget_bar: ProgressBar,
    preview_lbl: Label,
    copy_btn: Button,
    clear_btn: Button,
    status_l: Label,
}

struct RegexColumnParts {
    column: GtkBox,
    chip_btns: Vec<(&'static RegexRule, glib::WeakRef<Button>)>,
    incl_count_lbl: Option<glib::WeakRef<Label>>,
    card: RegexCardHandles,
}

struct SessionKpiHandles {
    mhr: (glib::WeakRef<Label>, glib::WeakRef<Label>),
    avg: (glib::WeakRef<Label>, glib::WeakRef<Label>),
    dhr: (glib::WeakRef<Label>, glib::WeakRef<Label>),
    rip: (glib::WeakRef<Label>, glib::WeakRef<Label>),
}

fn build_maps_zone_pill(
    state: &Rc<RefCell<MapsDrawerUiState>>,
    sess: &MapSessionSnapshot,
    tips: &TooltipManager,
) -> Label {
    let zone_pill = Label::new(Some(&format_zone_pill_text(sess)));
    zone_pill.add_css_class("maps-zone-pill");
    if sess.in_map {
        zone_pill.add_css_class("in-map");
    }
    zone_pill.set_valign(Align::Center);
    zone_pill.set_ellipsize(EllipsizeMode::End);
    zone_pill.set_max_width_chars(28);
    let st_c = Rc::clone(state);
    tips.attach_dynamic(&zone_pill, move || {
        let in_map = st_c.try_borrow().ok()?.session.in_map;
        Some(
            RichTooltip::new(
                if in_map {
                    "Active Map Run"
                } else {
                    "Current Zone"
                },
                "waystone",
                if in_map {
                    "Tracking your active [[map_session|map run]] live from Client.txt."
                } else {
                    "Waiting in Hideout or Town for your next [[waystone|Waystone]] map."
                },
            )
            .section(
                "Timer Rules",
                if in_map {
                    "✓ Quick hideout dumps under **90s** pause and resume this same map.\n• Clear time and deaths log automatically when you finish."
                } else {
                    "• Enter any Waystone map in PoE 2 to start the clear timer automatically.\n◈ Press Ctrl+C on drops worth **1+ Ex** to log session loot."
                },
            )
            .keywords(&["map_session", "waystone"]),
        )
    });
    zone_pill
}

fn build_maps_topbar(
    state: &Rc<RefCell<MapsDrawerUiState>>,
    sess: &MapSessionSnapshot,
    ui: &OverlayUi,
    tips: &TooltipManager,
) -> (GtkBox, Label) {
    let top_bar = GtkBox::new(Orientation::Horizontal, 6);
    top_bar.add_css_class("drawer-topbar");

    let title_l = Label::new(Some("MAPS & SESSION"));
    title_l.add_css_class("drawer-title");
    title_l.set_xalign(0.0);
    title_l.set_valign(Align::Center);
    tips.attach(
        &title_l,
        RichTooltip::new(
            "Maps & Session Suite",
            "waystone",
            "Build 250-char [[stash_regex|Stash & Vendor Regexes]] and track live [[map_session|Map Pace & Div/hr]].",
        )
        .section(
            "Included Tools",
            "• Left: Click-only regex builder for [[waystone|Waystones]], [[precursor_tablet|Tablets]], [[sekhema_relic|Relics]], and Vendors.\n◈ Right: Live clear timers, Div/hr loot log, and Tablet/Relic scanner.",
        )
        .keywords(&["stash_regex", "map_session", "precursor_tablet", "sekhema_relic"]),
    );
    top_bar.append(&title_l);

    let sp = GtkBox::new(Orientation::Horizontal, 0);
    sp.set_hexpand(true);
    top_bar.append(&sp);

    let zone_pill = build_maps_zone_pill(state, sess, tips);
    top_bar.append(&zone_pill);

    let reset_sess_btn = Button::with_label("Reset Session");
    reset_sess_btn.add_css_class("drawer-act-btn");
    reset_sess_btn.set_valign(Align::Center);
    tips.attach(
        &reset_sess_btn,
        RichTooltip::new(
            "Reset Map Session",
            "control",
            "Start a fresh [[map_session|farming session]] with zeroed timers, maps, and loot.",
        )
        .section(
            "What Resets",
            "• Clears completed maps, clear times, deaths, and Ctrl+C drops.\n✓ Keeps all your Stash Regex chips and build settings intact.",
        )
        .keywords(&["map_session"]),
    );
    {
        let ui_c = ui.clone();
        reset_sess_btn.connect_clicked(move |_| ui_c.reset_map_session());
    }
    top_bar.append(&reset_sess_btn);

    let close_btn = Button::with_label("⤡ Close");
    close_btn.add_css_class("drawer-collapse-btn");
    close_btn.set_valign(Align::Center);
    tips.attach(
        &close_btn,
        RichTooltip::new(
            "Close Maps Drawer",
            "control",
            "Collapse the Maps & Session drawer back to compact overlay width.",
        )
        .section(
            "In Practice",
            "✓ Your [[map_session|session timer]] and [[stash_regex|regex chips]] keep running in the background.",
        )
        .keywords(&["map_session", "stash_regex"]),
    );
    {
        let ui_c = ui.clone();
        close_btn.connect_clicked(move |_| ui_c.toggle_maps_drawer());
    }
    top_bar.append(&close_btn);

    (top_bar, zone_pill)
}

fn build_reset_to_build_button(ui: &OverlayUi, tips: &TooltipManager) -> Button {
    let rb = Button::with_label("Reset to Build");
    rb.add_css_class("drawer-act-btn");
    rb.set_valign(Align::Center);
    tips.attach(
        &rb,
        RichTooltip::new(
            "Reset Chips to Active Build",
            "control",
            "Rebuild this mode's [[stash_regex|search chips]] from your active PoB 2 character.",
        )
        .section(
            "Auto-Detected Rules",
            "🛡 Reads your PoB 2 defenses, [[waystone|Waystone]] danger list, and build archetype.\n✓ Replaces manual edits in this tab only.",
        )
        .keywords(&["stash_regex", "waystone"]),
    );
    let ui_c = ui.clone();
    rb.connect_clicked(move |_| ui_c.reset_maps_regex_to_build());
    rb
}

fn build_regex_action_row(
    compiled: &CompiledRegex,
    has_selected: bool,
    compiled_regex_ref: &Rc<RefCell<String>>,
    copy_reset_timer: &Rc<RefCell<Option<glib::SourceId>>>,
    ui: &OverlayUi,
    tips: &TooltipManager,
) -> (GtkBox, Button, Button, Label) {
    let act_row = GtkBox::new(Orientation::Horizontal, 6);
    let copy_btn = Button::with_label("Copy Regex");
    copy_btn.add_css_class("maps-copy-btn");
    copy_btn.set_valign(Align::Center);
    copy_btn.set_sensitive(!compiled.regex.is_empty());
    tips.attach(
        &copy_btn,
        RichTooltip::new(
            "Copy Regex to Clipboard",
            "control",
            "Copy this [[stash_regex|compiled search query]] straight to your clipboard.",
        )
        .section(
            "In PoE 2",
            "• Open any Stash Tab or Town Vendor window.\n✓ Press **Ctrl+F** then **Ctrl+V** to highlight matches instantly.",
        )
        .keywords(&["stash_regex"]),
    );
    {
        let ui_c = ui.clone();
        let regex_ref = Rc::clone(compiled_regex_ref);
        let timer_ref = Rc::clone(copy_reset_timer);
        copy_btn.connect_clicked(move |btn| {
            let regex_now = regex_ref.borrow().clone();
            if regex_now.is_empty() {
                return;
            }
            ui_c.copy_regex_text(regex_now);
            btn.add_css_class("copied");
            btn.set_label("✓ Copied!");
            if let Some(prev_id) = timer_ref.borrow_mut().take() {
                prev_id.remove();
            }
            let btn_w = btn.downgrade();
            let timer_cb = Rc::clone(&timer_ref);
            let id = glib::timeout_add_local_once(Duration::from_millis(1500), move || {
                *timer_cb.borrow_mut() = None;
                if let Some(b) = btn_w.upgrade() {
                    b.remove_css_class("copied");
                    b.set_label("Copy Regex");
                }
            });
            *timer_ref.borrow_mut() = Some(id);
        });
    }
    act_row.append(&copy_btn);

    let clear_btn = Button::with_label("Clear");
    clear_btn.add_css_class("drawer-act-btn");
    clear_btn.set_valign(Align::Center);
    clear_btn.set_sensitive(!compiled.regex.is_empty() || has_selected);
    tips.attach(
        &clear_btn,
        RichTooltip::new(
            "Clear Active Mode Chips",
            "control",
            "Uncheck every [[stash_regex|regex chip]] in this tab to start blank.",
        )
        .section(
            "Scope",
            "• Clears only the active mode tab (Waystones, Tablets, Relics, or Vendors).\n✓ Click **Reset to Build** anytime to restore your build defaults.",
        )
        .keywords(&["stash_regex"]),
    );
    {
        let ui_c = ui.clone();
        clear_btn.connect_clicked(move |_| ui_c.clear_maps_regex_mode());
    }
    act_row.append(&clear_btn);

    let act_sp = GtkBox::new(Orientation::Horizontal, 0);
    act_sp.set_hexpand(true);
    act_row.append(&act_sp);

    let (status_txt, status_cls) = regex_status_parts(compiled);
    let status_l = Label::new(Some(&status_txt));
    status_l.add_css_class(status_cls);
    status_l.set_valign(Align::Center);
    status_l.set_xalign(1.0);
    act_row.append(&status_l);

    (act_row, copy_btn, clear_btn, status_l)
}

fn build_regex_budget_header(
    compiled: &CompiledRegex,
    state: &Rc<RefCell<MapsDrawerUiState>>,
    tips: &TooltipManager,
) -> (GtkBox, Label, ProgressBar) {
    let rhdr = GtkBox::new(Orientation::Horizontal, 6);
    let rtitle = Label::new(Some("POE 2 SEARCH REGEX"));
    rtitle.add_css_class("section-header");
    rtitle.set_margin_top(0);
    rtitle.set_xalign(0.0);
    rtitle.set_hexpand(true);
    rtitle.set_valign(Align::Center);
    rhdr.append(&rtitle);

    let total_dropped = compiled.dropped_ids.len() + compiled.dropped_custom_count;
    let is_over = compiled.byte_len > MAX_POE2_REGEX_LEN || total_dropped > 0;
    let is_warn = !is_over && compiled.byte_len >= 210;

    let count_l = Label::new(Some(&format!(
        "{} / {} ch",
        compiled.byte_len, compiled.max_len
    )));
    count_l.add_css_class("maps-char-count");
    if is_over {
        count_l.add_css_class("over");
    } else if is_warn {
        count_l.add_css_class("warn");
    }
    count_l.set_valign(Align::Center);
    {
        let st_c = Rc::clone(state);
        tips.attach_dynamic(&count_l, move || {
            let comp = st_c.try_borrow().ok()?.compile_active();
            Some(explain_maps_regex_budget(
                comp.byte_len,
                comp.max_len,
                comp.dropped_ids.len() + comp.dropped_custom_count,
            ))
        });
    }
    rhdr.append(&count_l);

    let bar = ProgressBar::new();
    bar.add_css_class("maps-budget-bar");
    if is_over {
        bar.add_css_class("over");
    } else if is_warn {
        bar.add_css_class("warn");
    }
    bar.set_show_text(false);
    let frac = if compiled.max_len > 0 {
        (compiled.byte_len as f64 / compiled.max_len as f64).clamp(0.0, 1.0)
    } else {
        0.0
    };
    bar.set_fraction(frac);
    {
        let st_c = Rc::clone(state);
        tips.attach_dynamic(&bar, move || {
            let comp = st_c.try_borrow().ok()?.compile_active();
            Some(explain_maps_regex_budget(
                comp.byte_len,
                comp.max_len,
                comp.dropped_ids.len() + comp.dropped_custom_count,
            ))
        });
    }
    (rhdr, count_l, bar)
}

fn build_regex_preview_card(
    compiled: &CompiledRegex,
    has_selected: bool,
    compiled_regex_ref: &Rc<RefCell<String>>,
    copy_reset_timer: &Rc<RefCell<Option<glib::SourceId>>>,
    state: &Rc<RefCell<MapsDrawerUiState>>,
    ui: &OverlayUi,
    tips: &TooltipManager,
) -> (GtkBox, RegexCardHandles) {
    let regex_card = GtkBox::new(Orientation::Vertical, 4);
    regex_card.add_css_class("drawer-card");
    regex_card.add_css_class("gold");

    let (rhdr, count_l, bar) = build_regex_budget_header(compiled, state, tips);
    regex_card.append(&rhdr);
    regex_card.append(&bar);

    let preview_box = GtkBox::new(Orientation::Vertical, 0);
    preview_box.add_css_class("maps-regex-box");
    let preview_lbl = if compiled.regex.is_empty() {
        let l = Label::new(Some("Select chips above to build a PoE 2 stash search…"));
        l.add_css_class("maps-regex-placeholder");
        l
    } else {
        let l = Label::new(Some(&format_display_regex(&compiled.regex)));
        l.add_css_class("maps-regex-text");
        l
    };
    preview_lbl.set_xalign(0.0);
    preview_lbl.set_wrap(true);
    preview_lbl.set_wrap_mode(WrapMode::WordChar);
    preview_lbl.set_selectable(false);
    preview_lbl.set_max_width_chars(46);
    preview_box.append(&preview_lbl);
    {
        let st_c = Rc::clone(state);
        tips.attach_dynamic(&preview_box, move || {
            let comp = st_c.try_borrow().ok()?.compile_active();
            Some(
                RichTooltip::new("Compiled PoE 2 Search Query", "waystone", &comp.plain_summary)
                    .badge(format!("{} / {} ch", comp.byte_len, comp.max_len))
                    .section(
                        "How to Use",
                        "✓ Click **Copy Regex** below, then press **Ctrl+F** and **Ctrl+V** in your Stash or Vendor.\n• Exclusions (!) dim bricks; includes highlight matching items in your [[stash_regex|search box]].",
                    )
                    .keywords(&["stash_regex"]),
            )
        });
    }
    regex_card.append(&preview_box);

    let (act_row, copy_btn, clear_btn, status_l) = build_regex_action_row(
        compiled,
        has_selected,
        compiled_regex_ref,
        copy_reset_timer,
        ui,
        tips,
    );
    regex_card.append(&act_row);

    let handles = RegexCardHandles {
        count_l,
        budget_bar: bar,
        preview_lbl,
        copy_btn,
        clear_btn,
        status_l,
    };
    (regex_card, handles)
}

struct RegexChipHandles {
    chip_btns: Vec<(&'static RegexRule, glib::WeakRef<Button>)>,
    incl_count_lbl: Option<glib::WeakRef<Label>>,
}

fn append_regex_chip_sections(
    left: &GtkBox,
    snap_state: &MapsDrawerUiState,
    selected_set: &HashSet<String>,
    dropped_set: &HashSet<&'static str>,
    state: &Rc<RefCell<MapsDrawerUiState>>,
    ui: &OverlayUi,
    tips: &TooltipManager,
) -> RegexChipHandles {
    let active_mode = snap_state.mode;
    let mode_rules = rules_for_mode(active_mode);
    let excl_rules: Vec<&'static RegexRule> = mode_rules
        .iter()
        .copied()
        .filter(|r| {
            r.exclude || matches!(r.category, RegexCategory::Brick | RegexCategory::Caution)
        })
        .collect();
    let incl_rules: Vec<&'static RegexRule> = mode_rules
        .iter()
        .copied()
        .filter(|r| {
            !r.exclude && !matches!(r.category, RegexCategory::Brick | RegexCategory::Caution)
        })
        .collect();

    let mut chip_btns: Vec<(&'static RegexRule, glib::WeakRef<Button>)> =
        Vec::with_capacity(mode_rules.len());

    if !excl_rules.is_empty() {
        let ehdr = GtkBox::new(Orientation::Horizontal, 6);
        ehdr.set_margin_top(3);
        let elbl = Label::new(Some(if active_mode == RegexMode::Waystones {
            "AVOID · PERSONAL BRICKS"
        } else {
            "AVOID · EXCLUSIONS"
        }));
        elbl.add_css_class("section-header");
        elbl.set_margin_top(0);
        elbl.set_xalign(0.0);
        elbl.set_hexpand(true);
        elbl.set_valign(Align::Center);
        ehdr.append(&elbl);
        ehdr.append(&build_reset_to_build_button(ui, tips));
        left.append(&ehdr);

        let brick_flow = build_chip_flow(
            &excl_rules,
            true,
            selected_set,
            dropped_set,
            state,
            ui,
            tips,
            &mut chip_btns,
        );
        left.append(&brick_flow);
    }

    let mut incl_count_lbl = None;
    if !incl_rules.is_empty() {
        let active_incl = incl_rules
            .iter()
            .filter(|r| snap_state.is_selected(r.id))
            .count();
        let ihdr = GtkBox::new(Orientation::Horizontal, 6);
        ihdr.set_margin_top(4);
        let ilbl = Label::new(Some(if active_mode == RegexMode::VendorGear {
            "HIGHLIGHT · VENDOR & DUMP TARGETS"
        } else {
            "INCLUDE · JUICE & TARGETS"
        }));
        ilbl.add_css_class("section-header");
        ilbl.set_margin_top(0);
        ilbl.set_xalign(0.0);
        ilbl.set_hexpand(true);
        ilbl.set_valign(Align::Center);
        ihdr.append(&ilbl);

        let cnt_l = Label::new(Some(&format!("{active_incl} active")));
        cnt_l.add_css_class("subtitle");
        cnt_l.set_valign(Align::Center);
        incl_count_lbl = Some(cnt_l.downgrade());
        ihdr.append(&cnt_l);

        if excl_rules.is_empty() {
            ihdr.append(&build_reset_to_build_button(ui, tips));
        }
        left.append(&ihdr);

        let juice_flow = build_chip_flow(
            &incl_rules,
            false,
            selected_set,
            dropped_set,
            state,
            ui,
            tips,
            &mut chip_btns,
        );
        left.append(&juice_flow);
    }

    RegexChipHandles {
        chip_btns,
        incl_count_lbl,
    }
}

fn build_regex_builder_column(
    snap_state: &MapsDrawerUiState,
    compiled: &CompiledRegex,
    compiled_regex_ref: &Rc<RefCell<String>>,
    copy_reset_timer: &Rc<RefCell<Option<glib::SourceId>>>,
    state: &Rc<RefCell<MapsDrawerUiState>>,
    ui: &OverlayUi,
    tips: &TooltipManager,
) -> RegexColumnParts {
    let active_mode = snap_state.mode;
    let empty_set = HashSet::new();
    let selected_set = snap_state
        .selected_ids
        .get(&active_mode)
        .unwrap_or(&empty_set);
    let dropped_set: HashSet<&'static str> = compiled.dropped_ids.iter().copied().collect();

    let left = GtkBox::new(Orientation::Vertical, 5);

    let mode_row = GtkBox::new(Orientation::Horizontal, 4);
    for &m in RegexMode::ALL {
        let btn = Button::with_label(short_mode_pill_label(m));
        btn.add_css_class("drawer-subtab");
        if m == active_mode {
            btn.add_css_class("active");
        }
        btn.set_valign(Align::Center);
        tips.attach(&btn, explain_maps_regex_mode(m));
        let ui_c = ui.clone();
        btn.connect_clicked(move |_| ui_c.set_maps_regex_mode(m));
        mode_row.append(&btn);
    }
    left.append(&mode_row);

    let chips = append_regex_chip_sections(
        &left,
        snap_state,
        selected_set,
        &dropped_set,
        state,
        ui,
        tips,
    );

    let (regex_card, card) = build_regex_preview_card(
        compiled,
        !selected_set.is_empty(),
        compiled_regex_ref,
        copy_reset_timer,
        state,
        ui,
        tips,
    );
    left.append(&regex_card);

    RegexColumnParts {
        column: left,
        chip_btns: chips.chip_btns,
        incl_count_lbl: chips.incl_count_lbl,
        card,
    }
}

fn build_session_kpi_strip(
    state: &Rc<RefCell<MapsDrawerUiState>>,
    sess: &MapSessionSnapshot,
    div_rate: f64,
    tips: &TooltipManager,
) -> (GtkBox, SessionKpiHandles) {
    let kpi_strip = GtkBox::new(Orientation::Horizontal, 0);
    kpi_strip.add_css_class("drawer-kpi-strip");
    kpi_strip.set_homogeneous(true);

    let attach_kpi_tip = |widget: &GtkBox, key: &'static str| {
        let st_c = Rc::clone(state);
        tips.attach_dynamic(widget, move || {
            Some(explain_maps_session_kpi(
                key,
                &st_c.try_borrow().ok()?.session,
            ))
        });
    };

    let mhr_val = if sess.maps_per_hour > 0.05 {
        format!("{:.1}", sess.maps_per_hour)
    } else {
        "—".to_string()
    };
    let (mhr_k, mhr_v, mhr_s) = make_maps_kpi(
        "MAPS/HR",
        &mhr_val,
        &format!("{} done", sess.maps_completed),
        if sess.maps_per_hour >= 10.0 {
            "pos"
        } else {
            ""
        },
        true,
    );
    attach_kpi_tip(&mhr_k, "MAPS/HR");
    kpi_strip.append(&mhr_k);

    let avg_val = if sess.avg_map_secs >= 1.0 {
        fmt_mm_ss(sess.avg_map_secs.round() as u64)
    } else {
        "—".to_string()
    };
    let (avg_k, avg_v, avg_s) = make_maps_kpi(
        "AVG TIME",
        &avg_val,
        &format!("HO {:.0}%", sess.hideout_pct.clamp(0.0, 100.0)),
        "",
        false,
    );
    attach_kpi_tip(&avg_k, "AVG TIME");
    kpi_strip.append(&avg_k);

    let dhr_val = format_pace_rate(sess.div_per_hour, sess.ex_per_hour);
    let dhr_sub = if sess.gross_ex > 0.05 {
        format!("total {}", format_price_ex(sess.gross_ex, div_rate))
    } else {
        "0 drops".to_string()
    };
    let (dhr_k, dhr_v, dhr_s) = make_maps_kpi(
        "DIV/HR",
        &dhr_val,
        &dhr_sub,
        if sess.div_per_hour >= 1.0 { "pos" } else { "" },
        false,
    );
    attach_kpi_tip(&dhr_k, "DIV/HR");
    kpi_strip.append(&dhr_k);

    let (rip_k, rip_v, rip_s) = make_maps_kpi(
        "DEATHS",
        &format!("{}", sess.deaths),
        if sess.deaths == 0 {
            "deathless"
        } else {
            "total"
        },
        if sess.deaths == 0 { "pos" } else { "neg" },
        false,
    );
    attach_kpi_tip(&rip_k, "DEATHS");
    kpi_strip.append(&rip_k);

    let handles = SessionKpiHandles {
        mhr: (mhr_v.downgrade(), mhr_s.downgrade()),
        avg: (avg_v.downgrade(), avg_s.downgrade()),
        dhr: (dhr_v.downgrade(), dhr_s.downgrade()),
        rip: (rip_v.downgrade(), rip_s.downgrade()),
    };
    (kpi_strip, handles)
}

/// Renders the native in-HUD `Maps & Session` header drawer (`~840px`, `KeyboardMode::None`)
/// and returns weak handles for fast in-place updates on chip clicks and 5s session ticks.
pub(crate) fn build_maps_drawer(
    body: &GtkBox,
    state: Rc<RefCell<MapsDrawerUiState>>,
    ui: OverlayUi,
    tips: &TooltipManager,
    scroll_max_h: i32,
) -> MapsDrawerHandles {
    let snap_state = state.borrow().clone();
    let compiled = snap_state.compile_active();
    let compiled_regex_ref = Rc::new(RefCell::new(compiled.regex.clone()));
    let copy_reset_timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
    let div_rate = effective_div_rate(snap_state.session.divine_exalt_rate);

    let (top_bar, zone_pill) = build_maps_topbar(&state, &snap_state.session, &ui, tips);
    body.append(&top_bar);
    body.append(&rule());

    let cols = GtkBox::new(Orientation::Horizontal, 12);
    cols.add_css_class("drawer-cols");
    cols.set_homogeneous(true);

    let left_parts = build_regex_builder_column(
        &snap_state,
        &compiled,
        &compiled_regex_ref,
        &copy_reset_timer,
        &state,
        &ui,
        tips,
    );

    let right = GtkBox::new(Orientation::Vertical, 5);
    right.add_css_class("drawer-col-right");

    let scanner_slot = GtkBox::new(Orientation::Vertical, 0);
    if let Some(ref tr) = snap_state.last_tablet_relic {
        build_tablet_relic_scanner_card(&scanner_slot, tr, div_rate, tips);
    } else {
        scanner_slot.set_visible(false);
    }
    right.append(&scanner_slot);

    let (kpi_strip, kpis) = build_session_kpi_strip(&state, &snap_state.session, div_rate, tips);
    right.append(&kpi_strip);

    let session_lists_box = GtkBox::new(Orientation::Vertical, 5);
    let live_dur_lbl = populate_session_lists(&session_lists_box, &snap_state, div_rate, tips);
    right.append(&session_lists_box);

    cols.append(&left_parts.column);
    cols.append(&right);
    wrap_scroll_scaled(body, &cols, (scroll_max_h - 48).max(200));

    MapsDrawerHandles {
        mode: snap_state.mode,
        compiled_regex: compiled_regex_ref,
        copy_reset_timer,
        zone_pill: zone_pill.downgrade(),
        chip_btns: left_parts.chip_btns,
        incl_count_lbl: left_parts.incl_count_lbl,
        count_l: left_parts.card.count_l.downgrade(),
        budget_bar: left_parts.card.budget_bar.downgrade(),
        preview_lbl: left_parts.card.preview_lbl.downgrade(),
        copy_btn: left_parts.card.copy_btn.downgrade(),
        clear_btn: left_parts.card.clear_btn.downgrade(),
        status_l: left_parts.card.status_l.downgrade(),
        scanner_slot: scanner_slot.downgrade(),
        kpi_mhr: kpis.mhr,
        kpi_avg: kpis.avg,
        kpi_dhr: kpis.dhr,
        kpi_rip: kpis.rip,
        session_lists_box: session_lists_box.downgrade(),
        live_dur_lbl,
        last_session_sig: SessionListsSig::from_state(&snap_state),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_drawer_state_auto_seeds_toggles_clears_and_resets_to_build() {
        let mut st = MapsDrawerUiState::default();
        assert!(!st.open);
        assert_eq!(st.mode, RegexMode::Waystones);

        // Apply CI / ES build context -> auto-seeds ES & Burning Ground bricks
        let mut bs = HashMap::new();
        bs.insert("Life".to_string(), 1.0);
        bs.insert("EnergyShield".to_string(), 6200.0);
        let ctx = BuildRegexContext::from_build_state(&bs, 92, None, &["temporal".to_string()]);
        st.apply_build_context(ctx);
        assert!(st.is_selected("ws_less_es"));
        assert!(st.is_selected("ws_burning_ground"));
        let compiled = st.compile_active();
        assert!(compiled.byte_len <= MAX_POE2_REGEX_LEN);
        assert!(!compiled.regex.is_empty());

        // User clears Waystones -> 0 / 250 ch
        st.clear_mode();
        let empty = st.compile_active();
        assert_eq!(empty.byte_len, 0);
        assert!(empty.regex.is_empty());

        // Re-applying build context respects user customization until explicit Reset to Build
        let ctx2 = BuildRegexContext::from_build_state(&bs, 93, None, &[]);
        st.apply_build_context(ctx2);
        assert!(st.compile_active().regex.is_empty());

        // Reset to Build restores auto-seeded bricks
        st.reset_mode_to_build();
        assert!(st.is_selected("ws_less_es"));
        assert!(!st.compile_active().regex.is_empty());

        // Switching mode & toggling a chip works independently
        st.set_mode(RegexMode::PrecursorTablets);
        assert!(st.is_selected("tab_quant"));
        st.toggle_rule("tab_quant");
        assert!(!st.is_selected("tab_quant"));
        st.toggle_rule("tab_quant");
        assert!(st.is_selected("tab_quant"));
    }

    #[test]
    fn duration_and_pace_formatting_handle_edge_cases() {
        assert_eq!(fmt_mm_ss(0), "00:00");
        assert_eq!(fmt_mm_ss(134), "02:14");
        assert_eq!(fmt_mm_ss(3665), "1:01:05");

        assert_eq!(format_pace_rate(0.0, 0.0), "—");
        assert_eq!(format_pace_rate(f64::NAN, f64::NAN), "—");
        assert_eq!(format_pace_rate(0.45, 45.0), "45 Ex");
        assert_eq!(format_pace_rate(2.34, 234.0), "2.3 Div");
    }

    #[test]
    fn maps_drawer_collapse_toggles_open_cleanly() {
        let mut st = MapsDrawerUiState::default();
        assert!(!st.collapse());
        st.open = true;
        assert!(st.collapse());
        assert!(!st.open);
        assert!(!st.collapse());
    }

    #[test]
    fn display_regex_inserts_zero_width_break_after_pipe_only() {
        let raw = r#"!"[do] crit|less armour|reflect""#;
        let disp = format_display_regex(raw);
        assert_eq!(disp, "!\"[do] crit|\u{200B}less armour|\u{200B}reflect\"");
        assert_eq!(disp.replace('\u{200B}', ""), raw);
    }

    #[test]
    fn session_lists_sig_tracks_div_rate_and_status_counts_dropped_custom() {
        let mut st = MapsDrawerUiState::default();
        st.session.divine_exalt_rate = 100.0;
        let sig1 = SessionListsSig::from_state(&st);
        st.session.divine_exalt_rate = 125.0;
        let sig2 = SessionListsSig::from_state(&st);
        assert_ne!(sig1, sig2);
        assert_ne!(sig1.div_rate_bits, sig2.div_rate_bits);

        let compiled = compile_regex(&RegexCompileRequest {
            mode: RegexMode::Waystones,
            selected_ids: Vec::new(),
            extra_excludes: vec![
                "very long custom exclusion number one".into(),
                "very long custom exclusion number two".into(),
            ],
            max_len: 45,
            ..Default::default()
        });
        assert_eq!(compiled.dropped_custom_count, 1);
        let (txt, cls) = regex_status_parts(&compiled);
        assert_eq!(cls, "diff-warn");
        assert!(txt.contains("1"));
    }
}
