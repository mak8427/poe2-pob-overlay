mod assets;
pub(crate) mod format;
mod tabs;
mod theme;

use crate::config::UiConfig;
use crate::types::{
    ComparisonResult, GuideItemMatch, GuideProgress, PriceEstimate, PriceQueryOptions,
    SlotEvaluation,
};
use crate::ui::format::{
    canonical_decision, clear_box, decision_of, diff_eval_vs_baseline, fmt_pct, format_price_ex,
    format_price_range, has_price_spread, is_sell_callout_threshold, item_display_name,
    item_title_lines, pct_delta, rule, sell_decision_of, slot_family, slots_compatible,
    visual_decision,
};
use crate::ui::tabs::{
    PriceDraft, build_breakdown_body, build_full_pob_body, build_guide_body, build_hero_kpis,
    build_price_body, build_price_kpis, build_summary_body, build_waystone_body,
    build_waystone_kpis,
};
use crate::ui::assets::{
    ICON_FIXER_WARN, ICON_PIN, ICON_PRICE, ICON_SYNC, ICON_VS, header_endcaps, icon_button,
    icon_label, icon_widget, plate_variant, set_currency_orb, set_icon,
};
use crate::ui::theme::build_css;
use gtk4::gdk;
use gtk4::glib;
use gtk4::prelude::*;
use gtk4::{
    Align, Application, ApplicationWindow, Box as GtkBox, Button, CssProvider,
    EventControllerMotion, Image, Label, Orientation, Widget,
};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::mpsc;

#[derive(Debug, Clone)]
pub enum UiAction {
    Equip { item_text: String, slot: String },
    SyncNow,
    SetGuideStage {
        index: usize,
        slots: Vec<String>,
        candidate_raw: String,
    },
    PriceItem {
        candidate_raw: String,
        options: PriceQueryOptions,
        persist_prefs: bool,
    },
    CycleSellStrictness,
    OpenUrl(String),
}

const HISTORY_CAP: usize = 8;
const PLATE_VARIANTS: [&str; 5] = ["rare", "unique", "magic", "currency", "waystone"];
/// Header endcap filigree size (logical px) for two-line (name + base) vs single-line plates.
const ENDCAP_PX_TWO_LINE: i32 = 42;
const ENDCAP_PX_ONE_LINE: i32 = 32;

/// Engraved PoE 2 divider (vector `divider-ornate.svg`, 260×9) or the plain CSS hairline when the
/// asset cache is unavailable.
fn ornate_divider() -> Widget {
    if assets::asset_path(assets::DIVIDER_ORNATE).is_some() {
        let pic = assets::picture_widget(assets::DIVIDER_ORNATE, 260, 9);
        pic.add_css_class("rule-ornate");
        pic.set_halign(Align::Center);
        pic.upcast()
    } else {
        rule().upcast()
    }
}
const DECISIONS: [&str; 5] = ["d-massive", "d-good", "d-analyze", "d-bad", "d-unusable"];
const ALL_TABS: [ActiveTab; 5] = [
    ActiveTab::Summary,
    ActiveTab::Breakdown,
    ActiveTab::FullPob,
    ActiveTab::Guide,
    ActiveTab::Price,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ActiveTab {
    /// 0.5-second loot decision
    Summary,
    /// Changed stats: per-skill DPS, defenses, all affixes & notes
    Breakdown,
    /// Exhaustive PoB stat sheet (including unchanged)
    FullPob,
    /// Build-guide progression
    Guide,
    /// Market price estimate, distribution histogram, mod filters & comps
    Price,
}

fn apply_window_layout(win: &ApplicationWindow, card: &GtkBox, cfg: &UiConfig) {
    card.set_size_request(cfg.width.clamp(400, 660), -1);

    if !gtk4_layer_shell::is_supported() || !win.is_layer_window() {
        return;
    }

    for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
        win.set_anchor(edge, false);
        win.set_margin(edge, 0);
    }
    match cfg.anchor.as_str() {
        "top-left" => {
            win.set_anchor(Edge::Top, true);
            win.set_anchor(Edge::Left, true);
            win.set_margin(Edge::Top, cfg.margin_y);
            win.set_margin(Edge::Left, cfg.margin_x);
        }
        "bottom-left" => {
            win.set_anchor(Edge::Bottom, true);
            win.set_anchor(Edge::Left, true);
            win.set_margin(Edge::Bottom, cfg.margin_y);
            win.set_margin(Edge::Left, cfg.margin_x);
        }
        "bottom-right" => {
            win.set_anchor(Edge::Bottom, true);
            win.set_anchor(Edge::Right, true);
            win.set_margin(Edge::Bottom, cfg.margin_y);
            win.set_margin(Edge::Right, cfg.margin_x);
        }
        _ => {
            win.set_anchor(Edge::Top, true);
            win.set_anchor(Edge::Right, true);
            win.set_margin(Edge::Top, cfg.margin_y);
            win.set_margin(Edge::Right, cfg.margin_x);
        }
    }

    if let Some(display) = gdk::Display::default() {
        let want = cfg
            .monitor
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(want_conn) = want {
            let monitors = display.monitors();
            let mut found: Option<gdk::Monitor> = None;
            for i in 0..monitors.n_items() {
                if let Some(obj) = monitors.item(i)
                    && let Ok(mon) = obj.downcast::<gdk::Monitor>()
                    && mon
                        .connector()
                        .is_some_and(|c| c.eq_ignore_ascii_case(want_conn))
                {
                    found = Some(mon);
                    break;
                }
            }
            // Reset to None when configured monitor is disconnected/missing.
            win.set_monitor(found.as_ref());
        } else {
            win.set_monitor(None);
        }
    }
}

struct UiState {
    css_provider: CssProvider,
    win: ApplicationWindow,
    card: GtkBox,
    band: GtkBox,
    badge_lbl: Label,
    hint_lbl: Label,
    slot_lbl: Label,
    hist_prev_btn: Button,
    hist_lbl: Label,
    hist_next_btn: Button,
    vs_btn: Button,
    vs_lbl: Label,
    pin_btn: Button,
    sync_btn: Button,
    sync_lbl: Label,
    compact_btn: Button,
    plate: GtkBox,
    endcap_l: Image,
    endcap_r: Image,
    current_plate: &'static str,
    title_lbl: Label,
    base_lbl: Label,
    price_pill_btn: Button,
    price_pill_icon: Image,
    price_pill_lbl: Label,
    price_pill_warn: Image,
    props_lbl: Label,
    sub_lbl: Label,
    slot_tabs_box: GtkBox,
    blockers_box: GtkBox,
    kpi_box: GtkBox,
    nav_row: GtkBox,
    price_tab_btn: Option<Button>,
    body_box: GtkBox,
    footer_lbl: Label,
    hide_timer: Option<glib::SourceId>,
    hovered: bool,
    pinned: bool,
    compact: bool,
    syncing: bool,
    in_flight_equips: usize,
    active_tab: ActiveTab,
    auto_hide_ms: u32,
    history: VecDeque<Rc<ComparisonResult>>,
    history_index: usize,
    current_result: Option<Rc<ComparisonResult>>,
    selected_slot: usize,
    baseline_a: Option<(Rc<ComparisonResult>, usize)>,
    equipped_slot: Option<String>,
    status_override: Option<(String, bool)>,
    current_decision: Option<&'static str>,
    current_rarity: Option<String>,
    price_draft: Rc<RefCell<Option<(String, PriceDraft)>>>,
    action_tx: mpsc::Sender<UiAction>,
}

#[derive(Clone)]
pub struct OverlayUi {
    state: Rc<RefCell<UiState>>,
}

