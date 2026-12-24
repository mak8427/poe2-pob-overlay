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
    RegexCompileRequest, RegexMode, RegexRule, TabletRelicKind, TabletRelicReport, compile_regex,
    default_selection_for_build, rules_for_mode,
};
use crate::ui::OverlayUi;
use crate::ui::format::{format_price_ex, make_kpi, rule, wrap_scroll_scaled};
use crate::ui::tooltip::TooltipManager;
use crate::ui::tooltip_content::{
    RichTooltip, explain_maps_regex_budget, explain_maps_regex_chip, explain_maps_regex_mode,
    explain_maps_session_kpi, explain_tablet_relic_mod, explain_tablet_relic_report,
};
use gtk4::glib;
use gtk4::pango::{EllipsizeMode, WrapMode};
use gtk4::prelude::*;
use gtk4::{
    Align, Box as GtkBox, Button, FlowBox, Label, Orientation, ProgressBar, SelectionMode,
};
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

fn tier_badge_class(tier: &str) -> &'static str {
    match tier.trim().to_ascii_uppercase().as_str() {
        "S" => "tier-s",
        "A" => "tier-a",
        "B" => "tier-b",
        _ => "tier-c",
    }
}

fn verdict_badge_parts(verdict: &str) -> (String, &'static str) {
    let v = verdict.trim();
    if v.contains("JUICE") {
        ("★ JUICE".to_string(), "juice")
    } else if v.contains("SELL") {
        ("SELLABLE".to_string(), "sellable")
    } else if v.contains("REFORGE") {
        ("REFORGE 3:1".to_string(), "reforge")
    } else if !v.is_empty() {
        (v.to_string(), "solid")
    } else {
        ("SOLID".to_string(), "solid")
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

    // Header row: Mechanic/Shape + Tier badge + Verdict badge
    let top = GtkBox::new(Orientation::Horizontal, 5);
    let kind_hdr = match rep.kind {
        TabletRelicKind::PrecursorTablet => {
            if let Some(maps) = rep.maps_in_range {
                format!("{} TABLET · {maps} MAPS", rep.mechanic.label().to_uppercase())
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
    tier_l.add_css_class(tier_badge_class(&rep.tier));
    tier_l.set_valign(Align::Center);
    top.append(&tier_l);

    let (v_txt, v_cls) = verdict_badge_parts(&rep.verdict);
    let verdict_l = Label::new(Some(&v_txt));
    verdict_l.add_css_class("scanner-verdict-badge");
    verdict_l.add_css_class(v_cls);
    verdict_l.set_valign(Align::Center);
    top.append(&verdict_l);
    card.append(&top);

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
        card.append(&name_l);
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
        card.append(&syn_l);
    }

    // Up to 3 scored mods
    for m in rep.mods.iter().take(3) {
        let row = GtkBox::new(Orientation::Horizontal, 6);
        row.add_css_class("drawer-row");

        let m_tier = Label::new(Some(&m.tier));
        m_tier.add_css_class("scanner-tier-badge");
        m_tier.add_css_class(tier_badge_class(&m.tier));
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

    let rep_owned = rep.clone();
    tips.attach_dynamic(&card, move || {
        Some(explain_tablet_relic_report(&rep_owned, div_rate))
    });
    container.append(&card);
}

fn build_chip_flow(
    rules: &[&'static RegexRule],
    is_brick_group: bool,
    selected: &HashSet<String>,
    dropped: &HashSet<&'static str>,
    ui: &OverlayUi,
    tips: &TooltipManager,
) -> FlowBox {
    let flow = FlowBox::new();
    flow.add_css_class("stage-flow");
    flow.set_selection_mode(SelectionMode::None);
    flow.set_homogeneous(false);
    flow.set_row_spacing(4);
    flow.set_column_spacing(4);
    flow.set_min_children_per_line(1);
    flow.set_max_children_per_line(6);

    for &r in rules {
        let is_on = selected.contains(r.id);
        let is_drop = dropped.contains(r.id);
        let chip_lbl = if is_on && r.exclude {
            format!("✕ {}", r.label)
        } else if is_on {
            format!("✓ {}", r.label)
        } else {
            r.label.to_string()
        };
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
        tips.attach(&btn, explain_maps_regex_chip(r, is_on, is_drop));

        let ui_c = ui.clone();
        let rule_id = r.id;
        btn.connect_clicked(move |_| ui_c.toggle_maps_regex_rule(rule_id));
        flow.insert(&btn, -1);
        if let Some(fc) = btn.parent() {
            fc.set_focusable(false);
        }
    }
    flow
}

/// Renders the native in-HUD `Maps & Session` header drawer (`~840px`, `KeyboardMode::None`).
pub(crate) fn build_maps_drawer(
    body: &GtkBox,
    state: Rc<RefCell<MapsDrawerUiState>>,
    ui: OverlayUi,
    tips: &TooltipManager,
    scroll_max_h: i32,
) {
    let snap_state = state.borrow().clone();
    let compiled = snap_state.compile_active();
    let active_mode = snap_state.mode;
    let empty_set = HashSet::new();
    let selected_set = snap_state.selected_ids.get(&active_mode).unwrap_or(&empty_set);
    let dropped_set: HashSet<&'static str> = compiled.dropped_ids.iter().copied().collect();
    let sess = &snap_state.session;
    let div_rate = if sess.divine_exalt_rate.is_finite() && sess.divine_exalt_rate > 1.0 {
        sess.divine_exalt_rate
    } else {
        100.0
    };

    // ── 1. Unified Top Bar (.drawer-topbar + rule()) ──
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
            "Build-aware 250-char [[stash_regex|Stash & Vendor Regex]] builder paired with live [[map_session|Client.txt Pace & Div/hr]] tracking.",
        )
        .keywords(&["stash_regex", "map_session", "precursor_tablet", "sekhema_relic"]),
    );
    top_bar.append(&title_l);

    let sp = GtkBox::new(Orientation::Horizontal, 0);
    sp.set_hexpand(true);
    top_bar.append(&sp);

    // Live Zone Pill
    let zone_txt = if sess.in_map {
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
    };
    let zone_pill = Label::new(Some(&zone_txt));
    zone_pill.add_css_class("maps-zone-pill");
    if sess.in_map {
        zone_pill.add_css_class("in-map");
    }
    zone_pill.set_valign(Align::Center);
    zone_pill.set_ellipsize(EllipsizeMode::End);
    zone_pill.set_max_width_chars(28);
    tips.attach(
        &zone_pill,
        RichTooltip::new(
            if sess.in_map {
                "Active Map Run"
            } else {
                "Current Zone"
            },
            "waystone",
            if sess.in_map {
                "Timing your current map run from Client.txt. Returning to Hideout for under 90s to dump loot pauses and resumes the same map."
            } else {
                "Idle in Hideout or Town. Enter any Waystone map in PoE 2 to start the live clear timer automatically."
            },
        )
        .keywords(&["map_session"]),
    );
    top_bar.append(&zone_pill);

    let reset_sess_btn = Button::with_label("Reset Session");
    reset_sess_btn.add_css_class("drawer-act-btn");
    reset_sess_btn.set_valign(Align::Center);
    tips.attach(
        &reset_sess_btn,
        RichTooltip::new(
            "Reset Map Session",
            "control",
            "Clears completed maps, timers, deaths, and logged drops for a fresh farming session without changing your regex filters.",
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
            "Collapses the Maps & Session drawer back to the compact item overlay.",
        ),
    );
    {
        let ui_c = ui.clone();
        close_btn.connect_clicked(move |_| ui_c.toggle_maps_drawer());
    }
    top_bar.append(&close_btn);

    body.append(&top_bar);
    body.append(&rule());

    // ── 2. 2-Column Layout (.drawer-cols, spacing: 12, homogeneous: true) ──
    let cols = GtkBox::new(Orientation::Horizontal, 12);
    cols.add_css_class("drawer-cols");
    cols.set_homogeneous(true);

    // ═══════════════════════════════════════════════════════════════════════
    // LEFT COLUMN — Build-Aware <=250ch Stash & Vendor Regex Builder
    // ═══════════════════════════════════════════════════════════════════════
    let left = GtkBox::new(Orientation::Vertical, 5);

    // 1. 4 Mode Pills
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

    let mode_rules = rules_for_mode(active_mode);
    let excl_rules: Vec<&'static RegexRule> = mode_rules
        .iter()
        .copied()
        .filter(|r| r.exclude || matches!(r.category, RegexCategory::Brick | RegexCategory::Caution))
        .collect();
    let incl_rules: Vec<&'static RegexRule> = mode_rules
        .iter()
        .copied()
        .filter(|r| !r.exclude && !matches!(r.category, RegexCategory::Brick | RegexCategory::Caution))
        .collect();

    let make_reset_build_btn = || {
        let rb = Button::with_label("Reset to Build");
        rb.add_css_class("drawer-act-btn");
        rb.set_valign(Align::Center);
        tips.attach(
            &rb,
            RichTooltip::new(
                "Reset Chips To Active PoB 2 Build",
                "control",
                "Re-seeds this mode's chips directly from your active Path of Building 2 defenses, archetype, and config danger_mods.",
            )
            .keywords(&["stash_regex", "waystone"]),
        );
        let ui_c = ui.clone();
        rb.connect_clicked(move |_| ui_c.reset_maps_regex_to_build());
        rb
    };

    // 2. Exclusions (Bricks / Cautions)
    if !excl_rules.is_empty() {
        let ehdr = GtkBox::new(Orientation::Horizontal, 6);
        let elbl = Label::new(Some(if active_mode == RegexMode::Waystones {
            "AVOID · PERSONAL BRICKS"
        } else {
            "AVOID · EXCLUSIONS"
        }));
        elbl.add_css_class("section-header");
        elbl.set_xalign(0.0);
        elbl.set_hexpand(true);
        elbl.set_valign(Align::Center);
        ehdr.append(&elbl);
        ehdr.append(&make_reset_build_btn());
        left.append(&ehdr);

        let brick_flow = build_chip_flow(&excl_rules, true, selected_set, &dropped_set, &ui, tips);
        left.append(&brick_flow);
    }

    // 3. Inclusions (Juice / Targets)
    if !incl_rules.is_empty() {
        let active_incl = incl_rules
            .iter()
            .filter(|r| snap_state.is_selected(r.id))
            .count();
        let ihdr = GtkBox::new(Orientation::Horizontal, 6);
        let ilbl = Label::new(Some(if active_mode == RegexMode::VendorGear {
            "HIGHLIGHT · VENDOR & DUMP TARGETS"
        } else {
            "INCLUDE · JUICE & TARGETS"
        }));
        ilbl.add_css_class("section-header");
        ilbl.set_xalign(0.0);
        ilbl.set_hexpand(true);
        ilbl.set_valign(Align::Center);
        ihdr.append(&ilbl);

        let cnt_l = Label::new(Some(&format!("{active_incl} active")));
        cnt_l.add_css_class("subtitle");
        cnt_l.set_valign(Align::Center);
        ihdr.append(&cnt_l);

        if excl_rules.is_empty() {
            ihdr.append(&make_reset_build_btn());
        }
        left.append(&ihdr);

        let juice_flow = build_chip_flow(&incl_rules, false, selected_set, &dropped_set, &ui, tips);
        left.append(&juice_flow);
    }

    // 4. Compiled POE 2 SEARCH REGEX Card (.drawer-card)
    let regex_card = GtkBox::new(Orientation::Vertical, 4);
    regex_card.add_css_class("drawer-card");
    regex_card.add_css_class("gold");

    let rhdr = GtkBox::new(Orientation::Horizontal, 6);
    let rtitle = Label::new(Some("POE 2 SEARCH REGEX"));
    rtitle.add_css_class("section-header");
    rtitle.set_margin_top(0);
    rtitle.set_xalign(0.0);
    rtitle.set_hexpand(true);
    rtitle.set_valign(Align::Center);
    rhdr.append(&rtitle);

    let has_dropped = !compiled.dropped_ids.is_empty();
    let is_over = compiled.byte_len > MAX_POE2_REGEX_LEN || has_dropped;
    let is_warn = !is_over && compiled.byte_len >= 210;

    let count_l = Label::new(Some(&format!("{} / {} ch", compiled.byte_len, compiled.max_len)));
    count_l.add_css_class("maps-char-count");
    if is_over {
        count_l.add_css_class("over");
    } else if is_warn {
        count_l.add_css_class("warn");
    }
    count_l.set_valign(Align::Center);
    tips.attach(
        &count_l,
        explain_maps_regex_budget(compiled.byte_len, compiled.max_len, compiled.dropped_ids.len()),
    );
    rhdr.append(&count_l);
    regex_card.append(&rhdr);

    // 4px budget bar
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
    tips.attach(
        &bar,
        explain_maps_regex_budget(compiled.byte_len, compiled.max_len, compiled.dropped_ids.len()),
    );
    regex_card.append(&bar);

    // Monospace preview box (selectable = false -> KeyboardMode::None always!)
    let preview_box = GtkBox::new(Orientation::Vertical, 0);
    preview_box.add_css_class("maps-regex-box");
    let preview_lbl = if compiled.regex.is_empty() {
        let l = Label::new(Some("Select chips above to build a PoE 2 stash search…"));
        l.add_css_class("maps-regex-placeholder");
        l
    } else {
        let l = Label::new(Some(&compiled.regex));
        l.add_css_class("maps-regex-text");
        l
    };
    preview_lbl.set_xalign(0.0);
    preview_lbl.set_wrap(true);
    preview_lbl.set_wrap_mode(WrapMode::Char);
    preview_lbl.set_selectable(false);
    preview_lbl.set_max_width_chars(46);
    preview_box.append(&preview_lbl);
    tips.attach(
        &preview_box,
        RichTooltip::new("Compiled PoE 2 Search Query", "waystone", &compiled.plain_summary)
            .badge(format!("{} / {} ch", compiled.byte_len, compiled.max_len))
            .note("Click Copy Regex below, then press Ctrl+F and Ctrl+V inside your Stash Tab or Vendor window.")
            .keywords(&["stash_regex"]),
    );
    regex_card.append(&preview_box);

    // Copy + Clear + Status row
    let act_row = GtkBox::new(Orientation::Horizontal, 6);
    let copy_btn = Button::with_label("Copy Regex");
    copy_btn.add_css_class("maps-copy-btn");
    copy_btn.set_valign(Align::Center);
    copy_btn.set_sensitive(!compiled.regex.is_empty());
    tips.attach(
        &copy_btn,
        RichTooltip::new(
            "Copy Regex To Clipboard",
            "control",
            "Copies this compiled search query straight to your Wayland clipboard for Ctrl+F paste in PoE 2.",
        )
        .keywords(&["stash_regex"]),
    );
    {
        let ui_c = ui.clone();
        let regex_owned = compiled.regex.clone();
        copy_btn.connect_clicked(move |btn| {
            if regex_owned.is_empty() {
                return;
            }
            ui_c.copy_regex_text(regex_owned.clone());
            btn.add_css_class("copied");
            btn.set_label("✓ Copied!");
            let btn_w = btn.downgrade();
            glib::timeout_add_local_once(Duration::from_millis(1500), move || {
                if let Some(b) = btn_w.upgrade() {
                    b.remove_css_class("copied");
                    b.set_label("Copy Regex");
                }
            });
        });
    }
    act_row.append(&copy_btn);

    let clear_btn = Button::with_label("Clear");
    clear_btn.add_css_class("drawer-act-btn");
    clear_btn.set_valign(Align::Center);
    clear_btn.set_sensitive(!compiled.regex.is_empty() || !selected_set.is_empty());
    tips.attach(
        &clear_btn,
        RichTooltip::new(
            "Clear Active Mode Chips",
            "control",
            "Unchecks all chips in the current mode so you can start from a blank search.",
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

    let (status_txt, status_cls) = if compiled.regex.is_empty() {
        ("0 rules active".to_string(), "subtitle")
    } else if !compiled.dropped_ids.is_empty() {
        (
            format!("Dropped {} low-priority rules", compiled.dropped_ids.len()),
            "diff-warn",
        )
    } else {
        ("Fits stash box ✓".to_string(), "diff-pos")
    };
    let status_l = Label::new(Some(&status_txt));
    status_l.add_css_class(status_cls);
    status_l.set_valign(Align::Center);
    status_l.set_xalign(1.0);
    act_row.append(&status_l);
    regex_card.append(&act_row);

    left.append(&regex_card);

    // ═══════════════════════════════════════════════════════════════════════
    // RIGHT COLUMN — Scanner + Live Session Div/hr & Pace
    // ═══════════════════════════════════════════════════════════════════════
    let right = GtkBox::new(Orientation::Vertical, 5);

    // 1. Conditional Tablet / Relic Scanner Card (ONLY when scanned)
    if let Some(ref tr) = snap_state.last_tablet_relic {
        build_tablet_relic_scanner_card(&right, tr, div_rate, tips);
    }

    // 2. Live Session KPI Strip (4 hairline-separated .kpi columns)
    let kpi_strip = GtkBox::new(Orientation::Horizontal, 0);
    kpi_strip.add_css_class("drawer-kpi-strip");
    kpi_strip.set_homogeneous(true);

    let mhr_val = if sess.maps_per_hour > 0.05 {
        format!("{:.1}", sess.maps_per_hour)
    } else {
        "—".to_string()
    };
    let mhr_k = make_kpi(
        "MAPS/HR",
        &mhr_val,
        &format!("{} done", sess.maps_completed),
        if sess.maps_per_hour >= 10.0 { "pos" } else { "" },
        true,
    );
    tips.attach(&mhr_k, explain_maps_session_kpi("MAPS/HR", sess));
    kpi_strip.append(&mhr_k);

    let avg_val = if sess.avg_map_secs >= 1.0 {
        fmt_mm_ss(sess.avg_map_secs.round() as u64)
    } else {
        "—".to_string()
    };
    let avg_k = make_kpi(
        "AVG TIME",
        &avg_val,
        &format!("HO {:.0}%", sess.hideout_pct.clamp(0.0, 100.0)),
        "",
        false,
    );
    tips.attach(&avg_k, explain_maps_session_kpi("AVG TIME", sess));
    kpi_strip.append(&avg_k);

    let dhr_val = format_pace_rate(sess.div_per_hour, sess.ex_per_hour);
    let dhr_sub = if sess.gross_ex > 0.05 {
        format!("total {}", format_price_ex(sess.gross_ex, div_rate))
    } else {
        "0 drops".to_string()
    };
    let dhr_k = make_kpi(
        "DIV/HR",
        &dhr_val,
        &dhr_sub,
        if sess.div_per_hour >= 1.0 { "pos" } else { "" },
        false,
    );
    tips.attach(&dhr_k, explain_maps_session_kpi("DIV/HR", sess));
    kpi_strip.append(&dhr_k);

    let rip_k = make_kpi(
        "DEATHS",
        &format!("{}", sess.deaths),
        if sess.deaths == 0 { "deathless" } else { "total" },
        if sess.deaths == 0 { "pos" } else { "neg" },
        false,
    );
    tips.attach(&rip_k, explain_maps_session_kpi("DEATHS", sess));
    kpi_strip.append(&rip_k);
    right.append(&kpi_strip);

    if !snap_state.client_log_configured {
        let warn_card = GtkBox::new(Orientation::Horizontal, 6);
        warn_card.add_css_class("drawer-card");
        warn_card.add_css_class("warn");
        let wl = Label::new(Some(
            "Client.txt not detected — set [sync] client_log_path for live map timers (Ctrl+C drop logging still works).",
        ));
        wl.set_xalign(0.0);
        wl.set_wrap(true);
        wl.set_max_width_chars(48);
        wl.add_css_class("subtitle");
        warn_card.append(&wl);
        tips.attach(
            &warn_card,
            RichTooltip::new(
                "Configure PoE 2 Client.txt",
                "waystone",
                "Point [sync] client_log_path in config.toml to your Path of Exile 2 logs/Client.txt to enable live map timers, zone detection, and death tracking.",
            )
            .keywords(&["map_session"]),
        );
        right.append(&warn_card);
    }

    // 3. Recent Maps Mini-Table (Active pinned at row 0 + last 5 completed)
    let maps_hdr = Label::new(Some("RECENT MAPS"));
    maps_hdr.add_css_class("section-header");
    maps_hdr.set_xalign(0.0);
    right.append(&maps_hdr);

    if !sess.in_map && sess.recent_maps.is_empty() {
        let empty = Label::new(Some(
            "Enter a Waystone map in PoE 2 to track clear times & pace automatically.",
        ));
        empty.set_xalign(0.0);
        empty.set_wrap(true);
        empty.set_max_width_chars(48);
        empty.add_css_class("subtitle");
        right.append(&empty);
    } else {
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
        right.append(&mlist);
    }

    // 4. Notable Drops (Ctrl+C)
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
    right.append(&drops_hdr_row);

    if sess.notable_drops.is_empty() {
        let empty = Label::new(Some(
            "Press Ctrl+C on valuable drops (≥ 1 Ex) to log session loot automatically.",
        ));
        empty.set_xalign(0.0);
        empty.set_wrap(true);
        empty.set_max_width_chars(48);
        empty.add_css_class("subtitle");
        right.append(&empty);
    } else {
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
        right.append(&dlist);
    }

    cols.append(&left);
    cols.append(&right);
    wrap_scroll_scaled(body, &cols, (scroll_max_h - 48).max(200));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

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
}
