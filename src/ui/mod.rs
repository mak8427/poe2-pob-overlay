mod format;
mod tabs;
mod theme;

use crate::config::UiConfig;
use crate::types::{ComparisonResult, GuideItemMatch, GuideProgress, SlotEvaluation};
use crate::ui::format::{
    clear_box, decision_of, diff_eval_vs_baseline, fmt_pct, item_display_name, pct_delta, rule,
    slot_family, slots_compatible,
};
use crate::ui::tabs::{
    build_breakdown_body, build_full_pob_body, build_guide_body, build_hero_kpis,
    build_summary_body, build_waystone_body, build_waystone_kpis,
};
use crate::ui::theme::build_css;
use gtk4::gdk;
use gtk4::glib;
use gtk4::prelude::*;
use gtk4::{
    Align, Application, ApplicationWindow, Box as GtkBox, Button, CssProvider,
    EventControllerMotion, Label, Orientation,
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
}

const HISTORY_CAP: usize = 8;
const DECISIONS: [&str; 4] = ["d-good", "d-analyze", "d-bad", "d-unusable"];
const ALL_TABS: [ActiveTab; 4] = [
    ActiveTab::Summary,
    ActiveTab::Breakdown,
    ActiveTab::FullPob,
    ActiveTab::Guide,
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
}

fn apply_window_layout(win: &ApplicationWindow, card: &GtkBox, cfg: &UiConfig) {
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

    card.set_size_request(cfg.width.clamp(400, 660), -1);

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
            if let Some(mon) = found {
                win.set_monitor(Some(&mon));
            }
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
    pin_btn: Button,
    sync_btn: Button,
    compact_btn: Button,
    title_lbl: Label,
    props_lbl: Label,
    sub_lbl: Label,
    slot_tabs_box: GtkBox,
    blockers_box: GtkBox,
    kpi_box: GtkBox,
    nav_row: GtkBox,
    body_box: GtkBox,
    footer_lbl: Label,
    hide_timer: Option<glib::SourceId>,
    hovered: bool,
    pinned: bool,
    compact: bool,
    syncing: bool,
    equipping: bool,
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
    action_tx: mpsc::Sender<UiAction>,
}

#[derive(Clone)]
pub struct OverlayUi {
    state: Rc<RefCell<UiState>>,
}