impl OverlayUi {
    pub fn build(app: &Application, cfg: &UiConfig, action_tx: mpsc::Sender<UiAction>) -> Self {
        // Warm the local-only official currency artwork cache (single background thread, once).
        assets::warm_cdn_icons();
        let provider = CssProvider::new();
        provider.load_from_data(&build_css(cfg));
        if let Some(display) = gdk::Display::default() {
            gtk4::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }

        let win = ApplicationWindow::builder()
            .application(app)
            .decorated(false)
            .resizable(false)
            .build();
        win.set_hide_on_close(true);

        if gtk4_layer_shell::is_supported() {
            win.init_layer_shell();
            win.set_layer(Layer::Overlay);
            win.set_namespace(Some("pob-compare-overlay"));
            win.set_keyboard_mode(KeyboardMode::None);
            win.set_exclusive_zone(-1);
        } else {
            eprintln!(
                "[ui] gtk4-layer-shell unsupported on this display/compositor; running without layer-shell"
            );
        }

        let card = GtkBox::new(Orientation::Vertical, 4);
        card.add_css_class("card");
        card.add_css_class("hud-card");
        apply_window_layout(&win, &card, cfg);

        // 1. Verdict band: [VERDICT  hint] ... [‹ 1/3 ›] [Slot] [⚔ VS] [pin] [⟳ Sync] [⊟] [×]
        let band = GtkBox::new(Orientation::Horizontal, 5);
        band.add_css_class("verdict-band");
        let badge_lbl = Label::new(Some("PoB 2"));
        badge_lbl.add_css_class("verdict");
        let hint_lbl = Label::new(Some(""));
        hint_lbl.add_css_class("verdict-hint");
        hint_lbl.set_valign(Align::Baseline);
        hint_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        hint_lbl.set_max_width_chars(24);
        badge_lbl.set_valign(Align::Baseline);
        let spacer = GtkBox::new(Orientation::Horizontal, 0);
        spacer.set_hexpand(true);

        let hist_prev_btn = Button::with_label("‹");
        hist_prev_btn.add_css_class("hist-btn");
        hist_prev_btn.set_valign(Align::Center);
        hist_prev_btn.set_tooltip_text(Some("Previous compared item"));
        hist_prev_btn.set_visible(false);

        let hist_lbl = Label::new(Some("1/1"));
        hist_lbl.add_css_class("hist-lbl");
        hist_lbl.set_valign(Align::Center);
        hist_lbl.set_visible(false);

        let hist_next_btn = Button::with_label("›");
        hist_next_btn.add_css_class("hist-btn");
        hist_next_btn.set_valign(Align::Center);
        hist_next_btn.set_tooltip_text(Some("Next compared item"));
        hist_next_btn.set_visible(false);

        let slot_lbl = Label::new(Some(""));
        slot_lbl.add_css_class("slot-name");

        let vs_btn = Button::new();
        let (vs_row, vs_lbl) = icon_label(ICON_VS, 13, "VS");
        vs_btn.set_child(Some(&vs_row));
        vs_btn.add_css_class("hdr-btn");
        vs_btn.set_valign(Align::Center);
        vs_btn.set_tooltip_text(Some(
            "Lock current item as Baseline A to diff against the next Ctrl+C item",
        ));

        let pin_btn = Button::new();
        pin_btn.set_child(Some(&icon_widget(ICON_PIN, 14)));
        pin_btn.add_css_class("hdr-btn");
        pin_btn.add_css_class("icon-only");
        pin_btn.set_valign(Align::Center);
        pin_btn.set_tooltip_text(Some("Pin HUD open (disable auto-hide & keep active tab)"));

        let sync_btn = Button::new();
        let (sync_row, sync_lbl) = icon_label(ICON_SYNC, 13, "Sync");
        sync_btn.set_child(Some(&sync_row));
        sync_btn.add_css_class("hdr-btn");
        sync_btn.set_valign(Align::Center);
        sync_btn.set_tooltip_text(Some("Sync live gear, gems & passives from PoE 2"));

        let compact_btn = Button::with_label(if cfg.compact_default { "⊞" } else { "⊟" });
        compact_btn.add_css_class("hdr-btn");
        compact_btn.set_valign(Align::Center);
        compact_btn.set_tooltip_text(Some("Toggle compact / detailed summary"));

        let close_btn = Button::with_label("×");
        close_btn.add_css_class("close-btn");
        close_btn.set_valign(Align::Center);

        band.append(&badge_lbl);
        band.append(&hint_lbl);
        band.append(&spacer);
        band.append(&hist_prev_btn);
        band.append(&hist_lbl);
        band.append(&hist_next_btn);
        band.append(&slot_lbl);
        band.append(&vs_btn);
        band.append(&pin_btn);
        band.append(&sync_btn);
        band.append(&compact_btn);
        band.append(&close_btn);
        card.append(&band);

        // 2. Item identity: PoE 2 Trade tooltip header plate [filigree  NAME / BASE  filigree]
        //    + clickable async price pill on one row, compact props line directly below
        let title_row = GtkBox::new(Orientation::Horizontal, 6);
        let plate = GtkBox::new(Orientation::Horizontal, 0);
        plate.add_css_class("header-plate");
        plate.add_css_class("plate-currency");
        plate.set_hexpand(true);
        let (cap_l, cap_r) = header_endcaps("currency");
        let endcap_l = icon_widget(cap_l, ENDCAP_PX_ONE_LINE);
        endcap_l.add_css_class("plate-endcap");
        endcap_l.set_valign(Align::Center);
        let endcap_r = icon_widget(cap_r, ENDCAP_PX_ONE_LINE);
        endcap_r.add_css_class("plate-endcap");
        endcap_r.set_valign(Align::Center);

        let title_col = GtkBox::new(Orientation::Vertical, 0);
        title_col.add_css_class("plate-title-col");
        title_col.set_hexpand(true);
        title_col.set_valign(Align::Center);
        let title_lbl = Label::new(None);
        title_lbl.set_xalign(0.5);
        title_lbl.set_justify(gtk4::Justification::Center);
        title_lbl.set_hexpand(true);
        title_lbl.set_wrap(true);
        title_lbl.set_max_width_chars(34);
        title_lbl.add_css_class("item-title");
        let base_lbl = Label::new(None);
        base_lbl.set_xalign(0.5);
        base_lbl.set_justify(gtk4::Justification::Center);
        base_lbl.set_hexpand(true);
        base_lbl.set_wrap(true);
        base_lbl.set_max_width_chars(34);
        base_lbl.add_css_class("item-title");
        base_lbl.add_css_class("item-base");
        base_lbl.set_visible(false);
        title_col.append(&title_lbl);
        title_col.append(&base_lbl);
        plate.append(&endcap_l);
        plate.append(&title_col);
        plate.append(&endcap_r);
        title_row.append(&plate);

        let price_pill_btn = Button::new();
        let pill_row = GtkBox::new(Orientation::Horizontal, 4);
        let price_pill_icon = icon_widget(ICON_PRICE, 14);
        price_pill_icon.set_valign(Align::Center);
        let price_pill_lbl = Label::new(None);
        price_pill_lbl.set_valign(Align::Center);
        let price_pill_warn = icon_widget(ICON_FIXER_WARN, 12);
        price_pill_warn.set_valign(Align::Center);
        price_pill_warn.set_visible(false);
        pill_row.append(&price_pill_icon);
        pill_row.append(&price_pill_lbl);
        pill_row.append(&price_pill_warn);
        price_pill_btn.set_child(Some(&pill_row));
        price_pill_btn.add_css_class("price-pill");
        price_pill_btn.set_hexpand(false);
        price_pill_btn.set_halign(Align::End);
        price_pill_btn.set_valign(Align::Center);
        price_pill_btn.set_visible(false);
        title_row.append(&price_pill_btn);
        card.append(&title_row);

        let props_lbl = Label::new(None);
        props_lbl.set_xalign(0.0);
        props_lbl.set_wrap(true);
        props_lbl.set_max_width_chars(64);
        props_lbl.add_css_class("item-props");
        props_lbl.set_visible(false);
        card.append(&props_lbl);

        let sub_lbl = Label::new(None);
        sub_lbl.set_xalign(0.0);
        sub_lbl.set_wrap(true);
        sub_lbl.set_max_width_chars(64);
        sub_lbl.add_css_class("subtitle");
        card.append(&sub_lbl);

        // 3. Multi-slot switcher (rings / weapon sets)
        let slot_tabs_box = GtkBox::new(Orientation::Horizontal, 5);
        slot_tabs_box.set_visible(false);
        card.append(&slot_tabs_box);

        // 4. Blockers (hidden unless something breaks)
        let blockers_box = GtkBox::new(Orientation::Vertical, 1);
        blockers_box.set_visible(false);
        card.append(&blockers_box);

        card.append(&ornate_divider());

        // 5. KPI strip (always visible)
        let kpi_box = GtkBox::new(Orientation::Horizontal, 0);
        kpi_box.add_css_class("kpi-strip");
        kpi_box.set_homogeneous(true);
        card.append(&kpi_box);

        // 6. Tabs + Equip
        let nav_row = GtkBox::new(Orientation::Horizontal, 2);
        nav_row.add_css_class("nav-row");
        card.append(&nav_row);

        // 7. Active tab body
        let body_box = GtkBox::new(Orientation::Vertical, 3);
        card.append(&body_box);

        // 8. Footer
        let footer_lbl = Label::new(Some("Hover to pause · Ctrl+C any item · × to close"));
        footer_lbl.set_xalign(0.0);
        footer_lbl.set_wrap(true);
        footer_lbl.set_max_width_chars(70);
        footer_lbl.add_css_class("footer");
        card.append(&footer_lbl);

        win.set_child(Some(&card));

        let ui = Self {
            state: Rc::new(RefCell::new(UiState {
                css_provider: provider,
                win: win.clone(),
                card,
                band,
                badge_lbl,
                hint_lbl,
                slot_lbl,
                hist_prev_btn: hist_prev_btn.clone(),
                hist_lbl,
                hist_next_btn: hist_next_btn.clone(),
                vs_btn: vs_btn.clone(),
                vs_lbl,
                pin_btn: pin_btn.clone(),
                sync_btn: sync_btn.clone(),
                sync_lbl,
                compact_btn: compact_btn.clone(),
                plate,
                endcap_l,
                endcap_r,
                current_plate: "currency",
                title_lbl,
                base_lbl,
                price_pill_btn: price_pill_btn.clone(),
                price_pill_icon,
                price_pill_lbl,
                price_pill_warn,
                props_lbl,
                sub_lbl,
                slot_tabs_box,
                blockers_box,
                kpi_box,
                nav_row,
                price_tab_btn: None,
                body_box,
                footer_lbl,
                hide_timer: None,
                hovered: false,
                pinned: false,
                compact: cfg.compact_default,
                syncing: false,
                in_flight_equips: 0,
                active_tab: ActiveTab::Summary,
                auto_hide_ms: cfg.auto_hide_ms.max(4000),
                history: VecDeque::with_capacity(HISTORY_CAP),
                history_index: 0,
                current_result: None,
                selected_slot: 0,
                baseline_a: None,
                equipped_slot: None,
                status_override: None,
                current_decision: None,
                current_rarity: None,
                price_draft: Rc::new(RefCell::new(None)),
                action_tx,
            })),
        };

        // Keep the daemon window alive across monitor unplug / DPMS / compositor close events.
        {
            let ui_c = ui.clone();
            win.connect_close_request(move |_| {
                ui_c.hide();
                glib::Propagation::Stop
            });
        }

        // Close button
        {
            let ui_c = ui.clone();
            close_btn.connect_clicked(move |_| ui_c.hide());
        }
        // History steppers
        {
            let ui_c = ui.clone();
            hist_prev_btn.connect_clicked(move |_| ui_c.step_history(-1));
        }
        {
            let ui_c = ui.clone();
            hist_next_btn.connect_clicked(move |_| ui_c.step_history(1));
        }
        // Baseline A vs B toggle
        {
            let ui_c = ui.clone();
            vs_btn.connect_clicked(move |_| ui_c.toggle_baseline_a());
        }
        // Pin toggle
        {
            let ui_c = ui.clone();
            pin_btn.connect_clicked(move |_| ui_c.toggle_pin());
        }
        // Sync button
        {
            let ui_c = ui.clone();
            sync_btn.connect_clicked(move |btn| {
                let tx = {
                    let mut st = ui_c.state.borrow_mut();
                    if st.syncing {
                        return;
                    }
                    st.syncing = true;
                    st.sync_lbl.set_text("Syncing…");
                    btn.set_sensitive(false);
                    st.action_tx.clone()
                };
                let _ = tx.send(UiAction::SyncNow);
            });
        }
        // Compact toggle
        {
            let ui_c = ui.clone();
            compact_btn.connect_clicked(move |_| ui_c.toggle_compact());
        }
        // Clickable async Price Pill: auto-pin HUD & jump to Price tab
        {
            let ui_c = ui.clone();
            price_pill_btn.connect_clicked(move |_| ui_c.open_price_tab_pinned());
        }
        // Hover to pause auto-hide
        let motion = EventControllerMotion::new();
        {
            let ui_e = ui.clone();
            motion.connect_enter(move |_, _, _| {
                let mut st = ui_e.state.borrow_mut();
                st.hovered = true;
                if let Some(id) = st.hide_timer.take() {
                    id.remove();
                }
            });
        }
        {
            let ui_l = ui.clone();
            motion.connect_leave(move |_| {
                let visible = {
                    let mut st = ui_l.state.borrow_mut();
                    st.hovered = false;
                    st.win.is_visible()
                };
                if visible {
                    ui_l.reset_hide_timer();
                }
            });
        }
        win.add_controller(motion);

        ui
    }

