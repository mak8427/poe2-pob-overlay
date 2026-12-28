//! Native in-game GTK4 `Guide ⤢` Build Doctor, Upgrade ROI, Live Anoints & Weighted-Sum Shopping drawer.
//!
//! Expands in-place inside the same Wayland `Layer::Overlay` HUD window (`~840px × ~68%h`,
//! auto-pinned, `KeyboardMode::None` — 100% pill & button clicks with ZERO text inputs!).
//! Built lazily on click (`UiAction::RequestBuildDoctor`) and freed cleanly on collapse/tab-switch/hide.

use crate::runtime::{DoctorTag, Generation, GenerationCounter};
use crate::types::{
    AnointOption, BuildDoctorReport, DoctorFinding, DoctorSeverity, SlotTradeLink, UpgradeRoiItem,
};
use crate::ui::OverlayUi;
use crate::ui::format::{format_price_ex, rule, wrap_scroll_scaled};
use crate::ui::tooltip::TooltipManager;
use crate::ui::tooltip_content::{
    RichTooltip, explain_anoint_option, explain_doctor_finding, explain_upgrade_roi,
    explain_weighted_trade_link,
};
use gtk4::pango::EllipsizeMode;
use gtk4::prelude::*;
use gtk4::{Align, Box as GtkBox, Button, FlowBox, Label, Orientation, SelectionMode};
use std::rc::Rc;

/// Session UI state for the in-place `Guide ⤢` Build Doctor drawer.
#[derive(Debug, Default)]
pub(crate) struct BuildDoctorUiState {
    pub expanded: bool,
    pub loading: bool,
    pub requested_generation: Generation<DoctorTag>,
    pub report: Option<Rc<BuildDoctorReport>>,
    gen_counter: GenerationCounter<DoctorTag>,
}

impl BuildDoctorUiState {
    pub(crate) fn new(gen_counter: GenerationCounter<DoctorTag>) -> Self {
        Self {
            gen_counter,
            ..Default::default()
        }
    }

    /// Marks any cached Build Doctor report stale (e.g. after `SyncDone`, `EquipDone`, or build reload)
    /// and bumps `requested_generation` so in-flight replies from the old character state are dropped.
    pub(crate) fn invalidate(&mut self) {
        self.requested_generation = self.gen_counter.invalidate();
        self.loading = false;
        self.report = None;
    }

    /// Collapses the Build Doctor drawer if expanded. Returns `true` when state changed.
    pub(crate) fn collapse(&mut self) -> bool {
        if self.expanded {
            self.expanded = false;
            true
        } else {
            false
        }
    }

    /// Starts a lazy Build Doctor fetch if neither a fresh report nor an in-flight request exists.
    /// Returns `Some(generation)` to dispatch via `UiAction::RequestBuildDoctor`.
    pub(crate) fn begin_request_if_needed(&mut self) -> Option<Generation<DoctorTag>> {
        if self.report.is_some() || self.loading {
            return None;
        }
        let generation = self.gen_counter.next();
        self.requested_generation = generation;
        self.loading = true;
        Some(generation)
    }

    /// Applies an arriving report if its generation matches `requested_generation`.
    /// Returns `true` when accepted, `false` when rejected as stale.
    pub(crate) fn apply_report(
        &mut self,
        generation: Generation<DoctorTag>,
        report: BuildDoctorReport,
    ) -> bool {
        if generation != self.requested_generation {
            return false;
        }
        self.loading = false;
        self.report = Some(Rc::new(report));
        true
    }

    /// Clears `loading` when `generation` matches `requested_generation` (or is `Generation::ZERO`).
    /// Returns `true` when `loading` transitioned from `true` to `false`.
    pub(crate) fn clear_loading(&mut self, generation: Generation<DoctorTag>) -> bool {
        if (generation.is_zero() || self.requested_generation == generation) && self.loading {
            self.loading = false;
            true
        } else {
            false
        }
    }
}