impl OverlayUi {
    pub fn build(app: &Application, cfg: &UiConfig, action_tx: mpsc::Sender<UiAction>) -> Self {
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

        win.init_layer_shell();
        win.set_layer(Layer::Overlay);
        win.set_namespace(Some("pob-compare-overlay"));
        win.set_keyboard_mode(KeyboardMode::None);
        win.set_exclusive_zone(-1);

        let card = GtkBox::new(Orientation::Vertical, 4);
        card.add_css_class("card");
        apply_window_layout(&win, &card, cfg);

        // 1. Verdict band: [VERDICT  hint] ... [‹ 1/3 ›] [Slot] [VS] [📌] [↻ Sync] [⊟] [×]
        let band = GtkBox::new(Orientation::Horizontal, 5);
        band.add_css_class("verdict-band");
        let badge_lbl = Label::new(Some("PoB 2"));
        badge_lbl.add_css_class("verdict");
        let hint_lbl = Label::new(Some(""));
        hint_lbl.add_css_class("verdict-hint");
        hint_lbl.set_valign(Align::Baseline);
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

        let vs_btn = Button::with_label("VS");
        vs_btn.add_css_class("hdr-btn");
        vs_btn.set_valign(Align::Center);
        vs_btn.set_tooltip_text(Some(
            "Lock current item as Baseline A to diff against the next Ctrl+C item",
        ));

        let pin_btn = Button::with_label("📌");
        pin_btn.add_css_class("hdr-btn");
        pin_btn.set_valign(Align::Center);
        pin_btn.set_tooltip_text(Some("Pin HUD open (disable auto-hide & keep active tab)"));

        let sync_btn = Button::with_label("↻ Sync");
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

        // 2. Item identity: title on its own line, compact props line directly below
        let title_lbl = Label::new(None);
        title_lbl.set_xalign(0.0);
        title_lbl.set_hexpand(true);
        title_lbl.set_wrap(true);
        title_lbl.set_max_width_chars(46);
        title_lbl.add_css_class("item-title");
        card.append(&title_lbl);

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

        card.append(&rule());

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
                pin_btn: pin_btn.clone(),
                sync_btn: sync_btn.clone(),
                compact_btn: compact_btn.clone(),
                title_lbl,
                props_lbl,
                sub_lbl,
                slot_tabs_box,
                blockers_box,
                kpi_box,
                nav_row,
                body_box,
                footer_lbl,
                hide_timer: None,
                hovered: false,
                pinned: false,
                compact: cfg.compact_default,
                syncing: false,
                equipping: false,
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
                action_tx,
            })),
        };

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
                    btn.set_label("↻ …");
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
                ui_l.state.borrow_mut().hovered = false;
                ui_l.reset_hide_timer();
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
            st.vs_btn.set_label("VS");
            true
        } else {
            false
        }
    }

    fn toggle_baseline_a(&self) {
        let changed = {
            let mut st = self.state.borrow_mut();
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
                st.vs_btn.set_label("VS ★");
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
            let is_waystone = st
                .current_result
                .as_ref()
                .is_some_and(|r| r.waystone.is_some());
            if is_waystone {
                false
            } else {
                let cur = ALL_TABS
                    .iter()
                    .position(|&t| t == st.active_tab)
                    .unwrap_or(0) as i32;
                let next = (cur + delta).rem_euclid(ALL_TABS.len() as i32) as usize;
                st.active_tab = ALL_TABS[next];
                st.current_result.is_some()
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
            if st.history.len() <= 1 {
                false
            } else {
                let target = (st.history_index as isize + delta)
                    .clamp(0, (st.history.len() - 1) as isize) as usize;
                if target != st.history_index
                    && let Some(rc) = st.history.get(target).cloned()
                {
                    st.history_index = target;
                    st.selected_slot = rc.best_slot_index;
                    st.current_result = Some(rc);
                    st.equipped_slot = None;
                    st.equipping = false;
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

    pub fn notify_sync_done(&self, ok: bool, msg: &str, guide_progress: Option<GuideProgress>) {
        let should_rerender = {
            let mut st = self.state.borrow_mut();
            st.syncing = false;
            st.sync_btn.set_label("↻ Sync");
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
            st.equipping = false;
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
        if st.hovered || st.pinned {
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
            st.equipping = false;
            st.status_override = None;
            // Preserve active tab while pinned so users inspecting Breakdown/Full PoB/Guide
            // can Ctrl+C multiple items without getting bounced back to Summary.
            if !st.pinned {
                st.active_tab = ActiveTab::Summary;
            }
            st.current_result = Some(rc);
            st.win.clone()
        };
        self.render_selected();
        win.present();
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

    fn set_rarity_class(st: &mut UiState, rarity: &str) {
        let norm = match rarity.to_lowercase().as_str() {
            "unique" => Some("unique"),
            "rare" => Some("rare"),
            "magic" => Some("magic"),
            _ => None,
        };
        if st.current_rarity.as_deref() == norm {
            return;
        }
        for c in ["unique", "rare", "magic"] {
            st.title_lbl.remove_css_class(c);
        }
        if let Some(cls) = norm {
            st.title_lbl.add_css_class(cls);
        }
        st.current_rarity = norm.map(str::to_string);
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
                st.equipping,
                st.equipped_slot.clone(),
                st.status_override.clone(),
                st.history_index,
                st.history.len(),
                st.baseline_a.clone(),
            )
        };

        let mut st = self.state.borrow_mut();

        // Sync button reflects live syncing state (never clobber in-flight indicator)
        if syncing {
            st.sync_btn.set_label("↻ …");
            st.sync_btn.set_sensitive(false);
        } else {
            st.sync_btn.set_label("↻ Sync");
            st.sync_btn.set_sensitive(true);
        }

        // VS baseline button state
        if baseline_a.is_some() {
            st.vs_btn.add_css_class("vs-active");
            st.vs_btn.set_label("VS ★");
        } else {
            st.vs_btn.remove_css_class("vs-active");
            st.vs_btn.set_label("VS");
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
            st.title_lbl.set_text(&ws_title);
            Self::set_rarity_class(&mut st, &res.item_header.rarity);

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
            clear_box(&st.nav_row);
            st.nav_row.set_visible(false);

            clear_box(&st.kpi_box);
            build_waystone_kpis(&st.kpi_box, ws);

            clear_box(&st.body_box);
            build_waystone_body(&st.body_box, ws, compact);

            Self::render_footer(&mut st, &res, status_override);
            return;
        }

        // ── Error fallback ──
        if !res.ok || res.slots.is_empty() {
            Self::set_decision_class(&mut st, Some("unusable"));
            Self::set_rarity_class(&mut st, "");
            st.badge_lbl.set_text("PoB 2 ERROR");
            st.hint_lbl.set_text("");
            st.slot_lbl.set_visible(false);
            st.vs_btn.set_visible(baseline_a.is_some());
            st.title_lbl.set_text("Could not compare item");
            st.props_lbl.set_visible(false);
            st.sub_lbl.remove_css_class("vs-diff");
            st.sub_lbl.set_visible(true);
            st.sub_lbl
                .set_text(res.error.as_deref().unwrap_or("Unknown error"));
            clear_box(&st.kpi_box);
            clear_box(&st.nav_row);
            st.nav_row.set_visible(false);
            clear_box(&st.blockers_box);
            st.blockers_box.set_visible(false);
            clear_box(&st.slot_tabs_box);
            st.slot_tabs_box.set_visible(false);
            clear_box(&st.body_box);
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
                eval_a: &'a SlotEvaluation,
            },
            Incompatible {
                a_slot: String,
                a_family: String,
            },
        }

        let raw_eval = &res.slots[idx.min(res.slots.len() - 1)];
        let (effective_eval, vs_mode): (Cow<'_, SlotEvaluation>, VsMode<'_>) =
            if let Some((ref a_res, a_slot_idx)) = baseline_a
                && !res.candidate_raw.is_empty()
                && res.candidate_raw != a_res.candidate_raw
                && !a_res.slots.is_empty()
            {
                let eval_a = &a_res.slots[a_slot_idx.min(a_res.slots.len() - 1)];
                if slots_compatible(&eval_a.slot, &raw_eval.slot) {
                    let a_name = item_display_name(a_res);
                    (
                        Cow::Owned(diff_eval_vs_baseline(raw_eval, eval_a, &a_name)),
                        VsMode::Active { a_name, eval_a },
                    )
                } else {
                    (
                        Cow::Borrowed(raw_eval),
                        VsMode::Incompatible {
                            a_slot: eval_a.slot.clone(),
                            a_family: slot_family(&eval_a.slot).to_string(),
                        },
                    )
                }
            } else {
                (Cow::Borrowed(raw_eval), VsMode::None)
            };
        let eval: &SlotEvaluation = effective_eval.as_ref();
        let decision = decision_of(eval);

        // ── 1. Verdict band ──
        Self::set_decision_class(&mut st, Some(decision));
        st.badge_lbl.set_text(&eval.badge);
        if matches!(vs_mode, VsMode::Active { .. }) {
            st.hint_lbl.set_text(match decision {
                "good" => "B beats A",
                "analyze" => "close vs A",
                "bad" => "keep A",
                _ => "skip",
            });
        } else {
            st.hint_lbl.set_text(match decision {
                "good" => "equip now",
                "analyze" => "worth a look",
                "bad" => "vendor",
                _ => "skip",
            });
        }
        st.slot_lbl.set_visible(true);
        st.slot_lbl.set_text(&eval.slot.to_uppercase());

        // ── 2. Item identity (rarity colored, PoE tooltip style) ──
        st.title_lbl.set_text(&item_display_name(&res));
        Self::set_rarity_class(&mut st, &res.item_header.rarity);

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
                let slot_dps_pct = if let VsMode::Active { eval_a, .. } = &vs_mode {
                    pct_delta(eval_a.deltas.new_dps, s.deltas.new_dps)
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
                if i == idx {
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
        clear_box(&st.nav_row);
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
        ];
        for (tab_id, label) in tabs {
            let b = Button::with_label(label);
            b.add_css_class("tab-btn");
            if active_tab == tab_id {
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
        } else if decision == "good" {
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
                    if st_b.equipping {
                        return;
                    }
                    st_b.equipping = true;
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
            ActiveTab::Summary => build_summary_body(&st.body_box, eval, compact),
            ActiveTab::Breakdown => build_breakdown_body(&st.body_box, &res, eval),
            ActiveTab::FullPob => build_full_pob_body(&st.body_box, eval),
            ActiveTab::Guide => build_guide_body(&st.body_box, &res, eval, self.clone()),
        }

        // ── 8. Footer: preserve live action status or show build context + timing ──
        Self::render_footer(&mut st, &res, status_override);
    }
}