    pub fn hide(&self) {
        let win = {
            let mut st = self.state.borrow_mut();
            if let Some(id) = st.hide_timer.take() {
                id.remove();
            }
            st.hovered = false;
            st.win.clone()
        };
        win.set_visible(false);
    }

    pub fn reload_ui_config(&self, cfg: &UiConfig) {
        let (win, card) = {
            let mut st = self.state.borrow_mut();
            st.css_provider.load_from_data(&build_css(cfg));
            st.auto_hide_ms = cfg.auto_hide_ms.max(4000);
            (st.win.clone(), st.card.clone())
        };
        apply_window_layout(&win, &card, cfg);
    }

    pub fn toggle_pin(&self) {
        let pinned = {
            let mut st = self.state.borrow_mut();
            if !st.win.is_visible() {
                return;
            }
            st.pinned = !st.pinned;
            if st.pinned {
                st.pin_btn.add_css_class("active");
                if let Some(id) = st.hide_timer.take() {
                    id.remove();
                }
            } else {
                st.pin_btn.remove_css_class("active");
            }
            st.pinned
        };
        if !pinned {
            self.reset_hide_timer();
        }
    }

    pub fn toggle_compact(&self) {
        {
            let mut st = self.state.borrow_mut();
            if !st.win.is_visible() {
                return;
            }
            st.compact = !st.compact;
            st.compact_btn
                .set_label(if st.compact { "⊞" } else { "⊟" });
        }
        self.render_selected();
        self.reset_hide_timer();
    }

    fn clear_baseline_a(st: &mut UiState) -> bool {
        if st.baseline_a.take().is_some() {
            st.vs_btn.remove_css_class("vs-active");
            st.vs_lbl.set_text("VS");
            true
        } else {
            false
        }
    }

    fn toggle_baseline_a(&self) {
        let changed = {
            let mut st = self.state.borrow_mut();
            if !st.win.is_visible() {
                return;
            }
            if Self::clear_baseline_a(&mut st) {
                st.status_override = Some(("Baseline A cleared".to_string(), false));
                true
            } else if let Some(cur) = st.current_result.as_ref().cloned()
                && cur.ok
                && cur.waystone.is_none()
                && !cur.slots.is_empty()
            {
                let slot_idx = st.selected_slot.min(cur.slots.len() - 1);
                let name = item_display_name(&cur);
                st.baseline_a = Some((cur, slot_idx));
                st.vs_btn.add_css_class("vs-active");
                st.vs_lbl.set_text("VS ★");
                st.status_override = Some((
                    format!("Baseline A locked: {name} — Ctrl+C another item to compare"),
                    false,
                ));
                true
            } else {
                false
            }
        };
        if changed {
            self.render_selected();
            self.reset_hide_timer();
        }
    }

    pub fn step_tab(&self, delta: i32) {
        let should_rerender = {
            let mut st = self.state.borrow_mut();
            if !st.win.is_visible() {
                return;
            }
            let Some((is_price_only, is_waystone, is_error, has_price)) = st
                .current_result
                .as_ref()
                .map(|r| {
                    (
                        r.price_only,
                        r.waystone.is_some(),
                        !r.ok || r.slots.is_empty(),
                        r.price.is_some(),
                    )
                })
            else {
                return;
            };
            if is_price_only || ((is_waystone || is_error) && !has_price) {
                false
            } else if is_waystone || is_error {
                st.active_tab = if st.active_tab == ActiveTab::Price {
                    ActiveTab::Summary
                } else {
                    ActiveTab::Price
                };
                true
            } else {
                let cur = ALL_TABS
                    .iter()
                    .position(|&t| t == st.active_tab)
                    .unwrap_or(0) as i32;
                let next = (cur + delta).rem_euclid(ALL_TABS.len() as i32) as usize;
                st.active_tab = ALL_TABS[next];
                true
            }
        };
        if should_rerender {
            self.render_selected();
            self.reset_hide_timer();
        }
    }

    pub fn step_history(&self, delta: isize) {
        let changed = {
            let mut st = self.state.borrow_mut();
            if !st.win.is_visible() || st.history.len() <= 1 {
                false
            } else {
                let target = (st.history_index as isize + delta)
                    .clamp(0, (st.history.len() - 1) as isize) as usize;
                if target != st.history_index
                    && let Some(rc) = st.history.get(target).cloned()
                {
                    let prev_price_only = st.current_result.as_ref().is_some_and(|r| r.price_only);
                    let next_price_only = rc.price_only;
                    if !st.pinned && prev_price_only != next_price_only {
                        st.active_tab = if next_price_only {
                            ActiveTab::Price
                        } else {
                            ActiveTab::Summary
                        };
                    }
                    *st.price_draft.borrow_mut() = None;
                    st.history_index = target;
                    st.selected_slot = rc.best_slot_index;
                    st.current_result = Some(rc);
                    st.equipped_slot = None;
                    st.status_override = None;
                    true
                } else {
                    false
                }
            }
        };
        if changed {
            self.render_selected();
            self.reset_hide_timer();
        }
    }

    pub(crate) fn request_guide_stage(
        &self,
        index: usize,
        slots: Vec<String>,
        candidate_raw: String,
    ) {
        let tx = self.state.borrow().action_tx.clone();
        let _ = tx.send(UiAction::SetGuideStage {
            index,
            slots,
            candidate_raw,
        });
        self.reset_hide_timer();
    }

    pub(crate) fn open_price_tab_pinned(&self) {
        let should_rerender = {
            let mut st = self.state.borrow_mut();
            st.pinned = true;
            st.pin_btn.add_css_class("active");
            if let Some(id) = st.hide_timer.take() {
                id.remove();
            }
            st.active_tab = ActiveTab::Price;
            st.current_result.is_some()
        };
        if should_rerender {
            self.render_selected();
        }
    }

    pub(crate) fn request_price_item(
        &self,
        candidate_raw: String,
        options: PriceQueryOptions,
        persist_prefs: bool,
    ) {
        let (tx, should_rerender) = {
            let mut st = self.state.borrow_mut();
            let st = &mut *st;
            clear_other_history_loading(&mut st.history, &candidate_raw);
            let h_idx = st.history_index;
            let mut updated = false;

            if let Some(res_rc) = st.current_result.as_mut()
                && res_rc.candidate_raw == candidate_raw
            {
                let res_mut = Rc::make_mut(res_rc);
                let mut loading_est = res_mut.price.clone().unwrap_or_default();
                loading_est.loading = true;
                loading_est.error = None;
                loading_est.options = options.clone();
                if let Some(cf) = &options.custom_filters {
                    loading_est.active_filters = cf.clone();
                }
                res_mut.price = Some(loading_est);
                if let Some(slot_h) = st.history.get_mut(h_idx) {
                    *slot_h = Rc::clone(res_rc);
                }
                updated = true;
            }

            (st.action_tx.clone(), updated)
        };
        let _ = tx.send(UiAction::PriceItem {
            candidate_raw,
            options,
            persist_prefs,
        });
        if should_rerender {
            self.render_selected();
        }
        self.reset_hide_timer();
    }

    pub(crate) fn request_open_url(&self, url: String) {
        let tx = self.state.borrow().action_tx.clone();
        let _ = tx.send(UiAction::OpenUrl(url));
        self.reset_hide_timer();
    }

    pub(crate) fn request_cycle_sell_strictness(&self) {
        let tx = self.state.borrow().action_tx.clone();
        let _ = tx.send(UiAction::CycleSellStrictness);
        self.reset_hide_timer();
    }

    /// Live-updates the active dynamic wealth-calibrated `SELL!` threshold & hint across the
    /// current card and history (skipping `price_only` Currency/Market items) so 1-click
    /// strictness cycling reflects instantaneously.
    pub fn update_sell_policy(&self, threshold_ex: f64, hint: String, strictness: String) {
        let should_rerender = {
            let mut st = self.state.borrow_mut();
            for item in st.history.iter_mut() {
                if item.price_only {
                    continue;
                }
                let m = Rc::make_mut(item);
                m.sell_threshold_ex = Some(threshold_ex);
                m.sell_hint = Some(hint.clone());
                m.sell_strictness = Some(strictness.clone());
            }
            if let Some(cur) = st.current_result.as_mut() {
                if cur.price_only {
                    false
                } else {
                    let m = Rc::make_mut(cur);
                    m.sell_threshold_ex = Some(threshold_ex);
                    m.sell_hint = Some(hint);
                    m.sell_strictness = Some(strictness);
                    true
                }
            } else {
                false
            }
        };
        if should_rerender {
            self.render_selected();
        }
    }