/// Tooltip for the `⤢ Build Doctor` / `⤡ Compact Guide` toggle button.
pub(crate) fn explain_build_doctor_toggle(expanded: bool) -> RichTooltip {
    if expanded {
        RichTooltip::new(
            "Collapse Build Doctor",
            "control",
            "Returns the overlay to the compact Guide view.",
        )
        .keywords(&["build_guide", "max_hit"])
    } else {
        RichTooltip::new(
            "Open Build Doctor",
            "control",
            "Audits T15 survival gaps, cheapest upgrade value per Divine, [[amulet_anoint|Anoints]], and [[weighted_sum_trade|Trade2 searches]] in-game.",
        )
        .badge("In-Game · Zero Alt-Tab")
        .section(
            "Includes",
            "🛡 T15 survivability, [[max_hit|Max Hit]], and [[ci_stun_freeze|CI Stun/Freeze]] checks.\n◈ Ranked upgrade ROI and live Liquid Emotion anoint costs.\n★ 1-click PoB-weighted Trade2 slot links.",
        )
        .note("Auto-pins while open. Click ⤡ Compact Guide, switch tabs, or press Esc to collapse.")
        .keywords(&[
            "ci_stun_freeze",
            "weighted_sum_trade",
            "amulet_anoint",
            "max_hit",
        ])
    }
}

/// Picks up to `limit` unallocated Liquid Emotion anoints (falling back to any options if all are allocated).
pub(crate) fn select_display_anoints(options: &[AnointOption], limit: usize) -> Vec<&AnointOption> {
    let unallocated: Vec<&AnointOption> = options
        .iter()
        .filter(|a| !a.already_allocated)
        .take(limit)
        .collect();
    if !unallocated.is_empty() {
        unallocated
    } else {
        options.iter().take(limit).collect()
    }
}

fn doctor_section_header(title: &str, tip: RichTooltip, tips: &TooltipManager) -> Label {
    let l = Label::new(Some(title));
    l.set_xalign(0.0);
    l.add_css_class("section-header");
    tips.attach(&l, tip);
    l
}

fn format_cost_tag(ex: f64, div_rate: f64) -> String {
    if !ex.is_finite() || ex <= 0.05 {
        "Free".to_string()
    } else {
        format!("~{}", format_price_ex(ex, div_rate))
    }
}

/// Formats a Build Doctor finding fix line without repeating the top-right cost badge.
fn format_doctor_fix_line(fix: &str) -> String {
    format!("↳ Fix: {}", fix.trim())
}

fn build_finding_card(
    finding: &DoctorFinding,
    div_rate: f64,
    tips: &TooltipManager,
) -> GtkBox {
    let (sev_cls, icon, title_cls) = match finding.severity {
        DoctorSeverity::Critical => ("critical", "✕", "diff-neg"),
        DoctorSeverity::Warn => ("warn", "⚠", "diff-warn"),
        DoctorSeverity::Good => ("good", "✓", "diff-pos"),
    };

    let card = GtkBox::new(Orientation::Vertical, 2);
    card.add_css_class("drawer-card");
    card.add_css_class("doctor-finding");
    card.add_css_class(sev_cls);

    let top = GtkBox::new(Orientation::Horizontal, 5);
    let title_l = Label::new(Some(&format!("{icon} {}", finding.title)));
    title_l.set_xalign(0.0);
    title_l.set_hexpand(true);
    title_l.set_wrap(true);
    title_l.set_max_width_chars(46);
    title_l.add_css_class(title_cls);
    top.append(&title_l);

    if let Some(cost) = finding
        .fix_cost_ex
        .filter(|c| c.is_finite() && *c >= 0.0)
    {
        let cost_l = Label::new(Some(&format_cost_tag(cost, div_rate)));
        cost_l.add_css_class("craft-risk-tag");
        if cost <= 0.05 {
            cost_l.add_css_class("safe");
        } else {
            cost_l.add_css_class("locked");
        }
        cost_l.set_valign(Align::Start);
        top.append(&cost_l);
    }
    card.append(&top);

    if !finding.detail.trim().is_empty() {
        let det = Label::new(Some(finding.detail.trim()));
        det.set_xalign(0.0);
        det.set_wrap(true);
        det.set_max_width_chars(52);
        det.add_css_class("advice-text");
        card.append(&det);
    }

    if let Some(fix) = finding
        .cheapest_fix
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let fix_txt = format_doctor_fix_line(fix);
        let fl = Label::new(Some(&fix_txt));
        fl.set_xalign(0.0);
        fl.set_wrap(true);
        fl.set_max_width_chars(52);
        fl.add_css_class("breakage-fix-note");
        card.append(&fl);
    }

    let f_owned = finding.clone();
    tips.attach_dynamic(&card, move || Some(explain_doctor_finding(&f_owned)));
    card
}