    pub fn show_price_update(&self, candidate_raw: &str, estimate: PriceEstimate) {
        let should_rerender = {
            let mut st = self.state.borrow_mut();
            let st = &mut *st;
            let is_fresh_final = !estimate.loading;

            if !candidate_raw.is_empty() {
                if is_fresh_final {
                    let mut draft = st.price_draft.borrow_mut();
                    if draft
                        .as_ref()
                        .is_some_and(|(stored_raw, _)| stored_raw == candidate_raw)
                    {
                        *draft = None;
                    }
                }
                for hist_rc in st.history.iter_mut() {
                    if hist_rc.candidate_raw == candidate_raw {
                        Rc::make_mut(hist_rc).price = Some(estimate.clone());
                    }
                }
            }

            let h_idx = st.history_index;
            let matches_hist_cur = !candidate_raw.is_empty()
                && st
                    .history
                    .get(h_idx)
                    .is_some_and(|r| r.candidate_raw == candidate_raw);
            let matches_cur = !candidate_raw.is_empty()
                && st
                    .current_result
                    .as_ref()
                    .is_some_and(|r| r.candidate_raw == candidate_raw);

            if !matches_hist_cur && !matches_cur {
                false
            } else {
                if let Some(cur_rc) = st.current_result.as_mut() {
                    if matches_hist_cur
                        && let Some(h_rc) = st.history.get(h_idx)
                    {
                        *cur_rc = Rc::clone(h_rc);
                    } else {
                        Rc::make_mut(cur_rc).price = Some(estimate);
                    }
                }

                let Some(res) = st.current_result.as_ref().cloned() else {
                    return;
                };

                // SELL! eligibility always reflects the item's own build fit (`raw_eval`), never
                // a `[VS]` diff and never a locked future upgrade (`🔒`).
                let active_decision =
                    if !res.price_only && res.waystone.is_none() && !res.slots.is_empty() {
                        let idx = st.selected_slot.min(res.slots.len() - 1);
                        sell_decision_of(&res.slots[idx])
                    } else {
                        None
                    };

                Self::update_price_pill(st, &res, active_decision);
                Self::update_price_tab_sell_class(st, &res, active_decision);

                res.price_only
                    || st.active_tab == ActiveTab::Price
                    || (st.active_tab == ActiveTab::Summary && res.waystone.is_none())
            }
        };

        if should_rerender {
            self.render_selected();
        }
    }

    pub fn cancel_price_loading(&self, candidate_raw: &str) {
        if candidate_raw.is_empty() {
            return;
        }
        let should_rerender = {
            let mut st = self.state.borrow_mut();
            let st = &mut *st;
            let changed_current = cancel_loading_for_candidate(
                &mut st.history,
                st.history_index,
                &mut st.current_result,
                candidate_raw,
            );
            if !changed_current {
                false
            } else if let Some(res) = st.current_result.as_ref().cloned() {
                let active_decision =
                    if !res.price_only && res.waystone.is_none() && !res.slots.is_empty() {
                        let idx = st.selected_slot.min(res.slots.len() - 1);
                        sell_decision_of(&res.slots[idx])
                    } else {
                        None
                    };
                Self::update_price_pill(st, &res, active_decision);
                Self::update_price_tab_sell_class(st, &res, active_decision);
                res.price_only
                    || st.active_tab == ActiveTab::Price
                    || (st.active_tab == ActiveTab::Summary && res.waystone.is_none())
            } else {
                false
            }
        };
        if should_rerender {
            self.render_selected();
        }
    }

    pub fn notify_sync_done(&self, ok: bool, msg: &str, guide_progress: Option<GuideProgress>) {
        let should_rerender = {
            let mut st = self.state.borrow_mut();
            st.syncing = false;
            st.sync_lbl.set_text("Sync");
            st.sync_btn.set_sensitive(true);
            let cleared_baseline = if ok {
                Self::clear_baseline_a(&mut st)
            } else {
                false
            };
            st.status_override = Some((msg.to_string(), !ok));
            st.footer_lbl.remove_css_class("ok");
            st.footer_lbl.remove_css_class("err");
            st.footer_lbl.add_css_class(if ok { "ok" } else { "err" });
            st.footer_lbl.set_text(msg);
            if let Some(gp) = guide_progress {
                let st = &mut *st;
                let h_idx = st.history_index;
                if let Some(res_rc) = st.current_result.as_mut() {
                    Rc::make_mut(res_rc).guide_progress = Some(gp);
                    if let Some(slot_h) = st.history.get_mut(h_idx) {
                        *slot_h = Rc::clone(res_rc);
                    }
                }
            }
            st.current_result.is_some() && (st.active_tab == ActiveTab::Guide || cleared_baseline)
        };
        if should_rerender {
            self.render_selected();
        }
    }

    pub fn notify_equip_done(&self, ok: bool, msg: &str, item_raw: &str, slot: &str) {
        {
            let mut st = self.state.borrow_mut();
            st.in_flight_equips = st.in_flight_equips.saturating_sub(1);
            st.status_override = Some((msg.to_string(), !ok));
            if ok {
                Self::clear_baseline_a(&mut st);
            }
            let matches_current = st
                .current_result
                .as_ref()
                .is_some_and(|r| r.candidate_raw == item_raw);
            if ok && matches_current {
                st.equipped_slot = Some(slot.to_string());
            }
        }
        self.render_selected();
    }

    pub fn show_guide_update(
        &self,
        gp: GuideProgress,
        slot_matches: Vec<(String, Option<GuideItemMatch>)>,
        candidate_raw: &str,
    ) {
        {
            let mut st = self.state.borrow_mut();
            let st = &mut *st;
            let h_idx = st.history_index;

            if let Some(res_rc) = st.current_result.as_mut() {
                let res_mut = Rc::make_mut(res_rc);
                res_mut.guide_progress = Some(gp.clone());

                // Stale guide-update guard: only apply slot_matches when the displayed item
                // matches the candidate_raw that originated this request.
                if !candidate_raw.is_empty() && res_mut.candidate_raw == candidate_raw {
                    for (slot_name, gm) in &slot_matches {
                        if let Some(slot_eval) =
                            res_mut.slots.iter_mut().find(|s| s.slot == *slot_name)
                        {
                            slot_eval.guide_match = gm.clone();
                        }
                    }
                }
                if let Some(slot_h) = st.history.get_mut(h_idx) {
                    *slot_h = Rc::clone(res_rc);
                }
            }

            // If user already moved to another item, still apply the stage match to the
            // matching history entry if present.
            if !candidate_raw.is_empty() {
                for (i, hist_rc) in st.history.iter_mut().enumerate() {
                    if i == h_idx && st.current_result.is_some() {
                        continue;
                    }
                    if hist_rc.candidate_raw == candidate_raw {
                        let h_mut = Rc::make_mut(hist_rc);
                        h_mut.guide_progress = Some(gp.clone());
                        for (slot_name, gm) in &slot_matches {
                            if let Some(slot_eval) =
                                h_mut.slots.iter_mut().find(|s| s.slot == *slot_name)
                            {
                                slot_eval.guide_match = gm.clone();
                            }
                        }
                    }
                }
            }
        }
        self.render_selected();
        self.reset_hide_timer();
    }

    fn reset_hide_timer(&self) {
        let mut st = self.state.borrow_mut();
        if let Some(id) = st.hide_timer.take() {
            id.remove();
        }
        if st.hovered || st.pinned || !st.win.is_visible() {
            return;
        }
        let ms = st.auto_hide_ms;
        let ui_c = self.clone();
        let id = glib::timeout_add_local_once(
            std::time::Duration::from_millis(ms as u64),
            move || {
                let win_to_hide = {
                    let mut st2 = ui_c.state.borrow_mut();
                    st2.hide_timer = None;
                    if !st2.hovered && !st2.pinned {
                        st2.hovered = false;
                        Some(st2.win.clone())
                    } else {
                        None
                    }
                };
                if let Some(win) = win_to_hide {
                    win.set_visible(false);
                }
            },
        );
        st.hide_timer = Some(id);
    }

    pub fn show_result(&self, res: ComparisonResult) {
        let win = {
            let mut st = self.state.borrow_mut();
            if !st.win.is_visible() {
                st.hovered = false;
            }
            let rc = Rc::new(res);
            // Clear stale Baseline A whenever the build reloaded or switched to another build file.
            let clear_vs = st.baseline_a.as_ref().is_some_and(|(a_res, _)| {
                rc.reloaded_build
                    || (!rc.price_only
                        && !rc.build_file.is_empty()
                        && !a_res.build_file.is_empty()
                        && rc.build_file != a_res.build_file)
            });
            if clear_vs {
                Self::clear_baseline_a(&mut st);
            }
            // Clear PriceDraft when showing a different item or a fresh non-loading price.
            {
                let mut draft = st.price_draft.borrow_mut();
                let clear_draft = draft.as_ref().is_some_and(|(stored_raw, _)| {
                    *stored_raw != rc.candidate_raw
                        || rc.price.as_ref().is_some_and(|p| !p.loading)
                });
                if clear_draft {
                    *draft = None;
                }
            }
            clear_other_history_loading(&mut st.history, &rc.candidate_raw);
            let same_as_latest = st
                .history
                .back()
                .is_some_and(|prev| !rc.candidate_raw.is_empty() && prev.candidate_raw == rc.candidate_raw);
            if same_as_latest {
                if let Some(last) = st.history.back_mut() {
                    *last = Rc::clone(&rc);
                }
            } else {
                if st.history.len() >= HISTORY_CAP {
                    st.history.pop_front();
                }
                st.history.push_back(Rc::clone(&rc));
            }
            st.history_index = st.history.len().saturating_sub(1);
            st.selected_slot = rc.best_slot_index;
            st.equipped_slot = None;
            st.status_override = None;
            // Preserve active tab while pinned so users inspecting Breakdown/Full PoB/Guide/Price
            // can Ctrl+C multiple items without getting bounced back to Summary.
            if !st.pinned {
                st.active_tab = if rc.price_only {
                    ActiveTab::Price
                } else {
                    ActiveTab::Summary
                };
            }
            st.current_result = Some(rc);
            st.win.clone()
        };
        self.render_selected();
        if win.is_layer_window() {
            win.present();
        } else {
            win.set_visible(true);
        }
        self.reset_hide_timer();
    }