fn build_roi_row(
    item: &UpgradeRoiItem,
    div_rate: f64,
    ui: &OverlayUi,
    tips: &TooltipManager,
) -> GtkBox {
    let row = GtkBox::new(Orientation::Horizontal, 6);
    row.add_css_class("drawer-row");
    row.add_css_class("roi-row");

    let left = GtkBox::new(Orientation::Vertical, 1);
    left.set_hexpand(true);

    let head = GtkBox::new(Orientation::Horizontal, 5);
    let rank_l = Label::new(Some(&format!("#{}", item.rank.max(1))));
    rank_l.add_css_class("roi-rank");
    rank_l.set_xalign(0.0);
    rank_l.set_valign(Align::Center);
    head.append(&rank_l);

    let title_l = Label::new(Some(&item.title));
    title_l.set_xalign(0.0);
    title_l.set_hexpand(true);
    title_l.set_ellipsize(EllipsizeMode::End);
    title_l.set_max_width_chars(30);
    title_l.add_css_class("tbl-new");
    head.append(&title_l);

    let cost_l = Label::new(Some(&format_cost_tag(item.est_cost_ex, div_rate)));
    cost_l.add_css_class("subtitle");
    cost_l.set_valign(Align::Center);
    head.append(&cost_l);
    left.append(&head);

    if !item.impact_label.trim().is_empty() {
        let imp = Label::new(Some(item.impact_label.trim()));
        imp.set_xalign(0.0);
        imp.set_wrap(false);
        imp.set_ellipsize(EllipsizeMode::End);
        imp.set_max_width_chars(42);
        imp.add_css_class("diff-pos");
        left.append(&imp);
    }

    let u_left = item.clone();
    tips.attach_dynamic(&left, move || Some(explain_upgrade_roi(&u_left)));
    row.append(&left);

    if let Some(url) = item
        .trade_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let shop_btn = Button::with_label("Trade2 ↗");
        shop_btn.add_css_class("trade-shop-btn");
        shop_btn.set_valign(Align::Center);
        let u_btn = item.clone();
        tips.attach_dynamic(&shop_btn, move || Some(explain_upgrade_roi(&u_btn)));
        let ui_c = ui.clone();
        let url_owned = url.to_string();
        shop_btn.connect_clicked(move |_| ui_c.request_open_url(url_owned.clone()));
        row.append(&shop_btn);
    }

    row
}

fn build_anoint_row(
    anoint: &AnointOption,
    div_rate: f64,
    tips: &TooltipManager,
) -> GtkBox {
    let row = GtkBox::new(Orientation::Vertical, 1);
    row.add_css_class("drawer-row");
    row.add_css_class("roi-row");

    let top = GtkBox::new(Orientation::Horizontal, 6);
    let name_l = Label::new(Some(&anoint.notable));
    name_l.set_xalign(0.0);
    name_l.set_hexpand(true);
    name_l.set_ellipsize(EllipsizeMode::End);
    name_l.set_max_width_chars(24);
    name_l.add_css_class("tbl-new");
    top.append(&name_l);

    if anoint.already_allocated {
        let alloc_l = Label::new(Some("Allocated"));
        alloc_l.add_css_class("craft-risk-tag");
        alloc_l.add_css_class("safe");
        alloc_l.set_valign(Align::Center);
        top.append(&alloc_l);
    }

    let cost_l = Label::new(Some(&format_price_ex(anoint.cost_ex, div_rate)));
    cost_l.add_css_class("craft-risk-tag");
    cost_l.add_css_class("locked");
    cost_l.set_valign(Align::Center);
    top.append(&cost_l);
    row.append(&top);

    let recipe_str = anoint.recipe.join(" + ");
    if !recipe_str.is_empty() {
        let rec_l = Label::new(Some(&recipe_str));
        rec_l.set_xalign(0.0);
        rec_l.set_wrap(true);
        rec_l.set_max_width_chars(48);
        rec_l.add_css_class("craft-pool-tags");
        row.append(&rec_l);
    }

    if !anoint.stats_summary.trim().is_empty() {
        let st_l = Label::new(Some(anoint.stats_summary.trim()));
        st_l.set_xalign(0.0);
        st_l.set_wrap(true);
        st_l.set_max_width_chars(48);
        st_l.add_css_class("subtitle");
        row.append(&st_l);
    }

    let a_owned = anoint.clone();
    tips.attach_dynamic(&row, move || Some(explain_anoint_option(&a_owned)));
    row
}

fn build_slot_shop_buttons(
    container: &GtkBox,
    links: &[SlotTradeLink],
    ui: &OverlayUi,
    tips: &TooltipManager,
) {
    let flow = FlowBox::new();
    flow.add_css_class("stage-flow");
    flow.set_selection_mode(SelectionMode::None);
    flow.set_homogeneous(false);
    flow.set_row_spacing(4);
    flow.set_column_spacing(5);
    flow.set_min_children_per_line(1);
    flow.set_max_children_per_line(5);

    for link in links {
        if link.trade_url.trim().is_empty() {
            continue;
        }
        let slot_label = if link.slot.trim().is_empty() {
            link.label.trim()
        } else {
            link.slot.trim()
        };
        let btn = Button::with_label(&format!("{slot_label} ↗"));
        btn.add_css_class("trade-shop-btn");
        let l_owned = link.clone();
        tips.attach_dynamic(&btn, move || Some(explain_weighted_trade_link(&l_owned)));
        let ui_c = ui.clone();
        let url = link.trade_url.clone();
        btn.connect_clicked(move |_| ui_c.request_open_url(url.clone()));
        flow.insert(&btn, -1);
        if let Some(fc) = btn.parent() {
            fc.set_focusable(false);
        }
    }
    container.append(&flow);
}