    fn set_decision_class(st: &mut UiState, decision: Option<&'static str>) {
        if st.current_decision == decision {
            return;
        }
        for c in DECISIONS {
            st.card.remove_css_class(c);
            st.band.remove_css_class(c);
            st.badge_lbl.remove_css_class(c);
        }
        if let Some(d) = decision {
            let cls = format!("d-{d}");
            st.card.add_css_class(&cls);
            st.band.add_css_class(&cls);
            st.badge_lbl.add_css_class(&cls);
        }
        st.current_decision = decision;
    }

    /// Swaps the ornate header plate accent (rarity-tinted band + matching endcap SVGs).
    fn set_plate_variant(st: &mut UiState, variant: &'static str) {
        if st.current_plate == variant {
            return;
        }
        for v in PLATE_VARIANTS {
            st.plate.remove_css_class(&format!("plate-{v}"));
        }
        st.plate.add_css_class(&format!("plate-{variant}"));
        let (l, r) = header_endcaps(variant);
        set_icon(&st.endcap_l, l);
        set_icon(&st.endcap_r, r);
        st.current_plate = variant;
    }

    /// Rarity-colored title + header plate accent (`plate_override` e.g. `waystone`).
    fn set_rarity_class(st: &mut UiState, rarity: &str, plate_override: Option<&'static str>) {
        Self::set_plate_variant(st, plate_override.unwrap_or_else(|| plate_variant(rarity)));
        let norm = match rarity.to_lowercase().as_str() {
            "unique" => Some("unique"),
            "rare" => Some("rare"),
            "magic" => Some("magic"),
            "currency" => Some("currency"),
            "gem" => Some("gem"),
            _ => None,
        };
        if st.current_rarity.as_deref() == norm {
            return;
        }
        for c in ["unique", "rare", "magic", "currency", "gem"] {
            st.title_lbl.remove_css_class(c);
            st.base_lbl.remove_css_class(c);
        }
        if let Some(cls) = norm {
            st.title_lbl.add_css_class(cls);
            st.base_lbl.add_css_class(cls);
        }
        st.current_rarity = norm.map(str::to_string);
    }

    /// PoE 2 Trade header text: stacked `NAME` over `BASE TYPE` (two-line plate) or a single
    /// centered line; endcap filigree scales with the plate height.
    fn set_title_lines(st: &mut UiState, name: &str, base: Option<&str>) {
        st.title_lbl.set_text(name);
        let base = base.map(str::trim).filter(|b| !b.is_empty());
        st.base_lbl.set_visible(base.is_some());
        st.base_lbl.set_text(base.unwrap_or(""));
        let px = if base.is_some() {
            st.plate.add_css_class("plate-two-line");
            ENDCAP_PX_TWO_LINE
        } else {
            st.plate.remove_css_class("plate-two-line");
            ENDCAP_PX_ONE_LINE
        };
        st.endcap_l.set_pixel_size(px);
        st.endcap_r.set_pixel_size(px);
    }

    fn update_price_tab_sell_class(
        st: &UiState,
        res: &ComparisonResult,
        active_decision: Option<&str>,
    ) {
        let Some(btn) = &st.price_tab_btn else {
            return;
        };
        let sell_thresh = res.sell_threshold_ex.unwrap_or(30.0);
        let is_sell = res.price.as_ref().is_some_and(|p| {
            is_sell_callout_threshold(res.price_only, active_decision, p, sell_thresh)
        });
        if is_sell {
            btn.add_css_class("tab-price-sell");
        } else {
            btn.remove_css_class("tab-price-sell");
        }
    }

    fn update_price_pill(
        st: &mut UiState,
        res: &ComparisonResult,
        active_decision: Option<&str>,
    ) {
        let Some(p) = &res.price else {
            st.price_pill_btn.set_visible(false);
            return;
        };

        st.price_pill_btn.set_visible(true);
        st.price_pill_btn.remove_css_class("price-sell");
        st.price_pill_btn.remove_css_class("price-loading");
        st.price_pill_btn.remove_css_class("price-miss");
        st.price_pill_warn.set_visible(false);

        if p.loading {
            st.price_pill_btn.add_css_class("price-loading");
            set_icon(&st.price_pill_icon, ICON_PRICE);
            st.price_pill_lbl.set_text("Pricing…");
            st.price_pill_btn.set_tooltip_text(Some(
                "Fetching PoE 2 Market valuation — click to pin & open Price tab",
            ));
            return;
        }

        if p.ok {
            let fair = format_price_ex(p.fair_ex, p.divine_ex_rate);
            let has_warn = p
                .fixer_warning
                .as_deref()
                .is_some_and(|w| !w.trim().is_empty());
            st.price_pill_warn.set_visible(has_warn);
            set_currency_orb(&st.price_pill_icon, p.fair_ex, p.divine_ex_rate);

            let sell_thresh = res.sell_threshold_ex.unwrap_or(30.0);
            if is_sell_callout_threshold(res.price_only, active_decision, p, sell_thresh) {
                st.price_pill_btn.add_css_class("price-sell");
                st.price_pill_lbl.set_text(&format!("SELL! ~{fair}"));
                let tip = match res.sell_hint.as_deref().filter(|s| !s.is_empty()) {
                    Some(h) => format!(
                        "Valuable item that doesn't fit your build ({h}) — click to pin & inspect comps!"
                    ),
                    None => "Valuable item that doesn't fit your build — click to pin & inspect comps before vendoring!".to_string(),
                };
                st.price_pill_btn.set_tooltip_text(Some(&tip));
            } else if has_price_spread(p.quick_sell_ex, p.fair_ex, p.patient_ex, p.divine_ex_rate)
            {
                let range = format_price_range(p.quick_sell_ex, p.patient_ex, p.divine_ex_rate);
                st.price_pill_lbl.set_text(&format!("{fair} ({range})"));
                st.price_pill_btn.set_tooltip_text(Some(
                    "Fair value (Q25–Q75 range) — click to pin & inspect distribution, filters & comps",
                ));
            } else if let Some(stack) = p.stack_size
                && stack > 1
            {
                let total = format_price_ex(p.fair_ex * stack as f64, p.divine_ex_rate);
                st.price_pill_lbl
                    .set_text(&format!("{fair} · {stack}× ≈ {total}"));
                st.price_pill_btn.set_tooltip_text(Some(
                    "Unit & stack market price — click to pin & inspect details",
                ));
            } else {
                st.price_pill_lbl.set_text(&fair);
                st.price_pill_btn.set_tooltip_text(Some(
                    "Estimated market value — click to pin & inspect distribution, filters & comps",
                ));
            }
        } else {
            st.price_pill_btn.add_css_class("price-miss");
            set_icon(&st.price_pill_icon, ICON_PRICE);
            st.price_pill_lbl.set_text("Price ?");
            st.price_pill_btn.set_tooltip_text(Some(
                p.error
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("No exact match — click to tweak filters or open on Trade"),
            ));
        }
    }

    fn render_footer(
        st: &mut UiState,
        res: &ComparisonResult,
        status_override: Option<(String, bool)>,
    ) {
        st.footer_lbl.remove_css_class("ok");
        st.footer_lbl.remove_css_class("err");
        if let Some((msg, is_err)) = status_override {
            st.footer_lbl
                .add_css_class(if is_err { "err" } else { "ok" });
            st.footer_lbl.set_text(&msg);
        } else if res.price_only {
            let mut parts: Vec<String> = vec!["Market Check".to_string()];
            if let Some(p) = &res.price {
                if !p.league.is_empty() {
                    parts.push(p.league.clone());
                }
                if p.divine_ex_rate.is_finite() && p.divine_ex_rate > 0.0 {
                    parts.push(format!("1 Div ≈ {:.0} Ex", p.divine_ex_rate.round()));
                }
            }
            parts.push("Hover to pause · × to close".to_string());
            st.footer_lbl.set_text(&parts.join(" · "));
        } else if res.build_name.is_empty() && res.character.level == 0 {
            let sync_txt = if res.sync_info.last_sync_status.is_empty() {
                String::new()
            } else {
                format!(" · {}", res.sync_info.last_sync_status)
            };
            st.footer_lbl.set_text(&format!(
                "Ctrl+C any item to retry · {:.0} ms{sync_txt}",
                res.elapsed_ms
            ));
        } else {
            let class_lbl = match res.character.ascend_class_name.as_deref() {
                Some(a) if !a.is_empty() && a != "None" => a,
                _ => &res.character.class_name,
            };
            let sync_txt = if res.sync_info.last_sync_status.is_empty() {
                String::new()
            } else {
                format!(" · {}", res.sync_info.last_sync_status)
            };
            st.footer_lbl.set_text(&format!(
                "{} · Lv {} {class_lbl} · {} · {:.0} ms{sync_txt}",
                res.build_name, res.character.level, res.preset_name, res.elapsed_ms
            ));
        }
    }