/// Renders the expanded 2-column in-HUD Build Doctor & Upgrade ROI drawer inside `Guide`.
/// Always has ZERO editable text entries (`KeyboardMode::None` on Wayland).
pub(crate) fn build_doctor_drawer(
    body: &GtkBox,
    report: Option<Rc<BuildDoctorReport>>,
    loading: bool,
    ui: OverlayUi,
    tips: &TooltipManager,
    scroll_max_h: i32,
) {
    // Top bar: Title + Collapse button (unified .drawer-* chrome)
    let top_bar = GtkBox::new(Orientation::Horizontal, 6);
    top_bar.add_css_class("drawer-topbar");

    let hdr_lbl = Label::new(Some("BUILD DOCTOR"));
    hdr_lbl.add_css_class("drawer-title");
    hdr_lbl.set_xalign(0.0);
    hdr_lbl.set_hexpand(true);
    hdr_lbl.set_valign(Align::Center);
    tips.attach(&hdr_lbl, explain_build_doctor_toggle(true));
    top_bar.append(&hdr_lbl);

    let refresh_btn = Button::with_label("↻ Refresh");
    refresh_btn.add_css_class("drawer-act-btn");
    refresh_btn.set_valign(Align::Center);
    refresh_btn.set_sensitive(!loading);
    tips.attach(
        &refresh_btn,
        RichTooltip::new(
            "Refresh Build Doctor",
            "control",
            "Re-runs T15 survival checks, upgrade ROI, live [[amulet_anoint|anoint]] prices, and [[weighted_sum_trade|Trade2 links]].",
        )
        .keywords(&["max_hit", "amulet_anoint", "weighted_sum_trade"]),
    );
    {
        let ui_c = ui.clone();
        refresh_btn.connect_clicked(move |_| ui_c.request_refresh_build_doctor());
    }
    top_bar.append(&refresh_btn);

    let collapse_btn = Button::with_label("⤡ Compact Guide");
    collapse_btn.add_css_class("drawer-collapse-btn");
    collapse_btn.set_valign(Align::Center);
    tips.attach(&collapse_btn, explain_build_doctor_toggle(true));
    {
        let ui_c = ui.clone();
        collapse_btn.connect_clicked(move |_| ui_c.toggle_build_doctor_expand());
    }
    top_bar.append(&collapse_btn);
    body.append(&top_bar);
    body.append(&rule());

    let Some(rep) = report else {
        let strip = GtkBox::new(Orientation::Horizontal, 6);
        strip.add_css_class("drawer-card");
        strip.add_css_class("gold");
        let msg = if loading {
            "⏳ Auditing T15 survival, Upgrade ROI, anoint prices & Trade2 weights…"
        } else {
            "Click Sync or compare an item to run Build Doctor."
        };
        let lbl = Label::new(Some(msg));
        lbl.set_xalign(0.0);
        lbl.set_hexpand(true);
        lbl.set_wrap(true);
        lbl.set_max_width_chars(86);
        lbl.add_css_class("advice-text");
        strip.append(&lbl);
        if !loading {
            let retry_btn = Button::with_label("Retry Audit");
            retry_btn.add_css_class("drawer-act-btn");
            retry_btn.set_valign(Align::Center);
            tips.attach(
                &retry_btn,
                RichTooltip::new(
                    "Retry Build Doctor",
                    "control",
                    "Re-runs the T15 survival and upgrade ROI audit on your active PoB 2 character.",
                )
                .keywords(&["max_hit", "weighted_sum_trade"]),
            );
            let ui_c = ui.clone();
            retry_btn.connect_clicked(move |_| ui_c.request_refresh_build_doctor());
            strip.append(&retry_btn);
        }
        tips.attach(
            &lbl,
            RichTooltip::new(
                if loading {
                    "Running Build Doctor"
                } else {
                    "Build Doctor Standby"
                },
                "build",
                "Audits your active character for T15 survival gaps, high-ROI upgrades, [[amulet_anoint|anoints]], and [[weighted_sum_trade|Trade2 searches]].",
            )
            .section(
                "What It Checks",
                "🛡 [[max_hit|Max Hits]], resists, [[ci_stun_freeze|CI Stun/Freeze]], and campaign bonuses.\n◈ Best DPS/EHP gain per Divine spent.",
            )
            .keywords(&[
                "max_hit",
                "ci_stun_freeze",
                "weighted_sum_trade",
                "amulet_anoint",
            ]),
        );
        body.append(&strip);
        return;
    };

    let div_rate = if rep.divine_ex_rate.is_finite() && rep.divine_ex_rate > 1.0 {
        rep.divine_ex_rate
    } else {
        100.0
    };

    let cols = GtkBox::new(Orientation::Horizontal, 12);
    cols.add_css_class("drawer-cols");
    cols.set_homogeneous(true);

    // ── Left Column: Character Summary + T15 Survivability & Campaign Audit ──
    let left = GtkBox::new(Orientation::Vertical, 4);

    let char_strip = GtkBox::new(Orientation::Vertical, 1);
    char_strip.add_css_class("drawer-card");
    char_strip.add_css_class("gold");
    let char_l = Label::new(Some(&rep.character_summary));
    char_l.set_xalign(0.0);
    char_l.set_wrap(true);
    char_l.set_max_width_chars(50);
    char_l.add_css_class("tbl-new");
    char_strip.append(&char_l);

    let meta_sub = format!(
        "{} · 1 Div ≈ {:.0} Ex",
        if rep.league.is_empty() {
            "Standard"
        } else {
            rep.league.as_str()
        },
        div_rate.round(),
    );
    let sub_l = Label::new(Some(&meta_sub));
    sub_l.set_xalign(0.0);
    sub_l.set_ellipsize(EllipsizeMode::End);
    sub_l.add_css_class("subtitle");
    char_strip.append(&sub_l);
    tips.attach(
        &char_strip,
        RichTooltip::new(
            "Character Audit Snapshot",
            "build",
            format!(
                "Live audit for **{}** using **{}** market rates.",
                rep.character_summary,
                if rep.league.is_empty() {
                    "Standard"
                } else {
                    rep.league.as_str()
                },
            ),
        )
        .section(
            "Details",
            format!(
                "◈ Rate: **1 Div ≈ {:.0} Ex** ([[divine_exalt_rate|exchange rate]])\n🛡 Checks run: **{}** T15 survivability rules",
                div_rate.round(),
                rep.findings.len(),
            ),
        )
        .note("Click [[hud_sync|Sync]] in the top bar after swapping gear or passives in PoE 2.")
        .keywords(&["build_guide", "divine_exalt_rate", "max_hit", "hud_sync"]),
    );
    left.append(&char_strip);

    left.append(&doctor_section_header(
        "T15 SURVIVABILITY & CAMPAIGN AUDIT",
        RichTooltip::new(
            "T15 Survival & Campaign Audit",
            "defense",
            "Flags fatal T15 defense gaps, resource deficits, and missed campaign bonuses on your active build.",
        )
        .section(
            "Checks Covered",
            "🛡 [[resistance_cap|Elemental & Chaos Res]], [[max_hit|Max Hits]], and [[ci_stun_freeze|CI Stun/Freeze]].\n⚔ [[hit_chance|Hit Chance]], [[spirit|Spirit]] headroom, and [[mana_loop|Mana]] sustain.",
        )
        .keywords(&[
            "max_hit",
            "resistance_cap",
            "ci_stun_freeze",
            "spirit",
        ]),
        tips,
    ));

    if rep.findings.is_empty() {
        let ok_l = Label::new(Some("✓ No T15 survival gaps found."));
        ok_l.set_xalign(0.0);
        ok_l.set_wrap(true);
        ok_l.add_css_class("diff-pos");
        left.append(&ok_l);
    } else {
        let flist = GtkBox::new(Orientation::Vertical, 3);
        for finding in &rep.findings {
            flist.append(&build_finding_card(finding, div_rate, tips));
        }
        left.append(&flist);
    }

    if !rep.weighted_trade_links.is_empty() {
        left.append(&doctor_section_header(
            "QUICK WEIGHTED-SUM SLOT SHOP",
            RichTooltip::new(
                "Weighted-Sum Slot Shop",
                "pricing",
                "Opens [[instant_buyout]] Trade2 searches using [[weighted_sum_trade|PoB-weighted stats]] for each gear slot.",
            )
            .section(
                "How Weights Work",
                "⚔ Ranks listings by your live DPS, EHP, and missing resists.\n✓ Skips whisper-only listings so you can buy fast.",
            )
            .keywords(&["weighted_sum_trade", "instant_buyout", "build_breakage"]),
            tips,
        ));
        build_slot_shop_buttons(&left, &rep.weighted_trade_links, &ui, tips);
    }

    // ── Right Column: Upgrade ROI + Live Liquid Emotion Anoints ──
    let right = GtkBox::new(Orientation::Vertical, 4);
    right.add_css_class("drawer-col-right");

    right.append(&doctor_section_header(
        "NEXT BEST UPGRADE PER DIVINE",
        RichTooltip::new(
            "Next Best Upgrade per Divine",
            "build",
            "Ranks your highest-value upgrades by DPS and survival gain per Exalt or Divine spent.",
        )
        .section(
            "Sources Checked",
            "⚒ [[sockets_runes|Runes]], [[amulet_anoint|Amulet Anoints]], gems, jewels, and weakest gear slots.\n◈ Priced against live [[fair_value|market rates]].",
        )
        .keywords(&["weighted_sum_trade", "amulet_anoint", "fair_value", "sockets_runes"]),
        tips,
    ));

    if rep.upgrade_roi.is_empty() {
        let empty = Label::new(Some("No upgrade picks ready yet."));
        empty.set_xalign(0.0);
        empty.set_wrap(true);
        empty.add_css_class("subtitle");
        right.append(&empty);
    } else {
        let rlist = GtkBox::new(Orientation::Vertical, 3);
        for item in rep.upgrade_roi.iter().take(6) {
            rlist.append(&build_roi_row(item, div_rate, &ui, tips));
        }
        right.append(&rlist);
    }

    let top_anoints = select_display_anoints(&rep.anoint_options, 5);
    right.append(&doctor_section_header(
        &format!("LIQUID EMOTION AMULET ANOINTS ({})", top_anoints.len()),
        RichTooltip::new(
            "Liquid Emotion Amulet Anoints",
            "build",
            "Ranks unallocated [[notable|Notables]] by PoB power per Exalt using live [[amulet_anoint|Liquid Emotion]] prices.",
        )
        .section(
            "Tip",
            "★ Instill your best-value Notable on an uncorrupted amulet (blocked on [[corrupted|Corrupted]] or [[sanctification|Sanctified]] amulets).",
        )
        .wiki("https://www.poe2wiki.net/wiki/Liquid_Emotion")
        .keywords(&["amulet_anoint", "notable", "sanctification"]),
        tips,
    ));

    if top_anoints.is_empty() {
        let empty = Label::new(Some(
            "No unallocated anoint recipes available yet.",
        ));
        empty.set_xalign(0.0);
        empty.set_wrap(true);
        empty.add_css_class("subtitle");
        right.append(&empty);
    } else {
        let alist = GtkBox::new(Orientation::Vertical, 3);
        for anoint in top_anoints {
            alist.append(&build_anoint_row(anoint, div_rate, tips));
        }
        right.append(&alist);
    }

    cols.append(&left);
    cols.append(&right);
    wrap_scroll_scaled(body, &cols, (scroll_max_h - 48).clamp(200, 520));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_report(summary: &str) -> BuildDoctorReport {
        BuildDoctorReport {
            character_summary: summary.to_string(),
            league: "Standard".to_string(),
            divine_ex_rate: 100.0,
            ..Default::default()
        }
    }

    #[test]
    fn build_doctor_state_generation_guard_and_invalidation() {
        let mut st = BuildDoctorUiState::default();
        assert!(!st.expanded);
        assert!(!st.loading);
        assert!(st.report.is_none());

        // First request starts loading and returns a non-zero generation
        let g1 = st
            .begin_request_if_needed()
            .expect("must issue first generation");
        assert!(g1.get() > 0);
        assert!(st.loading);

        // Duplicate request while in-flight is coalesced
        assert!(st.begin_request_if_needed().is_none());

        // Stale generation reply is rejected
        assert!(!st.apply_report(
            Generation::from_raw(g1.get().saturating_sub(1)),
            sample_report("stale")
        ));
        assert!(st.loading);
        assert!(st.report.is_none());

        // Matching generation is accepted
        assert!(st.apply_report(g1, sample_report("Lv 92 Stormweaver")));
        assert!(!st.loading);
        assert_eq!(
            st.report.as_ref().unwrap().character_summary,
            "Lv 92 Stormweaver"
        );

        // Cached report prevents redundant fetches until invalidated
        assert!(st.begin_request_if_needed().is_none());

        // Invalidating (SyncDone / EquipDone / reloaded_build) clears report & bumps generation
        st.invalidate();
        assert!(st.report.is_none());
        assert!(!st.loading);
        assert!(st.requested_generation > g1);

        // Late reply from g1 is rejected after invalidation
        assert!(!st.apply_report(g1, sample_report("pre-sync")));
        assert!(st.report.is_none());

        // New request gets a strictly newer generation
        let g2 = st
            .begin_request_if_needed()
            .expect("must issue post-invalidation generation");
        assert!(g2 > g1);
        assert!(st.apply_report(g2, sample_report("Lv 93 Stormweaver")));
        assert_eq!(
            st.report.as_ref().unwrap().character_summary,
            "Lv 93 Stormweaver"
        );
    }

    #[test]
    fn build_doctor_collapse_resets_expanded_flag() {
        let mut st = BuildDoctorUiState {
            expanded: false,
            ..Default::default()
        };
        assert!(!st.collapse());
        st.expanded = true;
        assert!(st.collapse());
        assert!(!st.expanded);
        assert!(!st.collapse());
    }

    #[test]
    fn select_display_anoints_prefers_unallocated_and_caps_at_limit() {
        let opts: Vec<AnointOption> = (0..7)
            .map(|i| AnointOption {
                notable: format!("Notable {i}"),
                already_allocated: i % 2 == 0,
                cost_ex: 10.0 + i as f64,
                ..Default::default()
            })
            .collect();
        let picked = select_display_anoints(&opts, 5);
        assert_eq!(picked.len(), 3);
        assert!(picked.iter().all(|a| !a.already_allocated));

        let all_alloc: Vec<AnointOption> = (0..6)
            .map(|i| AnointOption {
                notable: format!("Alloc {i}"),
                already_allocated: true,
                ..Default::default()
            })
            .collect();
        assert_eq!(select_display_anoints(&all_alloc, 5).len(), 5);
    }

    #[test]
    fn cost_tag_handles_zero_and_non_finite() {
        assert_eq!(format_cost_tag(0.0, 100.0), "Free");
        assert_eq!(format_cost_tag(f64::NAN, 100.0), "Free");
        assert_eq!(format_cost_tag(f64::INFINITY, 100.0), "Free");
        assert_eq!(format_cost_tag(25.0, 100.0), "~25 Ex");
        assert_eq!(format_cost_tag(150.0, 100.0), "~1.5 Div");
    }

    #[test]
    fn build_doctor_clear_loading_respects_generation_and_wildcard() {
        let mut st = BuildDoctorUiState::default();
        let g1 = st.begin_request_if_needed().expect("first generation");
        assert!(st.loading);

        // Stale generation does NOT clear loading
        assert!(!st.clear_loading(Generation::from_raw(g1.get() + 99)));
        assert!(st.loading);

        // Matching generation clears loading cleanly
        assert!(st.clear_loading(g1));
        assert!(!st.loading);
        // Clearing again is a no-op
        assert!(!st.clear_loading(g1));

        // Generation::ZERO acts as unconditional worker-recovery wildcard
        let _g2 = st.begin_request_if_needed().expect("second generation");
        assert!(st.loading);
        assert!(st.clear_loading(Generation::ZERO));
        assert!(!st.loading);
    }

    #[test]
    fn build_doctor_toggle_tooltip_avoids_hardcoded_510px() {
        let exp = explain_build_doctor_toggle(true);
        let col = explain_build_doctor_toggle(false);
        assert!(!exp.summary.contains("510px"));
        assert!(!col.summary.contains("510px"));
        assert!(!col.note.as_deref().unwrap_or("").contains("510px"));
    }

    #[test]
    fn doctor_fix_line_does_not_repeat_cost_tag() {
        assert_eq!(
            format_doctor_fix_line("Socket Soul Core of Tacati"),
            "↳ Fix: Socket Soul Core of Tacati"
        );
    }
}