    fn render_selected(&self) {
        let (
            res,
            idx,
            active_tab,
            compact,
            syncing,
            equipping,
            equipped_slot,
            status_override,
            hist_idx,
            hist_len,
            baseline_a,
            price_draft,
        ) = {
            let st = self.state.borrow();
            let Some(r) = st.current_result.clone() else {
                return;
            };
            (
                r,
                st.selected_slot,
                st.active_tab,
                st.compact,
                st.syncing,
                st.in_flight_equips > 0,
                st.equipped_slot.clone(),
                st.status_override.clone(),
                st.history_index,
                st.history.len(),
                st.baseline_a.clone(),
                Rc::clone(&st.price_draft),
            )
        };

        let mut st = self.state.borrow_mut();

        // Sync button reflects live syncing state (never clobber in-flight indicator)
        if syncing {
            st.sync_lbl.set_text("Syncing…");
            st.sync_btn.set_sensitive(false);
        } else {
            st.sync_lbl.set_text("Sync");
            st.sync_btn.set_sensitive(true);
        }

        // VS baseline button state
        if baseline_a.is_some() {
            st.vs_btn.add_css_class("vs-active");
            st.vs_lbl.set_text("VS ★");
        } else {
            st.vs_btn.remove_css_class("vs-active");
            st.vs_lbl.set_text("VS");
        }

        // History steppers
        let show_hist = hist_len > 1;
        st.hist_prev_btn.set_visible(show_hist);
        st.hist_lbl.set_visible(show_hist);
        st.hist_next_btn.set_visible(show_hist);
        if show_hist {
            st.hist_lbl
                .set_text(&format!("{}/{}", hist_idx + 1, hist_len));
            st.hist_prev_btn.set_sensitive(hist_idx > 0);
            st.hist_next_btn.set_sensitive(hist_idx + 1 < hist_len);
        }

        // ── Instant Waystone Risk Card ──
        if let Some(ws) = &res.waystone {
            let ws_dec = match ws.decision.as_str() {
                "good" => "good",
                "analyze" => "analyze",
                "bad" => "bad",
                _ => "unusable",
            };
            Self::set_decision_class(&mut st, Some(ws_dec));
            let ws_badge = match (ws_dec, ws.verdict.as_str()) {
                (_, v) if v.starts_with('▲') || v.starts_with('◆') || v.starts_with('✕') => {
                    v.to_string()
                }
                ("good", v) if !v.is_empty() => format!("▲ {v}"),
                ("analyze", v) if !v.is_empty() => format!("◆ {v}"),
                (_, v) if !v.is_empty() => format!("✕ {v}"),
                ("good", _) => "▲ SAFE TO RUN".to_string(),
                ("analyze", _) => "◆ CAUTION".to_string(),
                _ => "✕ BRICK / REROLL".to_string(),
            };
            st.badge_lbl.set_text(&ws_badge);
            st.hint_lbl.set_text(match ws_dec {
                "good" => "safe map",
                "analyze" => "check mods",
                _ => "reroll",
            });
            st.slot_lbl.set_visible(true);
            st.slot_lbl.set_text(&format!("T{} WAYSTONE", ws.tier));
            st.vs_btn.set_visible(baseline_a.is_some());

            let ws_title = if !ws.name.is_empty() {
                ws.name.clone()
            } else {
                item_display_name(&res)
            };
            Self::set_title_lines(&mut st, &ws_title, None);
            Self::set_rarity_class(&mut st, &res.item_header.rarity, Some("waystone"));
            Self::update_price_pill(&mut st, &res, None);

            st.props_lbl.set_visible(true);
            st.props_lbl.set_text(&format!(
                "Area Lv {} · Rarity +{}% · Pack +{}% · Drop +{}%",
                ws.area_level, ws.item_rarity_pct, ws.pack_size_pct, ws.waystone_drop_pct
            ));

            st.sub_lbl.remove_css_class("vs-diff");
            st.sub_lbl.set_visible(true);
            st.sub_lbl
                .set_text(&format!("Waystone Risk Scan · {} mods", ws.mods.len()));

            clear_box(&st.slot_tabs_box);
            st.slot_tabs_box.set_visible(false);
            clear_box(&st.blockers_box);
            st.blockers_box.set_visible(false);
            st.price_tab_btn = None;
            clear_box(&st.nav_row);
            if res.price.is_some() {
                st.nav_row.set_visible(true);
                let ws_tab_active = active_tab != ActiveTab::Price;
                for (tab_id, label, is_active) in [
                    (ActiveTab::Summary, "Waystone", ws_tab_active),
                    (ActiveTab::Price, "Price", !ws_tab_active),
                ] {
                    let b = if tab_id == ActiveTab::Price {
                        icon_button(ICON_PRICE, 12, label)
                    } else {
                        Button::with_label(label)
                    };
                    b.add_css_class("tab-btn");
                    if is_active {
                        b.add_css_class("active");
                    }
                    let ui_c = self.clone();
                    b.connect_clicked(move |_| {
                        ui_c.state.borrow_mut().active_tab = tab_id;
                        ui_c.render_selected();
                        ui_c.reset_hide_timer();
                    });
                    st.nav_row.append(&b);
                }
            } else {
                st.nav_row.set_visible(false);
            }

            clear_box(&st.kpi_box);
            build_waystone_kpis(&st.kpi_box, ws);

            clear_box(&st.body_box);
            if res.price.is_some() && active_tab == ActiveTab::Price {
                build_price_body(
                    &st.body_box,
                    &res,
                    self.clone(),
                    Rc::clone(&price_draft),
                    true,
                    false,
                );
            } else {
                build_waystone_body(&st.body_box, ws, compact);
            }

            Self::render_footer(&mut st, &res, status_override);
            return;
        }

        // ── Price-Only Market Card (Currency / Runes / Essences / Gems / Uniques) ──
        if res.price_only {
            let valuable = res.price.as_ref().is_some_and(|p| {
                p.ok && !p.loading
                    && (p.fair_ex >= 20.0
                        || p.stack_size
                            .is_some_and(|s| s > 1 && p.fair_ex * s as f64 >= 20.0))
            });
            Self::set_decision_class(&mut st, Some(if valuable { "good" } else { "analyze" }));
            st.badge_lbl.set_text("MARKET");
            let hint_txt = match &res.price {
                Some(p) if p.loading => "pricing…",
                Some(p) if p.ok && valuable => "valuable",
                Some(p) if p.ok => "market price",
                Some(_) => "check trade",
                None => "market",
            };
            st.hint_lbl.set_text(hint_txt);

            let cat = if !res.item_header.item_class.trim().is_empty() {
                res.item_header.item_class.trim().to_uppercase()
            } else if !res.item_header.rarity.trim().is_empty() {
                res.item_header.rarity.trim().to_uppercase()
            } else if let Some(p) = &res.price
                && !p.rarity.trim().is_empty()
            {
                p.rarity.trim().to_uppercase()
            } else {
                "MARKET".to_string()
            };
            st.slot_lbl.set_visible(true);
            st.slot_lbl.set_text(&cat);
            st.vs_btn.set_visible(baseline_a.is_some());

            let (disp_name, disp_base) = item_title_lines(&res);
            let (title, base) = if !disp_name.trim().is_empty() {
                (disp_name, disp_base)
            } else if let Some(p) = &res.price
                && !p.item_name.trim().is_empty()
            {
                (p.item_name.clone(), None)
            } else {
                ("Market Item".to_string(), None)
            };
            Self::set_title_lines(&mut st, &title, base.as_deref());

            let rarity_str = if !res.item_header.rarity.is_empty() {
                res.item_header.rarity.as_str()
            } else {
                res.price.as_ref().map_or("", |p| p.rarity.as_str())
            };
            Self::set_rarity_class(&mut st, rarity_str, None);
            Self::update_price_pill(&mut st, &res, None);

            let mut prop_parts: Vec<String> = Vec::new();
            if !rarity_str.is_empty() {
                prop_parts.push(rarity_str.to_string());
            }
            if !res.item_header.item_class.is_empty()
                && !res
                    .item_header
                    .item_class
                    .eq_ignore_ascii_case(rarity_str)
            {
                prop_parts.push(res.item_header.item_class.clone());
            }
            if let Some(p) = &res.price {
                if let Some(stack) = p.stack_size
                    && stack > 1
                {
                    prop_parts.push(format!("Stack: {stack}×"));
                }
                if !p.league.is_empty() {
                    prop_parts.push(p.league.clone());
                }
            }
            if res.item_meta.props.item_level > 0 {
                prop_parts.push(format!("iLv {}", res.item_meta.props.item_level));
            }
            if res.item_meta.props.corrupted {
                prop_parts.push("Corrupted".to_string());
            }
            st.props_lbl.set_visible(!prop_parts.is_empty());
            st.props_lbl.set_text(&prop_parts.join(" · "));

            st.sub_lbl.remove_css_class("vs-diff");
            let sub_txt = match &res.price {
                Some(p) if p.loading => "Checking live PoE 2 Market rates…".to_string(),
                Some(p) if p.ok => {
                    let mut sp = Vec::new();
                    if !p.source.is_empty() {
                        sp.push(format!("Source: {}", p.source));
                    }
                    if let Some(trend) = p.trend_7d_pct
                        && trend.is_finite()
                    {
                        sp.push(format!("7d {}", fmt_pct(trend)));
                    }
                    if p.divine_ex_rate.is_finite() && p.divine_ex_rate > 0.0 {
                        sp.push(format!("1 Div ≈ {:.0} Ex", p.divine_ex_rate.round()));
                    }
                    sp.join(" · ")
                }
                Some(p) => p
                    .error
                    .clone()
                    .unwrap_or_else(|| "No direct market quote found".to_string()),
                None => "Price-only market item".to_string(),
            };
            st.sub_lbl.set_visible(!sub_txt.is_empty());
            st.sub_lbl.set_text(&sub_txt);

            clear_box(&st.slot_tabs_box);
            st.slot_tabs_box.set_visible(false);
            clear_box(&st.blockers_box);
            st.blockers_box.set_visible(false);

            clear_box(&st.kpi_box);
            if let Some(p) = &res.price {
                build_price_kpis(&st.kpi_box, p);
            }

            // Hide PoB-only tabs (Breakdown, Full PoB, Guide) & Equip button cleanly
            st.price_tab_btn = None;
            clear_box(&st.nav_row);
            let show_nav = res.price.as_ref().is_some_and(|p| {
                !p.histogram.is_empty() || !p.comps.is_empty() || !p.active_filters.is_empty()
            });
            if show_nav {
                st.nav_row.set_visible(true);
                let pb = icon_button(ICON_PRICE, 12, "Price");
                pb.add_css_class("tab-btn");
                pb.add_css_class("active");
                st.nav_row.append(&pb);
            } else {
                st.nav_row.set_visible(false);
            }

            clear_box(&st.body_box);
            build_price_body(
                &st.body_box,
                &res,
                self.clone(),
                Rc::clone(&price_draft),
                false,
                compact,
            );

            Self::render_footer(&mut st, &res, status_override);
            return;
        }

        // ── Error fallback ──
        if !res.ok || res.slots.is_empty() {
            Self::set_decision_class(&mut st, Some("unusable"));
            Self::set_rarity_class(&mut st, "", None);
            Self::update_price_pill(&mut st, &res, None);
            st.badge_lbl.set_text("PoB 2 ERROR");
            st.hint_lbl.set_text("");
            st.slot_lbl.set_visible(false);
            st.vs_btn.set_visible(baseline_a.is_some());
            Self::set_title_lines(&mut st, "Could not compare item", None);
            st.props_lbl.set_visible(false);
            st.sub_lbl.remove_css_class("vs-diff");
            st.sub_lbl.set_visible(true);
            st.sub_lbl
                .set_text(res.error.as_deref().unwrap_or("Unknown error"));
            clear_box(&st.kpi_box);
            st.price_tab_btn = None;
            clear_box(&st.nav_row);
            if res.price.is_some() {
                st.nav_row.set_visible(true);
                let err_tab_active = active_tab != ActiveTab::Price;
                for (tab_id, label, is_active) in [
                    (ActiveTab::Summary, "Error", err_tab_active),
                    (ActiveTab::Price, "Price", !err_tab_active),
                ] {
                    let b = if tab_id == ActiveTab::Price {
                        icon_button(ICON_PRICE, 12, label)
                    } else {
                        Button::with_label(label)
                    };
                    b.add_css_class("tab-btn");
                    if is_active {
                        b.add_css_class("active");
                    }
                    let ui_c = self.clone();
                    b.connect_clicked(move |_| {
                        ui_c.state.borrow_mut().active_tab = tab_id;
                        ui_c.render_selected();
                        ui_c.reset_hide_timer();
                    });
                    st.nav_row.append(&b);
                }
            } else {
                st.nav_row.set_visible(false);
            }
            clear_box(&st.blockers_box);
            st.blockers_box.set_visible(false);
            clear_box(&st.slot_tabs_box);
            st.slot_tabs_box.set_visible(false);
            clear_box(&st.body_box);
            if res.price.is_some() && active_tab == ActiveTab::Price {
                build_price_body(
                    &st.body_box,
                    &res,
                    self.clone(),
                    Rc::clone(&price_draft),
                    true,
                    false,
                );
            }
            Self::render_footer(&mut st, &res, status_override);
            return;
        }

        // ── Equipment comparison (with optional Pin A vs Compare B diff) ──
        st.vs_btn.set_visible(true);
        st.nav_row.set_visible(true);
        st.sub_lbl.set_visible(true);

        enum VsMode<'a> {
            None,
            Active {
                a_name: String,
                a_res: &'a ComparisonResult,
                eval_a: &'a SlotEvaluation,
            },
            Incompatible {
                a_slot: String,
                a_family: String,
            },
        }

        let clamped_idx = idx.min(res.slots.len() - 1);
        let raw_eval = &res.slots[clamped_idx];
        let (effective_eval, vs_mode): (Cow<'_, SlotEvaluation>, VsMode<'_>) =
            if let Some((ref a_res, a_slot_idx)) = baseline_a
                && !res.candidate_raw.is_empty()
                && res.candidate_raw != a_res.candidate_raw
                && !a_res.slots.is_empty()
            {
                let pinned_a = &a_res.slots[a_slot_idx.min(a_res.slots.len() - 1)];
                let matched_a = a_res
                    .slots
                    .iter()
                    .find(|sa| sa.slot.eq_ignore_ascii_case(&raw_eval.slot))
                    .or_else(|| {
                        slots_compatible(&pinned_a.slot, &raw_eval.slot).then_some(pinned_a)
                    });
                if let Some(eval_a) = matched_a {
                    let a_name = item_display_name(a_res);
                    (
                        Cow::Owned(diff_eval_vs_baseline(raw_eval, eval_a, &a_name)),
                        VsMode::Active {
                            a_name,
                            a_res: a_res.as_ref(),
                            eval_a,
                        },
                    )
                } else {
                    (
                        Cow::Borrowed(raw_eval),
                        VsMode::Incompatible {
                            a_slot: pinned_a.slot.clone(),
                            a_family: slot_family(&pinned_a.slot).to_string(),
                        },
                    )
                }
            } else {
                (Cow::Borrowed(raw_eval), VsMode::None)
            };
        let eval: &SlotEvaluation = effective_eval.as_ref();
        let raw_decision = canonical_decision(raw_eval);
        let raw_sell_decision = sell_decision_of(raw_eval);

        // ── 1. Verdict band (PoB-Mechanics Multi-Axis Tiering when available) ──
        if matches!(vs_mode, VsMode::Active { .. }) {
            let vs_dec = decision_of(eval);
            Self::set_decision_class(&mut st, Some(vs_dec));
            st.badge_lbl.set_text(&eval.badge);
            st.hint_lbl.set_text(match vs_dec {
                "good" => "B beats A",
                "analyze" => "close vs A",
                "bad" => "keep A",
                _ => "skip",
            });
        } else if let Some(tr) = &eval.tier_report {
            let vis_dec = visual_decision(eval);
            Self::set_decision_class(&mut st, Some(vis_dec));
            st.badge_lbl.set_text(&tr.label);
            if let Some(note) = tr.tradeoff_note.as_deref().filter(|s| !s.is_empty()) {
                st.hint_lbl.set_text(note);
            } else if tr.label.starts_with('🔒') {
                st.hint_lbl.set_text("stash for later");
            } else {
                st.hint_lbl.set_text(match tr.tier_code.as_str() {
                    "U4" | "U3" | "U2" => "equip now",
                    "U1" | "SIDE" => "worth a look",
                    "D1" | "D2" | "D3" => "vendor",
                    _ => "skip",
                });
            }
        } else {
            let dec = decision_of(eval);
            Self::set_decision_class(&mut st, Some(dec));
            st.badge_lbl.set_text(&eval.badge);
            st.hint_lbl.set_text(match dec {
                "good" => "equip now",
                "analyze" => "worth a look",
                "bad" => "vendor",
                _ => "skip",
            });
        }
        st.slot_lbl.set_visible(true);
        st.slot_lbl.set_text(&eval.slot.to_uppercase());

        // ── 2. Item identity (rarity colored, PoE 2 Trade tooltip header) ──
        let (title_name, title_base) = item_title_lines(&res);
        Self::set_title_lines(&mut st, &title_name, title_base.as_deref());
        Self::set_rarity_class(&mut st, &res.item_header.rarity, None);
        Self::update_price_pill(&mut st, &res, raw_sell_decision);

        let mut prop_parts = Vec::new();
        let p = &res.item_meta.props;
        if p.total_dps >= 1.0 {
            prop_parts.push(format!("{:.0} DPS", p.total_dps));
        }
        if p.armour >= 1.0 {
            prop_parts.push(format!("{:.0} AR", p.armour));
        }
        if p.evasion >= 1.0 {
            prop_parts.push(format!("{:.0} EV", p.evasion));
        }
        if p.energy_shield >= 1.0 {
            prop_parts.push(format!("{:.0} ES", p.energy_shield));
        }
        if p.block_chance >= 1.0 {
            prop_parts.push(format!("{:.0}% Blk", p.block_chance));
        }
        if res.item_meta.req_level > 0 {
            prop_parts.push(format!("Lv {}", res.item_meta.req_level));
        }
        if !p.corrupted {
            if let (Some(op), Some(os)) = (p.open_prefixes, p.open_suffixes)
                && (op > 0 || os > 0)
            {
                prop_parts.push(format!("{op}P/{os}S open"));
            }
            if p.empty_sockets > 0 {
                prop_parts.push(if p.empty_sockets == 1 {
                    "1 empty socket".to_string()
                } else {
                    format!("{} empty sockets", p.empty_sockets)
                });
            }
        }
        if p.quality > 0 {
            prop_parts.push(format!("Q{}", p.quality));
        } else if !p.corrupted
            && (p.total_dps >= 1.0
                || p.armour >= 1.0
                || p.evasion >= 1.0
                || p.energy_shield >= 1.0)
        {
            prop_parts.push("Q0".to_string());
        }
        if p.item_level > 0 {
            prop_parts.push(format!("iLv {}", p.item_level));
        }
        if p.corrupted {
            prop_parts.push("Corrupted".to_string());
        }
        st.props_lbl.set_visible(!prop_parts.is_empty());
        st.props_lbl.set_text(&prop_parts.join(" · "));

        let eq_disp = || match (eval.unequips_offhand.as_deref(), eval.equipped_name.as_str()) {
            (Some(off), "" | "(empty)") => format!("replaces {off} (offhand)"),
            (Some(off), eq) => format!("replaces {eq} + {off}"),
            (None, "" | "(empty)") => "replaces nothing — empty slot".to_string(),
            (None, eq) => format!("replaces {eq}"),
        };
        match &vs_mode {
            VsMode::Active { a_name, .. } => {
                st.sub_lbl.add_css_class("vs-diff");
                st.sub_lbl
                    .set_text(&format!("vs Baseline A: {a_name} (B − A diff)"));
            }
            VsMode::Incompatible { a_slot, a_family } => {
                st.sub_lbl.remove_css_class("vs-diff");
                st.sub_lbl.set_text(&format!(
                    "{} · Pinned A ({a_slot}) — copy another {a_family} to compare",
                    eq_disp()
                ));
            }
            VsMode::None => {
                st.sub_lbl.remove_css_class("vs-diff");
                st.sub_lbl.set_text(&eq_disp());
            }
        }

        // ── 3. Multi-slot switcher ──
        clear_box(&st.slot_tabs_box);
        if res.slots.len() > 1 {
            st.slot_tabs_box.set_visible(true);
            for (i, s) in res.slots.iter().enumerate() {
                let star = if i == res.best_slot_index { "★ " } else { "" };
                let slot_dps_pct = if let VsMode::Active { a_res, eval_a, .. } = &vs_mode {
                    let slot_a = a_res
                        .slots
                        .iter()
                        .find(|sa| sa.slot.eq_ignore_ascii_case(&s.slot))
                        .unwrap_or(eval_a);
                    pct_delta(slot_a.deltas.new_dps, s.deltas.new_dps)
                } else {
                    s.deltas.dps_pct
                };
                let dps_tag = if slot_dps_pct.abs() >= 0.5 {
                    format!("  {}", fmt_pct(slot_dps_pct))
                } else {
                    String::new()
                };
                let btn = Button::with_label(&format!("{star}{}{dps_tag}", s.slot));
                btn.add_css_class("slot-tab");
                if i == clamped_idx {
                    btn.add_css_class("active");
                }
                let ui_c = self.clone();
                btn.connect_clicked(move |_| {
                    ui_c.state.borrow_mut().selected_slot = i;
                    ui_c.render_selected();
                    ui_c.reset_hide_timer();
                });
                st.slot_tabs_box.append(&btn);
            }
        } else {
            st.slot_tabs_box.set_visible(false);
        }

        // ── 4. Blockers ──
        clear_box(&st.blockers_box);
        if eval.blockers.is_empty() {
            st.blockers_box.set_visible(false);
        } else {
            st.blockers_box.set_visible(true);
            for b in eval.blockers.iter().take(3) {
                let (txt, hard) = match b.strip_prefix('!') {
                    Some(rest) => (format!("✕  {rest}"), true),
                    None => (format!("⚠  {b}"), false),
                };
                let l = Label::new(Some(&txt));
                l.set_xalign(0.0);
                l.set_wrap(true);
                l.set_max_width_chars(64);
                l.add_css_class("blocker");
                if hard {
                    l.add_css_class("hard");
                }
                st.blockers_box.append(&l);
            }
        }

        // ── 5. KPI strip ──
        clear_box(&st.kpi_box);
        build_hero_kpis(&st.kpi_box, eval);

        // ── 6. Tabs + Equip ──
        st.price_tab_btn = None;
        clear_box(&st.nav_row);
        let sell_thresh = res.sell_threshold_ex.unwrap_or(30.0);
        let is_sell = res.price.as_ref().is_some_and(|p| {
            is_sell_callout_threshold(false, raw_sell_decision, p, sell_thresh)
        });
        let tabs = [
            (ActiveTab::Summary, "Summary"),
            (ActiveTab::Breakdown, "Breakdown"),
            (ActiveTab::FullPob, "Full PoB"),
            (
                ActiveTab::Guide,
                if res.guide_progress.is_some() {
                    "Guide ★"
                } else {
                    "Guide"
                },
            ),
            (ActiveTab::Price, "Price"),
        ];
        for (tab_id, label) in tabs {
            let b = if tab_id == ActiveTab::Price {
                icon_button(ICON_PRICE, 12, label)
            } else {
                Button::with_label(label)
            };
            b.add_css_class("tab-btn");
            if active_tab == tab_id {
                b.add_css_class("active");
            }
            if tab_id == ActiveTab::Price {
                if is_sell {
                    b.add_css_class("tab-price-sell");
                }
                st.price_tab_btn = Some(b.clone());
            }
            let ui_c = self.clone();
            b.connect_clicked(move |_| {
                ui_c.state.borrow_mut().active_tab = tab_id;
                ui_c.render_selected();
                ui_c.reset_hide_timer();
            });
            st.nav_row.append(&b);
        }
        let nav_sp = GtkBox::new(Orientation::Horizontal, 0);
        nav_sp.set_hexpand(true);
        st.nav_row.append(&nav_sp);

        let is_equipped_here = equipped_slot.as_deref() == Some(eval.slot.as_str());
        let eq_label = if equipping {
            "Equipping…".to_string()
        } else if is_equipped_here {
            "✓ Equipped".to_string()
        } else {
            format!("Equip {}", eval.slot)
        };
        let eq_btn = Button::with_label(&eq_label);
        eq_btn.add_css_class("equip-btn");
        eq_btn.set_valign(Align::Center);
        eq_btn.set_sensitive(!equipping && !is_equipped_here);
        if is_equipped_here {
            eq_btn.add_css_class("done");
        } else if raw_decision == "good" {
            eq_btn.add_css_class("primary");
        }
        eq_btn.set_tooltip_text(Some(
            "Equip this item in PoB 2 & update your saved build XML immediately",
        ));
        {
            let ui_c = self.clone();
            let raw = res.candidate_raw.clone();
            let slot_name = eval.slot.clone();
            eq_btn.connect_clicked(move |btn| {
                let tx = {
                    let mut st_b = ui_c.state.borrow_mut();
                    if st_b.in_flight_equips > 0 {
                        return;
                    }
                    st_b.in_flight_equips += 1;
                    btn.set_label("Equipping…");
                    btn.set_sensitive(false);
                    st_b.action_tx.clone()
                };
                let _ = tx.send(UiAction::Equip {
                    item_text: raw.clone(),
                    slot: slot_name.clone(),
                });
            });
        }
        st.nav_row.append(&eq_btn);

        // ── 7. Body ──
        clear_box(&st.body_box);
        match active_tab {
            ActiveTab::Summary => build_summary_body(
                &st.body_box,
                eval,
                raw_sell_decision,
                res.price.as_ref(),
                res.sell_threshold_ex.unwrap_or(30.0),
                res.sell_hint.as_deref(),
                compact,
                self.clone(),
            ),
            ActiveTab::Breakdown => build_breakdown_body(&st.body_box, &res, eval),
            ActiveTab::FullPob => build_full_pob_body(&st.body_box, eval),
            ActiveTab::Guide => build_guide_body(&st.body_box, &res, eval, self.clone()),
            ActiveTab::Price => build_price_body(
                &st.body_box,
                &res,
                self.clone(),
                Rc::clone(&price_draft),
                true,
                false,
            ),
        }

        // ── 8. Footer: preserve live action status or show build context + timing ──
        Self::render_footer(&mut st, &res, status_override);
    }
}

/// Clears `price.loading` on any *other* history entry whose `candidate_raw` differs from
/// `keep_candidate_raw` whenever a new single-flight price request or shown item supersedes it.
fn clear_other_history_loading(
    history: &mut VecDeque<Rc<ComparisonResult>>,
    keep_candidate_raw: &str,
) {
    for hist_rc in history.iter_mut() {
        if hist_rc.candidate_raw != keep_candidate_raw
            && hist_rc.price.as_ref().is_some_and(|p| p.loading)
            && let Some(p) = Rc::make_mut(hist_rc).price.as_mut()
        {
            p.loading = false;
        }
    }
}

/// Clears `price.loading` on matching `candidate_raw` entries in `history` and `current_result`.
/// Returns `true` when `current_result` was actively loading and changed.
fn cancel_loading_for_candidate(
    history: &mut VecDeque<Rc<ComparisonResult>>,
    history_index: usize,
    current_result: &mut Option<Rc<ComparisonResult>>,
    candidate_raw: &str,
) -> bool {
    for hist_rc in history.iter_mut() {
        if hist_rc.candidate_raw == candidate_raw
            && hist_rc.price.as_ref().is_some_and(|p| p.loading)
            && let Some(p) = Rc::make_mut(hist_rc).price.as_mut()
        {
            p.loading = false;
        }
    }
    if let Some(cur_rc) = current_result.as_mut()
        && cur_rc.candidate_raw == candidate_raw
        && cur_rc.price.as_ref().is_some_and(|p| p.loading)
    {
        if let Some(h_rc) = history.get(history_index)
            && h_rc.candidate_raw == candidate_raw
        {
            *cur_rc = Rc::clone(h_rc);
        } else if let Some(p) = Rc::make_mut(cur_rc).price.as_mut() {
            p.loading = false;
        }
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_hist_item(raw: &str, ok: bool, loading: bool, fair_ex: f64) -> Rc<ComparisonResult> {
        Rc::new(ComparisonResult {
            ok: true,
            candidate_raw: raw.to_string(),
            price: Some(PriceEstimate {
                ok,
                loading,
                fair_ex,
                ..Default::default()
            }),
            ..Default::default()
        })
    }

    #[test]
    fn clear_other_history_loading_clears_superseded_spinners_only() {
        let mut history = VecDeque::new();
        history.push_back(make_hist_item("item_a", false, true, 0.0));
        history.push_back(make_hist_item("item_b", true, true, 42.0));
        history.push_back(make_hist_item("item_c", false, true, 0.0));

        clear_other_history_loading(&mut history, "item_c");

        assert!(!history[0].price.as_ref().unwrap().loading);
        assert!(!history[0].price.as_ref().unwrap().ok);
        // Existing priced item keeps its prior ok=true & fair_ex when loading is cleared
        assert!(!history[1].price.as_ref().unwrap().loading);
        assert!(history[1].price.as_ref().unwrap().ok);
        assert_eq!(history[1].price.as_ref().unwrap().fair_ex, 42.0);
        // Active item_c stays loading
        assert!(history[2].price.as_ref().unwrap().loading);
    }

    #[test]
    fn cancel_loading_for_candidate_updates_matching_history_and_current() {
        let mut history = VecDeque::new();
        history.push_back(make_hist_item("item_a", false, true, 0.0));
        history.push_back(make_hist_item("item_b", false, true, 0.0));
        let mut current = Some(Rc::clone(&history[0]));

        assert!(cancel_loading_for_candidate(&mut history, 0, &mut current, "item_a"));
        assert!(!history[0].price.as_ref().unwrap().loading);
        assert!(!current.as_ref().unwrap().price.as_ref().unwrap().loading);
        // Unrelated item_b remains untouched
        assert!(history[1].price.as_ref().unwrap().loading);

        // Cancelling a non-current item clears history without marking current changed
        assert!(!cancel_loading_for_candidate(&mut history, 0, &mut current, "item_b"));
        assert!(!history[1].price.as_ref().unwrap().loading);
    }
}
