mod actions;
mod assets;
mod build_drawer;
mod craft_tab;
pub(crate) mod format;
mod maps_drawer;
mod render;
mod resize;
mod scaling;
mod tabs;
#[cfg(test)]
mod tests;
pub(crate) mod theme;
mod tooltip;
pub(crate) mod tooltip_content;
mod tooltip_style;
mod window;

pub(crate) use assets::CdnWarmState;
pub(crate) use window::css_cache_key;

use crate::config::UiConfig;
use crate::craft::{BudgetMode, WalletState, WalletValuationMode};
use crate::focus_watch::{FocusContext, FocusTracker};
use crate::maps::TabletRelicReport;
use crate::runtime::{
    BenchPobTag, CraftPlanTag, CraftTag, DaemonGenerations, DoctorTag, Generation, PriceTag,
    ProfitVerifyTag, SummaryProfitTag,
};
use crate::types::{ComparisonResult, PriceQueryOptions};
use crate::ui::assets::{
    ICON_CRAFT_TAB, ICON_DRAG_GRIP, ICON_FIXER_WARN, ICON_MAPS, ICON_PIN, ICON_PRICE,
    ICON_RESIZE_GRIP, ICON_SYNC, ICON_VS, header_endcaps, icon_label, icon_widget,
};
use crate::ui::build_drawer::BuildDoctorUiState;
use crate::ui::craft_tab::CraftUiState;
use crate::ui::format::{
    VisualDecision, diff_eval_vs_baseline, is_sell_callout_threshold, item_display_name,
    sell_decision_of, slots_compatible,
};
use crate::ui::maps_drawer::{MapsDrawerHandles, MapsDrawerUiState};
use crate::ui::scaling::{
    LayerDragCoordModel, MonitorMetrics, ResizeCorner, anchored_origin_after_corner_resize,
    clamp_window_pos, compute_corner_resize_preview, compute_monitor_auto_scale,
    detect_layer_drag_coord_model, effective_scale, resolved_window_top_left, scale_px,
    user_scale_bounds_for_auto,
};
use crate::ui::tabs::{
    GuideUiState, HeroKpiSlot, PriceDraft, PriceQueueUiState, new_hero_kpi_slots,
};
use crate::ui::theme::{
    base_css_cache_key, build_unscaled_base_css, is_poe2_theme, scale_cached_base_css,
};
use crate::ui::tooltip::TooltipManager;
use crate::ui::tooltip_content::{
    RichTooltip, explain_control, explain_footer, explain_hero_kpi, explain_item_plate,
    explain_maps_header_btn, explain_price_pill, explain_slot_badge, explain_subtitle,
    explain_verdict, explain_verdict_hint,
};
use gtk4::gdk;
use gtk4::glib;
use gtk4::prelude::*;
use gtk4::{
    Align, Application, ApplicationWindow, Box as GtkBox, Button, CssProvider, EventControllerKey,
    EventControllerMotion, EventControllerScroll, EventControllerScrollFlags, FlowBox,
    GestureClick, GestureDrag, Image, Label, Orientation, Overlay, Picture, PolicyType,
    ScrolledWindow, SelectionMode, Widget,
};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use render::any_drawer_expanded_for;
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::{Rc, Weak};
use std::sync::mpsc;
use window::{
    apply_window_layout, corner_asset_names, dock_flip_glyph, effective_card_width, ornate_divider,
    resolve_active_monitor,
};

#[derive(Debug, Clone)]
pub enum UiAction {
    Equip {
        item_text: String,
        slot: String,
    },
    SyncNow,
    SetAnchor(String),
    SetPosition {
        x: i32,
        y: i32,
    },
    SetScale(f64),
    SetGuideStage {
        index: Option<usize>,
        slots: Vec<String>,
        candidate_raw: String,
    },
    SetGuideSource {
        source: String,
        slots: Vec<String>,
        candidate_raw: String,
    },
    PasteAndLoadGuide {
        slots: Vec<String>,
        candidate_raw: String,
    },
    RefreshGuide {
        slots: Vec<String>,
        candidate_raw: String,
    },
    ClearGuide {
        candidate_raw: String,
    },
    CyclePreset {
        candidate_raw: String,
    },
    ToggleRotationSkill {
        skill: String,
        include: bool,
        candidate_raw: String,
    },
    PriceItem {
        candidate_raw: String,
        options: Option<PriceQueryOptions>,
        persist_prefs: bool,
        generation: Generation<PriceTag>,
    },
    CycleSellStrictness,
    RequestCraftReport {
        candidate_raw: String,
        slot: String,
        generation: Generation<CraftTag>,
    },
    VerifyCraftProfit {
        candidate_raw: String,
        slot: String,
        generation: Generation<ProfitVerifyTag>,
        profit_report: Box<crate::craft::ProfitCraftReport>,
        max_probes: usize,
    },
    ScreenCraftProfit {
        candidate_raw: String,
        live_price: Option<(f64, f64, f64)>,
        sell_threshold_ex: f64,
        generation: Generation<SummaryProfitTag>,
    },
    SolveCraftPlan {
        candidate_raw: String,
        slot: String,
        targets: Vec<crate::craft::solver::CraftTargetSpec>,
        mode: crate::craft::solver::SolveMode,
        budget_ex: Option<f64>,
        generation: Generation<CraftPlanTag>,
    },
    EvalVirtualBenchPob {
        virtual_raw: String,
        slot: String,
        generation: Generation<BenchPobTag>,
    },
    OpenCraftBuySearch {
        item_type: String,
        base_name: String,
        min_ilvl: u8,
        targets: Vec<crate::craft::solver::CraftTargetSpec>,
    },
    UpdateWallet {
        mode: BudgetMode,
        valuation: WalletValuationMode,
        budget_ex: Option<f64>,
    },
    AdjustWalletStack {
        name: String,
        delta: i32,
    },
    RequestBuildDoctor {
        generation: Generation<DoctorTag>,
    },
    CopyPriceText(String),
    CopyRegexText(String),
    ResetMapSession,
    RequestMapSession,
    OpenUrl(String),
}

const HISTORY_CAP: usize = 8;
/// Header endcap filigree size (logical px) for two-line (name + base) vs single-line plates.
const ENDCAP_PX_TWO_LINE: i32 = 42;
const ENDCAP_PX_ONE_LINE: i32 = 32;

const ALL_TABS: [ActiveTab; 6] = [
    ActiveTab::Summary,
    ActiveTab::Breakdown,
    ActiveTab::FullPob,
    ActiveTab::Guide,
    ActiveTab::Price,
    ActiveTab::Craft,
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
    /// Deterministic PoE 2 1.0 Craft Inspector & Expandable Craft Bench
    Craft,
}

struct UiState {
    css_provider: CssProvider,
    base_css_key: (String, u32, bool),
    cached_base_css: Rc<String>,
    loaded_css_key: (String, u32, i32),
    ui_cfg: UiConfig,
    mon_metrics: MonitorMetrics,
    eff_scale: f64,
    hud_origin: Rc<Cell<(i32, i32)>>,
    tips: TooltipManager,
    win: ApplicationWindow,
    card: GtkBox,
    band: GtkBox,
    drag_grip: GtkBox,
    drag_grip_icon: Image,
    badge_lbl: Label,
    hint_lbl: Label,
    slot_lbl: Label,
    hist_prev_btn: Button,
    hist_lbl: Label,
    hist_next_btn: Button,
    vs_btn: Button,
    vs_icon: Image,
    vs_lbl: Label,
    maps_btn: Button,
    maps_icon: Image,
    dock_btn: Button,
    pin_btn: Button,
    pin_icon: Image,
    sync_btn: Button,
    sync_icon: Image,
    compact_btn: Button,
    title_row: GtkBox,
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
    props_box: GtkBox,
    sub_lbl: Label,
    slot_tabs_wrap: ScrolledWindow,
    slot_tabs_box: FlowBox,
    blockers_box: GtkBox,
    divider_widget: Widget,
    divider_pic: Option<Picture>,
    corner_icons: Option<[Image; 4]>,
    corner_is_poe2: bool,
    kpi_box: GtkBox,
    hero_kpi_box: GtkBox,
    hero_kpi_slots: [HeroKpiSlot; 4],
    nav_row: GtkBox,
    nav_tab_btns: [Button; 6],
    nav_price_icon: Image,
    nav_craft_icon: Image,
    nav_spacer: GtkBox,
    nav_equip_btn: Button,
    body_box: GtkBox,
    tab_panels: [Option<GtkBox>; 6],
    tab_has_entries: [bool; 6],
    maps_panel: Option<GtkBox>,
    maps_handles: Option<MapsDrawerHandles>,
    chrome_rendered: bool,
    item_chrome_hidden: bool,
    footer_lbl: Label,
    resize_grip: GtkBox,
    resize_grip_icon: Image,
    mon_geom_watch: Option<(glib::WeakRef<gdk::Monitor>, glib::SignalHandlerId)>,
    hide_timer: Option<glib::SourceId>,
    focus_hide_timer: Option<glib::SourceId>,
    scale_persist_timer: Option<glib::SourceId>,
    scale_rerender_timer: Option<glib::SourceId>,
    scale_apply_queued: bool,
    hovered: bool,
    dragging: bool,
    resize_drag: Option<resize::Drag>,
    pending_resize_pin: Option<(glib::WeakRef<gdk::FrameClock>, glib::SignalHandlerId)>,
    resize_preview: resize::Preview,
    has_editable_entries: bool,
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
    current_decision: Option<VisualDecision>,
    current_rarity: Option<String>,
    owner_focus: Option<FocusContext>,
    hidden_by_focus_loss: bool,
    price_draft: Rc<RefCell<Option<(String, PriceDraft)>>>,
    guide_state: Rc<RefCell<GuideUiState>>,
    craft_state: Rc<RefCell<CraftUiState>>,
    build_doctor_state: Rc<RefCell<BuildDoctorUiState>>,
    price_queue_state: Rc<RefCell<PriceQueueUiState>>,
    maps_state: Rc<RefCell<MapsDrawerUiState>>,
    tablet_relics: HashMap<String, TabletRelicReport>,
    wallet_state: Rc<RefCell<WalletState>>,
    pending_wallet_ops: Cell<usize>,
    last_divine_ex_rate: f64,
    price_generations: HashMap<String, Generation<PriceTag>>,
    summary_profit_screen: Option<(String, Option<crate::types::SummaryProfitSignal>)>,
    summary_profit_screened_key: Option<(String, u64)>,
    summary_profit_gen: Generation<SummaryProfitTag>,
    summary_profit_timer: Option<glib::SourceId>,
    action_tx: mpsc::Sender<UiAction>,
    gens: DaemonGenerations,
    focus: FocusTracker,
    cdn_warm: CdnWarmState,
}

impl UiState {
    fn allocated_origin(&self, size: (i32, i32), mon: MonitorMetrics) -> (i32, i32) {
        // The compositor may have clamped a drawer or reflowed the card since
        // the last config update. Use its allocated rectangle in logical pixels.
        if gtk4_layer_shell::is_supported() && self.win.is_layer_window() {
            let x = if self.win.is_anchor(Edge::Right) {
                mon.width - size.0 - self.win.margin(Edge::Right)
            } else {
                self.win.margin(Edge::Left)
            };
            let y = if self.win.is_anchor(Edge::Bottom) {
                mon.height - size.1 - self.win.margin(Edge::Bottom)
            } else {
                self.win.margin(Edge::Top)
            };
            clamp_window_pos(x, y, size.0, size.1, mon)
        } else {
            resolved_window_top_left(&self.ui_cfg, size.0, size.1, mon)
        }
    }

    fn tablet_relic_for(&self, res: &ComparisonResult) -> Option<TabletRelicReport> {
        if res.candidate_raw.is_empty() {
            return None;
        }
        self.tablet_relics.get(&res.candidate_raw).cloned()
    }

    fn is_any_drawer_expanded(&self) -> bool {
        any_drawer_expanded_for(
            self.active_tab,
            self.craft_state.borrow().expanded,
            self.build_doctor_state.borrow().expanded,
            self.price_queue_state.borrow().expanded,
            self.maps_state.borrow().open,
        )
    }

    fn effective_divine_rate(&self, res: &ComparisonResult) -> f64 {
        res.price
            .as_ref()
            .map(|p| p.divine_ex_rate)
            .filter(|r| r.is_finite() && *r > 1.0)
            .unwrap_or(
                if self.last_divine_ex_rate.is_finite() && self.last_divine_ex_rate > 1.0 {
                    self.last_divine_ex_rate
                } else {
                    100.0
                },
            )
    }

    fn active_slot_name(&self) -> String {
        self.current_result
            .as_ref()
            .filter(|r| r.ok && !r.slots.is_empty() && !r.price_only && r.waystone.is_none())
            .and_then(|r| r.slots.get(self.selected_slot.min(r.slots.len() - 1)))
            .map(|s| s.slot.clone())
            .unwrap_or_default()
    }
}

#[derive(Clone)]
pub struct OverlayUi {
    state: Rc<RefCell<UiState>>,
}

impl OverlayUi {
    #[inline]
    fn downgrade(&self) -> Weak<RefCell<UiState>> {
        Rc::downgrade(&self.state)
    }

    #[inline]
    fn upgrade(w: &Weak<RefCell<UiState>>) -> Option<Self> {
        w.upgrade().map(|state| Self { state })
    }
}

pub(super) fn set_layer_anchor_if_changed(win: &ApplicationWindow, edge: Edge, want: bool) {
    if win.is_anchor(edge) != want {
        win.set_anchor(edge, want);
    }
}

pub(super) fn set_layer_margin_if_changed(win: &ApplicationWindow, edge: Edge, val: i32) {
    if win.margin(edge) != val {
        win.set_margin(edge, val);
    }
}

impl OverlayUi {
    pub(crate) fn build(
        app: &Application,
        cfg: &UiConfig,
        action_tx: mpsc::Sender<UiAction>,
        gens: DaemonGenerations,
        focus: FocusTracker,
        cdn_warm: CdnWarmState,
    ) -> Self {
        // Warm the local-only official currency artwork cache (single background thread, once).
        cdn_warm.warm_async();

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

        let (explicit_mon, mon_metrics) = resolve_active_monitor(&win, cfg);
        let eff_scale = effective_scale(cfg, mon_metrics);

        let provider = CssProvider::new();
        let base_css_key = base_css_cache_key(cfg);
        let cached_base_css = Rc::new(build_unscaled_base_css(cfg));
        let loaded_css_key = css_cache_key(cfg, eff_scale);
        provider.load_from_data(&scale_cached_base_css(&cached_base_css, eff_scale));
        if let Some(display) = gdk::Display::default() {
            gtk4::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }

        let hud_origin = Rc::new(Cell::new((0, 0)));
        let tips = TooltipManager::new(
            app,
            &win,
            cfg,
            eff_scale,
            mon_metrics,
            Rc::clone(&hud_origin),
        );

        let card = GtkBox::new(Orientation::Vertical, 4);
        card.add_css_class("card");
        card.add_css_class("hud-card");
        apply_window_layout(
            &win,
            &card,
            cfg,
            eff_scale,
            mon_metrics,
            explicit_mon.as_ref(),
            &hud_origin,
            false,
        );

        // 1. Verdict band: [⋮⋮] [VERDICT  hint] ... [‹ 1/3 ›] [Slot] [⚔ VS] [◧] [pin] [⟳] [⊟] [×]
        let band = GtkBox::new(Orientation::Horizontal, 3);
        band.add_css_class("verdict-band");

        let drag_grip = GtkBox::new(Orientation::Horizontal, 0);
        drag_grip.add_css_class("drag-grip");
        drag_grip.set_valign(Align::Center);
        drag_grip.set_cursor_from_name(Some("grab"));
        let drag_grip_icon = icon_widget(ICON_DRAG_GRIP, scale_px(13, eff_scale, 10));
        drag_grip_icon.set_halign(Align::Center);
        drag_grip.append(&drag_grip_icon);
        let explain_ctrl = |k: &'static str| explain_control(k, None);
        tips.attach_lazy_key(&drag_grip, explain_ctrl, "drag");

        let badge_lbl = Label::new(Some("PoB 2"));
        badge_lbl.add_css_class("verdict");
        badge_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::None);
        let hint_lbl = Label::new(Some(""));
        hint_lbl.add_css_class("verdict-hint");
        hint_lbl.set_valign(Align::Baseline);
        hint_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        hint_lbl.set_max_width_chars(14);
        hint_lbl.set_visible(false);
        badge_lbl.set_valign(Align::Baseline);

        let hist_box = GtkBox::new(Orientation::Horizontal, 1);
        let hist_prev_btn = Button::with_label("‹");
        hist_prev_btn.add_css_class("hist-btn");
        hist_prev_btn.set_valign(Align::Center);
        tips.attach_lazy_key(&hist_prev_btn, explain_ctrl, "hist_prev");
        hist_prev_btn.set_visible(false);

        let hist_lbl = Label::new(Some("1/1"));
        hist_lbl.add_css_class("hist-lbl");
        hist_lbl.set_valign(Align::Center);
        hist_lbl.set_visible(false);

        let hist_next_btn = Button::with_label("›");
        hist_next_btn.add_css_class("hist-btn");
        hist_next_btn.set_valign(Align::Center);
        tips.attach_lazy_key(&hist_next_btn, explain_ctrl, "hist_next");
        hist_next_btn.set_visible(false);
        hist_box.append(&hist_prev_btn);
        hist_box.append(&hist_lbl);
        hist_box.append(&hist_next_btn);

        let slot_lbl = Label::new(Some(""));
        slot_lbl.add_css_class("slot-name");
        slot_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        slot_lbl.set_max_width_chars(14);

        let ctrl_box = GtkBox::new(Orientation::Horizontal, 2);
        let vs_btn = Button::new();
        let (vs_row, vs_lbl) = icon_label(ICON_VS, scale_px(13, eff_scale, 10), "VS");
        let vs_icon = vs_row
            .first_child()
            .and_downcast::<Image>()
            .expect("icon_label image");
        vs_btn.set_child(Some(&vs_row));
        vs_btn.add_css_class("hdr-btn");
        vs_btn.set_valign(Align::Center);
        tips.attach_lazy_key(&vs_btn, explain_ctrl, "vs");

        let maps_btn = Button::new();
        let maps_icon = icon_widget(ICON_MAPS, scale_px(12, eff_scale, 10));
        maps_btn.set_child(Some(&maps_icon));
        maps_btn.add_css_class("hdr-btn");
        maps_btn.add_css_class("icon-only");
        maps_btn.add_css_class("maps-btn");
        maps_btn.set_valign(Align::Center);

        let dock_btn = Button::with_label(dock_flip_glyph(&cfg.anchor));
        dock_btn.add_css_class("hdr-btn");
        dock_btn.add_css_class("dock-btn");
        dock_btn.set_valign(Align::Center);
        tips.attach_lazy_key(&dock_btn, explain_ctrl, "dock");

        let pin_btn = Button::new();
        let pin_icon = icon_widget(ICON_PIN, scale_px(12, eff_scale, 10));
        pin_btn.set_child(Some(&pin_icon));
        pin_btn.add_css_class("hdr-btn");
        pin_btn.add_css_class("icon-only");
        pin_btn.set_valign(Align::Center);
        tips.attach_lazy_key(&pin_btn, explain_ctrl, "pin");

        let sync_btn = Button::new();
        let sync_icon = icon_widget(ICON_SYNC, scale_px(13, eff_scale, 10));
        sync_btn.set_child(Some(&sync_icon));
        sync_btn.add_css_class("hdr-btn");
        sync_btn.add_css_class("icon-only");
        sync_btn.set_valign(Align::Center);
        tips.attach_lazy_key(&sync_btn, explain_ctrl, "sync");

        let compact_btn = Button::with_label(if cfg.compact_default { "⊞" } else { "⊟" });
        compact_btn.add_css_class("hdr-btn");
        compact_btn.set_valign(Align::Center);
        tips.attach_lazy_key(&compact_btn, explain_ctrl, "compact");

        let close_btn = Button::with_label("×");
        close_btn.add_css_class("close-btn");
        close_btn.set_valign(Align::Center);
        tips.attach_lazy_key(&close_btn, explain_ctrl, "close");

        ctrl_box.append(&vs_btn);
        ctrl_box.append(&maps_btn);
        ctrl_box.append(&dock_btn);
        ctrl_box.append(&pin_btn);
        ctrl_box.append(&sync_btn);
        ctrl_box.append(&compact_btn);
        ctrl_box.append(&close_btn);

        let band_spacer = GtkBox::new(Orientation::Horizontal, 0);
        band_spacer.set_hexpand(true);

        band.append(&drag_grip);
        band.append(&badge_lbl);
        band.append(&hint_lbl);
        band.append(&band_spacer);
        band.append(&hist_box);
        band.append(&slot_lbl);
        band.append(&ctrl_box);
        card.append(&band);

        // 2. Item identity: PoE 2 Trade tooltip header plate [filigree  NAME / BASE  filigree]
        //    + clickable async price pill on one row, individual hoverable prop chips below
        let title_row = GtkBox::new(Orientation::Horizontal, 6);
        let plate = GtkBox::new(Orientation::Horizontal, 0);
        plate.add_css_class("header-plate");
        plate.add_css_class("plate-currency");
        plate.set_hexpand(true);
        plate.set_cursor_from_name(Some("grab"));
        let is_t3 = theme::is_t3_theme(cfg);
        let (cap_l, cap_r) = header_endcaps("currency");
        let endcap_l = icon_widget(cap_l, scale_px(ENDCAP_PX_ONE_LINE, eff_scale, 22));
        endcap_l.add_css_class("plate-endcap");
        endcap_l.set_valign(Align::Center);
        let endcap_r = icon_widget(cap_r, scale_px(ENDCAP_PX_ONE_LINE, eff_scale, 22));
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
        title_lbl.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
        title_lbl.set_max_width_chars(34);
        title_lbl.add_css_class("item-title");
        let base_lbl = Label::new(None);
        base_lbl.set_xalign(0.5);
        base_lbl.set_justify(gtk4::Justification::Center);
        base_lbl.set_hexpand(true);
        base_lbl.set_wrap(true);
        base_lbl.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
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
        let price_pill_icon = icon_widget(ICON_PRICE, scale_px(14, eff_scale, 11));
        price_pill_icon.set_valign(Align::Center);
        let price_pill_lbl = Label::new(None);
        price_pill_lbl.set_valign(Align::Center);
        price_pill_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        price_pill_lbl.set_max_width_chars(22);
        let price_pill_warn = icon_widget(ICON_FIXER_WARN, scale_px(12, eff_scale, 10));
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

        let props_box = GtkBox::new(Orientation::Vertical, 1);
        props_box.set_visible(false);
        card.append(&props_box);

        let sub_lbl = Label::new(None);
        sub_lbl.set_xalign(0.0);
        sub_lbl.set_wrap(true);
        sub_lbl.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
        sub_lbl.set_max_width_chars(54);
        sub_lbl.add_css_class("subtitle");
        card.append(&sub_lbl);

        // 3. Multi-slot switcher (rings / weapon sets / allocated jewel sockets)
        // Wrapped in a `PolicyType::Never` horizontal ScrolledWindow (`propagate_natural_width(false)`)
        // so wrapped row-2 pills measure their real height via height-for-width without ever clipping.
        let slot_tabs_box = FlowBox::new();
        slot_tabs_box.add_css_class("stage-flow");
        slot_tabs_box.set_selection_mode(SelectionMode::None);
        slot_tabs_box.set_homogeneous(false);
        slot_tabs_box.set_row_spacing(3);
        slot_tabs_box.set_column_spacing(4);
        slot_tabs_box.set_min_children_per_line(1);
        slot_tabs_box.set_max_children_per_line(4);
        slot_tabs_box.set_valign(Align::Start);
        slot_tabs_box.set_vexpand(false);
        let slot_tabs_wrap = ScrolledWindow::new();
        slot_tabs_wrap.set_policy(PolicyType::Never, PolicyType::Never);
        slot_tabs_wrap.set_propagate_natural_width(false);
        slot_tabs_wrap.set_propagate_natural_height(true);
        slot_tabs_wrap.set_overlay_scrolling(false);
        slot_tabs_wrap.set_min_content_height(0);
        slot_tabs_wrap.set_max_content_height(scale_px(84, eff_scale, 64));
        slot_tabs_wrap.set_valign(Align::Start);
        slot_tabs_wrap.set_vexpand(false);
        slot_tabs_wrap.set_has_frame(false);
        slot_tabs_wrap.set_child(Some(&slot_tabs_box));
        slot_tabs_wrap.set_visible(false);
        card.append(&slot_tabs_wrap);

        // 4. Blockers (hidden unless something breaks)
        let blockers_box = GtkBox::new(Orientation::Vertical, 1);
        blockers_box.set_visible(false);
        card.append(&blockers_box);

        let (div_widget, divider_pic) = ornate_divider(eff_scale);
        div_widget.set_visible(!is_t3);
        card.append(&div_widget);

        // 5. KPI strip (persistent HeroKpiSlots for equipment; dynamic kpi_box for waystone/price/scanner)
        let kpi_box = GtkBox::new(Orientation::Horizontal, 0);
        kpi_box.add_css_class("kpi-strip");
        kpi_box.set_homogeneous(true);
        card.append(&kpi_box);

        let hero_kpi_box = GtkBox::new(Orientation::Horizontal, 0);
        hero_kpi_box.add_css_class("kpi-strip");
        hero_kpi_box.set_homogeneous(true);
        hero_kpi_box.set_visible(false);
        let hero_kpi_slots = new_hero_kpi_slots();
        for slot in &hero_kpi_slots {
            hero_kpi_box.append(&slot.root);
        }
        card.append(&hero_kpi_box);

        // 6. Tabs + Equip (persistent widgets created once; never torn down on tab switch or PriceUpdate!)
        let nav_row = GtkBox::new(Orientation::Horizontal, 1);
        nav_row.add_css_class("nav-row");
        let tab_icon_px = scale_px(12, eff_scale, 10);
        let nav_summary_btn = Button::with_label("Summary");
        let nav_breakdown_btn = Button::with_label("Breakdown");
        let nav_full_pob_btn = Button::with_label("PoB");
        let nav_guide_btn = Button::with_label("Guide");
        let nav_price_btn = Button::new();
        let (price_tab_row, _) = icon_label(ICON_PRICE, tab_icon_px, "Price");
        let nav_price_icon = price_tab_row
            .first_child()
            .and_downcast::<Image>()
            .expect("icon_label image");
        nav_price_btn.set_child(Some(&price_tab_row));
        let nav_craft_btn = Button::new();
        let (craft_tab_row, _) = icon_label(ICON_CRAFT_TAB, tab_icon_px, "Craft");
        let nav_craft_icon = craft_tab_row
            .first_child()
            .and_downcast::<Image>()
            .expect("icon_label image");
        nav_craft_btn.set_child(Some(&craft_tab_row));
        let nav_tab_btns = [
            nav_summary_btn,
            nav_breakdown_btn,
            nav_full_pob_btn,
            nav_guide_btn,
            nav_price_btn,
            nav_craft_btn,
        ];
        for b in &nav_tab_btns {
            b.add_css_class("tab-btn");
            nav_row.append(b);
        }
        let explain_ctrl = |k: &'static str| explain_control(k, None);
        tips.attach_lazy_key(&nav_tab_btns[1], explain_ctrl, "tab_breakdown");
        tips.attach_lazy_key(&nav_tab_btns[2], explain_ctrl, "tab_full_pob");
        tips.attach_lazy_key(&nav_tab_btns[3], explain_ctrl, "tab_guide");
        tips.attach_lazy_key(&nav_tab_btns[4], explain_ctrl, "tab_price");
        tips.attach_lazy_key(&nav_tab_btns[5], explain_ctrl, "tab_craft");

        let nav_spacer = GtkBox::new(Orientation::Horizontal, 0);
        nav_spacer.set_hexpand(true);
        nav_row.append(&nav_spacer);

        let nav_equip_btn = Button::with_label("Equip");
        nav_equip_btn.add_css_class("equip-btn");
        nav_equip_btn.set_valign(Align::Center);
        nav_row.append(&nav_equip_btn);
        card.append(&nav_row);

        // 7. Active tab body
        let body_box = GtkBox::new(Orientation::Vertical, 3);
        card.append(&body_box);

        // 8. Footer row: status text + bottom-right resize grip
        let footer_row = GtkBox::new(Orientation::Horizontal, 6);
        footer_row.add_css_class("hud-footer-row");

        let footer_lbl = Label::new(Some("Ctrl+C any item to inspect"));
        footer_lbl.set_xalign(0.0);
        footer_lbl.set_hexpand(true);
        footer_lbl.set_wrap(true);
        footer_lbl.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
        footer_lbl.set_max_width_chars(54);
        footer_lbl.add_css_class("footer");
        footer_row.append(&footer_lbl);

        let resize_grip = GtkBox::new(Orientation::Horizontal, 0);
        resize_grip.add_css_class("resize-grip");
        resize_grip.set_valign(Align::Center);
        resize_grip.set_can_target(false);
        let resize_grip_icon = icon_widget(ICON_RESIZE_GRIP, scale_px(12, eff_scale, 10));
        resize_grip.append(&resize_grip_icon);
        footer_row.append(&resize_grip);

        card.append(&footer_row);

        // The handles stay mapped while the preview replaces the card.
        let root_body = GtkBox::new(Orientation::Vertical, 0);
        root_body.append(&card);
        let resize_preview = resize::Preview::new();
        root_body.append(&resize_preview.canvas);

        let root_overlay = Overlay::new();
        root_overlay.set_child(Some(&root_body));

        let corner_is_poe2 = is_poe2_theme(cfg);
        let corner_names = corner_asset_names(corner_is_poe2);
        let corner_icons = if assets::is_materialized() {
            let cpx = scale_px(14, eff_scale, 10);
            let specs = [
                (corner_names[0], Align::Start, Align::Start, 2, 0, 1, 0),
                (corner_names[1], Align::End, Align::Start, 2, 0, 0, 1),
                (corner_names[2], Align::Start, Align::End, 0, 1, 1, 0),
                (corner_names[3], Align::End, Align::End, 0, 1, 0, 1),
            ];
            let imgs = specs.map(|(name, ha, va, mt, mb, ms, me)| {
                let img = icon_widget(name, cpx);
                img.set_halign(ha);
                img.set_valign(va);
                img.set_margin_top(mt);
                img.set_margin_bottom(mb);
                img.set_margin_start(ms);
                img.set_margin_end(me);
                img.set_focusable(false);
                img.set_can_target(false);
                img.set_visible(!is_t3);
                root_overlay.add_overlay(&img);
                img
            });
            Some(imgs)
        } else {
            None
        };

        let corner_handles = [
            (ResizeCorner::TopLeft, Align::Start, Align::Start, false),
            (ResizeCorner::TopRight, Align::End, Align::Start, false),
            (ResizeCorner::BottomLeft, Align::Start, Align::End, false),
            (ResizeCorner::BottomRight, Align::End, Align::End, true),
        ]
        .map(|(corner, ha, va, is_br)| {
            let handle = GtkBox::new(Orientation::Horizontal, 0);
            handle.add_css_class("corner-resize-handle");
            if is_br {
                handle.add_css_class("corner-br");
            }
            handle.set_halign(ha);
            handle.set_valign(va);
            handle.set_cursor_from_name(Some(corner.cursor_name()));
            root_overlay.add_overlay(&handle);
            (corner, handle)
        });

        win.set_child(Some(&root_overlay));

        let wiki_tx = action_tx.clone();
        let ui = Self {
            state: Rc::new(RefCell::new(UiState {
                css_provider: provider,
                base_css_key,
                cached_base_css,
                loaded_css_key,
                ui_cfg: cfg.clone(),
                mon_metrics,
                eff_scale,
                hud_origin,
                tips: tips.clone(),
                win: win.clone(),
                card,
                band,
                drag_grip: drag_grip.clone(),
                drag_grip_icon,
                badge_lbl: badge_lbl.clone(),
                hint_lbl: hint_lbl.clone(),
                slot_lbl: slot_lbl.clone(),
                hist_prev_btn: hist_prev_btn.clone(),
                hist_lbl: hist_lbl.clone(),
                hist_next_btn: hist_next_btn.clone(),
                vs_btn: vs_btn.clone(),
                vs_icon,
                vs_lbl,
                maps_btn: maps_btn.clone(),
                maps_icon,
                dock_btn: dock_btn.clone(),
                pin_btn: pin_btn.clone(),
                pin_icon,
                sync_btn: sync_btn.clone(),
                sync_icon,
                compact_btn: compact_btn.clone(),
                title_row,
                plate: plate.clone(),
                endcap_l,
                endcap_r,
                current_plate: "currency",
                title_lbl,
                base_lbl,
                price_pill_btn: price_pill_btn.clone(),
                price_pill_icon,
                price_pill_lbl,
                price_pill_warn,
                props_box,
                sub_lbl: sub_lbl.clone(),
                slot_tabs_wrap,
                slot_tabs_box,
                blockers_box,
                divider_widget: div_widget,
                divider_pic,
                corner_icons,
                corner_is_poe2,
                kpi_box,
                hero_kpi_box,
                hero_kpi_slots,
                nav_row,
                nav_tab_btns: nav_tab_btns.clone(),
                nav_price_icon,
                nav_craft_icon,
                nav_spacer,
                nav_equip_btn: nav_equip_btn.clone(),
                body_box,
                tab_panels: [None, None, None, None, None, None],
                tab_has_entries: [false; 6],
                maps_panel: None,
                maps_handles: None,
                chrome_rendered: false,
                item_chrome_hidden: false,
                footer_lbl: footer_lbl.clone(),
                resize_grip: resize_grip.clone(),
                resize_grip_icon,
                mon_geom_watch: None,
                hide_timer: None,
                focus_hide_timer: None,
                scale_persist_timer: None,
                scale_rerender_timer: None,
                scale_apply_queued: false,
                hovered: false,
                dragging: false,
                resize_drag: None,
                pending_resize_pin: None,
                resize_preview,
                has_editable_entries: false,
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
                owner_focus: None,
                hidden_by_focus_loss: false,
                price_draft: Rc::new(RefCell::new(None)),
                guide_state: Rc::new(RefCell::new(GuideUiState::default())),
                craft_state: Rc::new(RefCell::new(CraftUiState::new(gens.clone()))),
                build_doctor_state: Rc::new(RefCell::new(BuildDoctorUiState::new(
                    gens.doctor.clone(),
                ))),
                price_queue_state: Rc::new(RefCell::new(PriceQueueUiState::default())),
                maps_state: Rc::new(RefCell::new(MapsDrawerUiState::default())),
                tablet_relics: HashMap::new(),
                wallet_state: Rc::new(RefCell::new(WalletState::default())),
                pending_wallet_ops: Cell::new(0),
                last_divine_ex_rate: 100.0,
                price_generations: HashMap::new(),
                summary_profit_screen: None,
                summary_profit_screened_key: None,
                summary_profit_gen: Generation::ZERO,
                summary_profit_timer: None,
                action_tx,
                gens,
                focus,
                cdn_warm,
            })),
        };

        // Keep HUD auto-hide paused whenever the user's cursor is reading an open EU5 tooltip!
        // Uses Weak<RefCell<UiState>> to avoid Rc cycles and defers reset_hide_timer via idle_add.
        {
            let state_w = Rc::downgrade(&ui.state);
            tips.set_hover_callback(move |tip_hovered| {
                if tip_hovered {
                    if let Some(state_rc) = state_w.upgrade()
                        && let Ok(mut st) = state_rc.try_borrow_mut()
                        && let Some(id) = st.hide_timer.take()
                    {
                        id.remove();
                    }
                } else {
                    let state_idle = state_w.clone();
                    glib::idle_add_local_once(move || {
                        if let Some(state_rc) = state_idle.upgrade() {
                            OverlayUi { state: state_rc }.reset_hide_timer();
                        }
                    });
                }
            });
        }

        // Open verified PoE 2 Wiki URLs directly from locked tooltip link buttons (no Rc cycle).
        tips.set_open_url_callback(Rc::new(move |url| {
            let _ = wiki_tx.send(UiAction::OpenUrl(url));
        }));

        // Dynamic EU5 tooltips for stateful HUD widgets (all use Weak<RefCell<UiState>>!).
        {
            let state_w = Rc::downgrade(&ui.state);
            tips.attach_dynamic(&badge_lbl, move || {
                let state_rc = state_w.upgrade()?;
                let st = state_rc.try_borrow().ok()?;
                let res = st.current_result.as_ref()?;
                let eval = res
                    .slots
                    .get(st.selected_slot.min(res.slots.len().saturating_sub(1)));
                if !res.price_only
                    && res.waystone.is_none()
                    && let (Some(raw_eval), Some((a_res, a_slot_idx))) = (eval, &st.baseline_a)
                    && !res.candidate_raw.is_empty()
                    && res.candidate_raw != a_res.candidate_raw
                    && let Some(pinned_a) = a_res.slots.get(*a_slot_idx)
                    && let Some(matched_a) = a_res
                        .slots
                        .iter()
                        .find(|sa| sa.slot.eq_ignore_ascii_case(&raw_eval.slot))
                        .or_else(|| {
                            slots_compatible(&pinned_a.slot, &raw_eval.slot).then_some(pinned_a)
                        })
                {
                    let a_name = item_display_name(a_res);
                    let badge_txt = st.badge_lbl.text().to_string();
                    let hint_txt = st.hint_lbl.text().to_string();
                    let diff_eval = diff_eval_vs_baseline(raw_eval, matched_a, &a_name);
                    let mut tip = RichTooltip::new(
                        format!("VS Compare: {badge_txt}"),
                        "build",
                        format!(
                            "Compares this item (B) directly against your pinned [[baseline_vs|Baseline A]] ({a_name})."
                        ),
                    )
                    .badge(if hint_txt.trim().is_empty() {
                        "VS Mode".to_string()
                    } else {
                        hint_txt
                    })
                    .section(
                        "Reading The Diff",
                        "✓ **Green (+%)**: this item (B) beats A on [[combo_dps|DPS]], [[ehp|EHP]], or [[max_hit|Max Hit]].\n✕ **Red (-%)**: Baseline A is stronger.\n• Click **VS ★** in the top bar to return to equipped-gear verdicts.",
                    )
                    .keywords(&["baseline_vs", "combo_dps", "ehp", "max_hit"]);
                    if let Some(first_adv) = diff_eval.advice.first().filter(|s| !s.trim().is_empty()) {
                        tip = tip.note(first_adv.clone());
                    }
                    return Some(tip);
                }
                Some(explain_verdict(res, eval))
            });
        }
        {
            let state_w = Rc::downgrade(&ui.state);
            tips.attach_dynamic(&hint_lbl, move || {
                let state_rc = state_w.upgrade()?;
                let st = state_rc.try_borrow().ok()?;
                let txt = st.hint_lbl.text();
                if txt.trim().is_empty() {
                    return None;
                }
                Some(explain_verdict_hint(txt.as_str()))
            });
        }
        {
            let state_w = Rc::downgrade(&ui.state);
            tips.attach_dynamic(&hist_lbl, move || {
                let state_rc = state_w.upgrade()?;
                let st = state_rc.try_borrow().ok()?;
                let total = st.history.len();
                let pos = st.history_index + 1;
                Some(
                    RichTooltip::new(
                        format!("Item History ({pos}/{total})"),
                        "control",
                        "Step back through your recent comparisons with ‹ and › without re-copying in-game.",
                    )
                    .badge(format!("Keeps last {HISTORY_CAP} items")),
                )
            });
        }
        {
            let state_w = Rc::downgrade(&ui.state);
            tips.attach_dynamic(&maps_btn, move || {
                let state_rc = state_w.upgrade()?;
                let st = state_rc.try_borrow().ok()?;
                let ms = st.maps_state.borrow();
                let s = &ms.session;
                let rate = if s.divine_exalt_rate.is_finite() && s.divine_exalt_rate > 1.0 {
                    s.divine_exalt_rate
                } else {
                    st.last_divine_ex_rate
                };
                Some(explain_maps_header_btn(
                    s.in_map,
                    &s.active_zone,
                    s.div_per_hour,
                    s.maps_completed,
                    rate,
                ))
            });
        }
        {
            let state_w = Rc::downgrade(&ui.state);
            tips.attach_dynamic(&slot_lbl, move || {
                let state_rc = state_w.upgrade()?;
                let st = state_rc.try_borrow().ok()?;
                let txt = st.slot_lbl.text();
                if txt.trim().is_empty() {
                    return None;
                }
                Some(explain_slot_badge(txt.as_str()))
            });
        }
        {
            let state_w = Rc::downgrade(&ui.state);
            tips.attach_dynamic(&plate, move || {
                let state_rc = state_w.upgrade()?;
                let st = state_rc.try_borrow().ok()?;
                let res = st.current_result.as_ref()?;
                Some(explain_item_plate(
                    res.item_header.rarity.as_str(),
                    res.waystone.is_some(),
                ))
            });
        }
        {
            let state_w = Rc::downgrade(&ui.state);
            tips.attach_dynamic(&sub_lbl, move || {
                let state_rc = state_w.upgrade()?;
                let st = state_rc.try_borrow().ok()?;
                let txt = st.sub_lbl.text();
                if txt.trim().is_empty() {
                    return None;
                }
                let is_vs = st.sub_lbl.has_css_class("vs-diff");
                let is_price_only = st.current_result.as_ref().is_some_and(|r| r.price_only);
                Some(explain_subtitle(txt.as_str(), is_vs, is_price_only))
            });
        }
        {
            let state_w = Rc::downgrade(&ui.state);
            tips.attach_dynamic(&footer_lbl, move || {
                let state_rc = state_w.upgrade()?;
                let st = state_rc.try_borrow().ok()?;
                let res = st.current_result.as_ref()?;
                Some(explain_footer(res))
            });
        }
        {
            let state_w = Rc::downgrade(&ui.state);
            tips.attach_dynamic(&price_pill_btn, move || {
                let state_rc = state_w.upgrade()?;
                let st = state_rc.try_borrow().ok()?;
                let res = st.current_result.as_ref()?;
                let active_dec =
                    if !res.price_only && res.waystone.is_none() && !res.slots.is_empty() {
                        let idx = st.selected_slot.min(res.slots.len() - 1);
                        sell_decision_of(&res.slots[idx])
                    } else {
                        None
                    };
                let thresh = res.sell_threshold_ex.unwrap_or(30.0);
                let is_sell = res.price.as_ref().is_some_and(|p| {
                    is_sell_callout_threshold(res.price_only, active_dec, p, thresh)
                });
                Some(explain_price_pill(res, is_sell))
            });
        }
        {
            let state_w = Rc::downgrade(&ui.state);
            let scale_builder = move || -> Option<RichTooltip> {
                let state_rc = state_w.upgrade()?;
                let st = state_rc.try_borrow().ok()?;
                let auto = if st.ui_cfg.auto_scale {
                    compute_monitor_auto_scale(st.mon_metrics)
                } else {
                    1.0
                };
                let detail = format!(
                    "Monitor: {}×{} logical · Auto: {:.0}% · User zoom: {:.0}% · Effective: {:.0}%",
                    st.mon_metrics.width,
                    st.mon_metrics.height,
                    auto * 100.0,
                    st.ui_cfg.scale * 100.0,
                    st.eff_scale * 100.0,
                );
                Some(explain_control("scale", Some(&detail)))
            };
            for (_, handle) in &corner_handles {
                tips.attach_dynamic(handle, scale_builder.clone());
            }
        }

        // Persistent Hero KPI hover tooltips (P9-1: wired once via Weak<RefCell<UiState>>,
        // zero SlotEvaluation cloning on Ctrl+C).
        for slot_idx in 0..4 {
            let root = ui.state.borrow().hero_kpi_slots[slot_idx].root.clone();
            let state_w = ui.downgrade();
            tips.attach_dynamic(&root, move || {
                let state_rc = state_w.upgrade()?;
                let st = state_rc.try_borrow().ok()?;
                let res = st.current_result.as_ref()?;
                if !res.ok || res.slots.is_empty() || res.price_only || res.waystone.is_some() {
                    return None;
                }
                let raw_eval = &res.slots[st.selected_slot.min(res.slots.len() - 1)];
                let effective: Cow<'_, crate::types::SlotEvaluation> =
                    if let Some((ref a_res, a_slot_idx)) = st.baseline_a
                        && !res.candidate_raw.is_empty()
                        && res.candidate_raw != a_res.candidate_raw
                        && let Some(pinned_a) = a_res.slots.get(a_slot_idx)
                        && let Some(matched_a) = a_res
                            .slots
                            .iter()
                            .find(|sa| sa.slot.eq_ignore_ascii_case(&raw_eval.slot))
                            .or_else(|| {
                                slots_compatible(&pinned_a.slot, &raw_eval.slot).then_some(pinned_a)
                            })
                    {
                        let a_name = item_display_name(a_res);
                        Cow::Owned(diff_eval_vs_baseline(raw_eval, matched_a, &a_name))
                    } else {
                        Cow::Borrowed(raw_eval)
                    };
                let lbl = st.hero_kpi_slots[slot_idx].label.text();
                if lbl.trim().is_empty() {
                    return None;
                }
                Some(explain_hero_kpi(lbl.as_str(), effective.as_ref()))
            });
        }

        // ── Drag-to-move (grip + ornate header plate) with 2-tick Wayland gate & 3px threshold ──
        let drag_model = detect_layer_drag_coord_model();
        let wire_drag_handle = |target: &GtkBox, ui_weak: Weak<RefCell<UiState>>| {
            let drag = GestureDrag::new();
            drag.set_button(1);
            let remaining_ticks = Rc::new(Cell::new(0_u8));
            let moved_any = Rc::new(Cell::new(false));
            let detached = Rc::new(Cell::new(false));
            let start_origin = Rc::new(Cell::new((0, 0)));
            let start_xy = Rc::new(Cell::new((0.0_f64, 0.0_f64)));
            let pre_drag_pos = Rc::new(Cell::new((None::<i32>, None::<i32>)));

            {
                let ui_b = ui_weak.clone();
                let moved_b = Rc::clone(&moved_any);
                let ticks_b = Rc::clone(&remaining_ticks);
                let det_b = Rc::clone(&detached);
                let origin_b = start_origin.clone();
                let sxy_b = Rc::clone(&start_xy);
                let pre_b = Rc::clone(&pre_drag_pos);
                drag.connect_drag_begin(move |_, start_x, start_y| {
                    let Some(ui_b) = OverlayUi::upgrade(&ui_b) else {
                        return;
                    };
                    moved_b.set(false);
                    ticks_b.set(0);
                    det_b.set(false);
                    sxy_b.set((start_x, start_y));
                    let tips_c = {
                        let Ok(mut st) = ui_b.state.try_borrow_mut() else {
                            return;
                        };
                        if let Some(id) = st.hide_timer.take() {
                            id.remove();
                        }
                        resize::cancel_pending_resize_pin(&mut st);
                        st.dragging = true;
                        pre_b.set((st.ui_cfg.pos_x, st.ui_cfg.pos_y));
                        let size = (st.win.width(), st.win.height());
                        let pos = st.allocated_origin(size, st.mon_metrics);
                        origin_b.set(pos);
                        st.hud_origin.set(pos);
                        st.tips.clone()
                    };
                    tips_c.set_suppressed(true);
                });
            }
            {
                let ui_u = ui_weak.clone();
                let moved_u = Rc::clone(&moved_any);
                let ticks_u = Rc::clone(&remaining_ticks);
                let det_u = Rc::clone(&detached);
                let origin_u = start_origin.clone();
                let sxy_u = Rc::clone(&start_xy);
                let target_w = target.downgrade();
                drag.connect_drag_update(move |gesture, off_x, off_y| {
                    if ticks_u.get() > 0 {
                        return;
                    }
                    // Ignore sub-3px pointer jitter so clicks & double-clicks never detach dock.
                    if !det_u.get() && off_x.hypot(off_y) < 3.0 {
                        return;
                    }
                    let Some(ui_u) = OverlayUi::upgrade(&ui_u) else {
                        return;
                    };
                    let step_info = {
                        let Ok(mut st) = ui_u.state.try_borrow_mut() else {
                            return;
                        };
                        if !st.dragging {
                            return;
                        }
                        let is_layer = gtk4_layer_shell::is_supported() && st.win.is_layer_window();
                        if !is_layer {
                            let win = st.win.clone();
                            let grip = st.drag_grip.clone();
                            drop(st);
                            if !det_u.get() {
                                det_u.set(true);
                                grip.add_css_class("dragging");
                                let (sx, sy) = sxy_u.get();
                                let (wx, wy) = target_w
                                    .upgrade()
                                    .and_then(|t| {
                                        t.compute_point(
                                            &win,
                                            &gtk4::graphene::Point::new(sx as f32, sy as f32),
                                        )
                                    })
                                    .map(|p| (p.x() as f64, p.y() as f64))
                                    .unwrap_or((sx, sy));
                                if let Some(surf) = win.surface()
                                    && let Ok(tl) = surf.downcast::<gdk::Toplevel>()
                                    && let Some(dev) = gesture.device()
                                {
                                    tl.begin_move(&dev, 1, wx, wy, gesture.current_event_time());
                                }
                            }
                            return;
                        }
                        let (cur_x, cur_y) = st.hud_origin.get();
                        let w = {
                            let ww = st.win.width();
                            if ww > 0 {
                                ww
                            } else {
                                effective_card_width(
                                    &st.ui_cfg,
                                    st.eff_scale,
                                    st.mon_metrics,
                                    st.is_any_drawer_expanded(),
                                )
                            }
                        };
                        let h = {
                            let wh = st.win.height();
                            if wh > 0 { wh } else { 320 }
                        };
                        let (nx, ny) = scaling::compute_layer_drag_position(
                            drag_model,
                            origin_u.get(),
                            (cur_x, cur_y),
                            off_x,
                            off_y,
                            w,
                            h,
                            st.mon_metrics,
                        );
                        let need_detach = !det_u.get();
                        if !need_detach && (nx, ny) == (cur_x, cur_y) {
                            return;
                        }
                        st.hud_origin.set((nx, ny));
                        st.ui_cfg.pos_x = Some(nx);
                        st.ui_cfg.pos_y = Some(ny);
                        (st.win.clone(), st.drag_grip.clone(), nx, ny, need_detach)
                    };
                    let (win, grip, nx, ny, need_detach) = step_info;
                    if need_detach {
                        det_u.set(true);
                        grip.add_css_class("dragging");
                        set_layer_anchor_if_changed(&win, Edge::Bottom, false);
                        set_layer_anchor_if_changed(&win, Edge::Right, false);
                        set_layer_margin_if_changed(&win, Edge::Bottom, 0);
                        set_layer_margin_if_changed(&win, Edge::Right, 0);
                        set_layer_anchor_if_changed(&win, Edge::Top, true);
                        set_layer_anchor_if_changed(&win, Edge::Left, true);
                    }
                    moved_u.set(true);
                    win.set_margin(Edge::Left, nx);
                    win.set_margin(Edge::Top, ny);
                    win.queue_draw();
                    // Niri/Sway deliver absolute offsets from the grab. Never drop the
                    // last motion while waiting for a surface commit on those compositors.
                    if drag_model == LayerDragCoordModel::CumulativeFromGrabStart {
                        return;
                    }
                    ticks_u.set(2);
                    let ticks_clear = Rc::clone(&ticks_u);
                    win.add_tick_callback(move |w, _| {
                        let rem = ticks_clear.get().saturating_sub(1);
                        ticks_clear.set(rem);
                        if rem > 0 {
                            w.queue_draw();
                            glib::ControlFlow::Continue
                        } else {
                            glib::ControlFlow::Break
                        }
                    });
                });
            }
            {
                let ui_e = ui_weak.clone();
                let moved_e = Rc::clone(&moved_any);
                let ticks_e = Rc::clone(&remaining_ticks);
                let det_e = Rc::clone(&detached);
                drag.connect_drag_end(move |_, _, _| {
                    ticks_e.set(0);
                    det_e.set(false);
                    let was_moved = moved_e.replace(false);
                    let Some(ui_e) = OverlayUi::upgrade(&ui_e) else {
                        return;
                    };
                    let (tips_c, grip, tip_ctx, persist) = {
                        let Ok(mut st) = ui_e.state.try_borrow_mut() else {
                            return;
                        };
                        // If double-click `reset_to_dock()` already cleared `st.dragging` / `pos_x`,
                        // do NOT overwrite the snapped dock position with stale drag coordinates.
                        let still_dragging = st.dragging;
                        st.dragging = false;
                        let valid_move = still_dragging
                            && was_moved
                            && st.ui_cfg.pos_x.is_some()
                            && st.ui_cfg.pos_y.is_some();
                        let pos = valid_move.then(|| st.hud_origin.get());
                        let tip_ctx =
                            valid_move.then(|| (st.ui_cfg.clone(), st.eff_scale, st.mon_metrics));
                        (
                            st.tips.clone(),
                            st.drag_grip.clone(),
                            tip_ctx,
                            pos.map(|(x, y)| (st.action_tx.clone(), x, y)),
                        )
                    };
                    grip.remove_css_class("dragging");
                    if let Some((cfg, eff_scale, mon)) = tip_ctx {
                        tips_c.update_context(&cfg, eff_scale, mon);
                    }
                    tips_c.set_suppressed(false);
                    if let Some((tx, x, y)) = persist {
                        let _ = tx.send(UiAction::SetPosition { x, y });
                    }
                    ui_e.reset_hide_timer();
                });
            }
            {
                let ui_c = ui_weak;
                let moved_c = Rc::clone(&moved_any);
                let ticks_c = Rc::clone(&remaining_ticks);
                let det_c = Rc::clone(&detached);
                let pre_c = Rc::clone(&pre_drag_pos);
                drag.connect_cancel(move |_, _| {
                    ticks_c.set(0);
                    let was_moved = moved_c.replace(false);
                    det_c.set(false);
                    let Some(ui_c) = OverlayUi::upgrade(&ui_c) else {
                        return;
                    };
                    let (tips_c, grip, restore_ctx) = {
                        let Ok(mut st) = ui_c.state.try_borrow_mut() else {
                            return;
                        };
                        let was_dragging = st.dragging;
                        st.dragging = false;
                        let restore_ctx = if was_dragging && was_moved {
                            let (px, py) = pre_c.get();
                            st.ui_cfg.pos_x = px;
                            st.ui_cfg.pos_y = py;
                            Some((st.ui_cfg.clone(), st.eff_scale, st.mon_metrics))
                        } else {
                            None
                        };
                        (st.tips.clone(), st.drag_grip.clone(), restore_ctx)
                    };
                    grip.remove_css_class("dragging");
                    if let Some((cfg, eff_scale, mon)) = restore_ctx {
                        ui_c.refresh_window_width_only();
                        tips_c.update_context(&cfg, eff_scale, mon);
                    }
                    tips_c.set_suppressed(false);
                    ui_c.reset_hide_timer();
                });
            }
            target.add_controller(drag);
        };
        wire_drag_handle(&drag_grip, ui.downgrade());
        wire_drag_handle(&plate, ui.downgrade());

        // Double-click drag grip snaps back cleanly to docked corner.
        {
            let dbl = GestureClick::new();
            dbl.set_button(1);
            let ui_d = ui.downgrade();
            dbl.connect_released(move |_, n_press, _, _| {
                if n_press == 2
                    && let Some(ui_d) = OverlayUi::upgrade(&ui_d)
                {
                    ui_d.reset_to_dock();
                }
            });
            drag_grip.add_controller(dbl);
        }

        for (corner, handle) in &corner_handles {
            resize::wire(handle, *corner, ui.clone(), drag_model);
        }

        // Ctrl + Mouse Scroll anywhere on the HUD zooms smoothly ±5% (Capture phase so child
        // ScrolledWindows on Breakdown / Full PoB / Guide / Price never swallow Ctrl+Scroll).
        // Clamped to active effective-scale bounds and coalesced without full widget teardown per detent.
        {
            let scroll = EventControllerScroll::new(EventControllerScrollFlags::VERTICAL);
            scroll.set_propagation_phase(gtk4::PropagationPhase::Capture);
            let ui_sc = ui.downgrade();
            scroll.connect_scroll(move |ctrl, _dx, dy| {
                let state = ctrl.current_event_state();
                if !state.contains(gdk::ModifierType::CONTROL_MASK) || dy.abs() < 1e-6 {
                    return glib::Propagation::Proceed;
                }
                let Some(ui_sc) = OverlayUi::upgrade(&ui_sc) else {
                    return glib::Propagation::Proceed;
                };
                if ui_sc.state.borrow().resize_drag.is_some() {
                    return glib::Propagation::Stop;
                }
                let step = if dy < 0.0 { 0.05 } else { -0.05 };
                let (cur, auto) = {
                    let st = ui_sc.state.borrow();
                    let a = if st.ui_cfg.auto_scale {
                        compute_monitor_auto_scale(st.mon_metrics)
                    } else {
                        1.0
                    };
                    (st.ui_cfg.scale, a)
                };
                let (lo, hi) = user_scale_bounds_for_auto(auto);
                let cur_clamped = UiConfig::clamp_scale(cur).clamp(lo, hi);
                let next = UiConfig::clamp_scale(((cur_clamped + step) * 20.0).round() / 20.0)
                    .clamp(lo, hi);
                if (next - cur).abs() >= 0.005 {
                    ui_sc.apply_ctrl_scroll_zoom(next);
                }
                glib::Propagation::Stop
            });
            win.add_controller(scroll);
        }

        // Monitor / resolution change listeners so window & fonts re-adapt automatically!
        if let Some(display) = gdk::Display::default() {
            let state_w = ui.downgrade();
            display.monitors().connect_items_changed(move |_, _, _, _| {
                if let Some(ui_m) = OverlayUi::upgrade(&state_w) {
                    ui_m.refresh_monitor_scaling();
                }
            });
        }
        {
            let ui_r = ui.downgrade();
            win.connect_realize(move |w| {
                let Some(ui_now) = OverlayUi::upgrade(&ui_r) else {
                    return;
                };
                if let Some(surf) = w.surface() {
                    let ui_e = ui_r.clone();
                    surf.connect_enter_monitor(move |_, mon| {
                        let Some(ui_e) = OverlayUi::upgrade(&ui_e) else {
                            return;
                        };
                        ui_e.refresh_monitor_scaling();
                        let old_watch = {
                            let Ok(mut st) = ui_e.state.try_borrow_mut() else {
                                return;
                            };
                            if let Some((ref prev_w, _)) = st.mon_geom_watch
                                && prev_w.upgrade().as_ref() == Some(mon)
                            {
                                return;
                            }
                            st.mon_geom_watch.take()
                        };
                        if let Some((prev_w, old_sig)) = old_watch
                            && let Some(prev_mon) = prev_w.upgrade()
                        {
                            prev_mon.disconnect(old_sig);
                        }
                        let state_w = ui_e.downgrade();
                        let sig_id = mon.connect_geometry_notify(move |_| {
                            if let Some(ui_m) = OverlayUi::upgrade(&state_w) {
                                ui_m.refresh_monitor_scaling();
                            }
                        });
                        if let Ok(mut st) = ui_e.state.try_borrow_mut() {
                            st.mon_geom_watch = Some((mon.downgrade(), sig_id));
                        } else {
                            mon.disconnect(sig_id);
                        }
                    });
                }
                ui_now.refresh_monitor_scaling();
            });
        }

        // Keep the daemon window alive across monitor unplug / DPMS / compositor close events.
        {
            let ui_c = ui.downgrade();
            win.connect_close_request(move |_| {
                if let Some(ui_c) = OverlayUi::upgrade(&ui_c) {
                    ui_c.hide();
                }
                glib::Propagation::Stop
            });
        }

        // Close button
        {
            let ui_c = ui.downgrade();
            close_btn.connect_clicked(move |_| {
                if let Some(ui_c) = OverlayUi::upgrade(&ui_c) {
                    ui_c.hide();
                }
            });
        }
        // History steppers
        {
            let ui_c = ui.downgrade();
            hist_prev_btn.connect_clicked(move |_| {
                if let Some(ui_c) = OverlayUi::upgrade(&ui_c) {
                    ui_c.step_history(-1);
                }
            });
        }
        {
            let ui_c = ui.downgrade();
            hist_next_btn.connect_clicked(move |_| {
                if let Some(ui_c) = OverlayUi::upgrade(&ui_c) {
                    ui_c.step_history(1);
                }
            });
        }
        // Baseline A vs B toggle
        {
            let ui_c = ui.downgrade();
            vs_btn.connect_clicked(move |_| {
                if let Some(ui_c) = OverlayUi::upgrade(&ui_c) {
                    ui_c.toggle_baseline_a();
                }
            });
        }
        // Maps & Session header drawer toggle
        {
            let ui_c = ui.downgrade();
            maps_btn.connect_clicked(move |_| {
                if let Some(ui_c) = OverlayUi::upgrade(&ui_c) {
                    ui_c.toggle_maps_drawer();
                }
            });
        }
        // 1-click Dock Position Flip (Left <-> Right)
        {
            let ui_c = ui.downgrade();
            dock_btn.connect_clicked(move |_| {
                if let Some(ui_c) = OverlayUi::upgrade(&ui_c) {
                    ui_c.flip_dock();
                }
            });
        }
        // Pin toggle
        {
            let ui_c = ui.downgrade();
            pin_btn.connect_clicked(move |_| {
                if let Some(ui_c) = OverlayUi::upgrade(&ui_c) {
                    ui_c.toggle_pin();
                }
            });
        }
        // Sync button (icon-only; dims & marks active while syncing)
        {
            let ui_c = ui.downgrade();
            sync_btn.connect_clicked(move |btn| {
                let Some(ui_c) = OverlayUi::upgrade(&ui_c) else {
                    return;
                };
                let tx = {
                    let mut st = ui_c.state.borrow_mut();
                    if st.syncing {
                        return;
                    }
                    st.syncing = true;
                    st.action_tx.clone()
                };
                btn.add_css_class("active");
                btn.set_sensitive(false);
                let _ = tx.send(UiAction::SyncNow);
            });
        }
        // Compact toggle
        {
            let ui_c = ui.downgrade();
            compact_btn.connect_clicked(move |_| {
                if let Some(ui_c) = OverlayUi::upgrade(&ui_c) {
                    ui_c.toggle_compact();
                }
            });
        }
        // Clickable async Price Pill: auto-pin HUD & jump to Price tab
        {
            let ui_c = ui.downgrade();
            price_pill_btn.connect_clicked(move |_| {
                if let Some(ui_c) = OverlayUi::upgrade(&ui_c) {
                    ui_c.open_price_tab_pinned();
                }
            });
        }
        // Persistent nav_row tooltips (dynamic for tab 0 and Equip) & click handlers (wired ONCE!)
        {
            let state_w = ui.downgrade();
            tips.attach_dynamic(&nav_tab_btns[0], move || {
                let state_rc = state_w.upgrade()?;
                let st = state_rc.try_borrow().ok()?;
                let is_err = st.current_result.as_ref().is_some_and(|r| {
                    !r.price_only && r.waystone.is_none() && (!r.ok || r.slots.is_empty())
                });
                if is_err {
                    Some(
                        RichTooltip::new(
                            "Comparison Error",
                            "control",
                            "Explains why this item could not be equipped or simulated on your active build.",
                        )
                        .note("You can still check market value or crafting odds on the Price and Craft tabs when available."),
                    )
                } else {
                    Some(explain_control("tab_summary", None))
                }
            });
        }
        {
            let state_w = ui.downgrade();
            tips.attach_dynamic(&nav_equip_btn, move || {
                let state_rc = state_w.upgrade()?;
                let st = state_rc.try_borrow().ok()?;
                let sim_sock = st.current_result.as_ref().is_some_and(|r| {
                    !r.slots.is_empty()
                        && r.slots[st.selected_slot.min(r.slots.len() - 1)].simulated_socket
                });
                if sim_sock {
                    Some(
                        RichTooltip::new(
                            "Simulated Jewel Socket",
                            "control",
                            "Previews this jewel as if socketed, because your passive tree has no open Jewel Socket yet.",
                        )
                        .badge("No Socket Allocated")
                        .section(
                            "How To Equip",
                            "• Allocate a Jewel Socket on your passive tree in PoE 2.\n• Click [[hud_sync|Sync]] so the overlay sees the new slot.",
                        )
                        .keywords(&["hud_sync", "combo_dps", "ehp"]),
                    )
                } else {
                    Some(explain_control("equip", None))
                }
            });
        }
        for (tab_id, btn) in ALL_TABS.into_iter().zip(nav_tab_btns.iter()) {
            let ui_c = ui.downgrade();
            btn.connect_clicked(move |_| {
                let Some(ui_c) = OverlayUi::upgrade(&ui_c) else {
                    return;
                };
                let (changed, collapsed_width, maps_was_open, entered_craft) = {
                    let mut s = ui_c.state.borrow_mut();
                    let was_maps = s.maps_state.borrow().open;
                    if !was_maps && s.active_tab == tab_id {
                        (false, false, false, false)
                    } else {
                        let collapsed = Self::collapse_all_drawers_in_state(&mut s);
                        s.active_tab = tab_id;
                        (true, collapsed, was_maps, tab_id == ActiveTab::Craft)
                    }
                };
                if entered_craft {
                    ui_c.ensure_craft_report_requested();
                }
                if maps_was_open {
                    ui_c.render_selected();
                } else if changed {
                    ui_c.render_body_only();
                }
                if collapsed_width {
                    ui_c.refresh_window_width_only();
                }
                if changed {
                    ui_c.reset_hide_timer();
                }
            });
        }
        {
            let ui_c = ui.downgrade();
            nav_equip_btn.connect_clicked(move |btn| {
                let Some(ui_c) = OverlayUi::upgrade(&ui_c) else {
                    return;
                };
                let req = {
                    let mut st_b = ui_c.state.borrow_mut();
                    if st_b.in_flight_equips > 0 {
                        return;
                    }
                    let Some(res) = st_b.current_result.as_ref() else {
                        return;
                    };
                    if !res.ok || res.slots.is_empty() || res.price_only || res.waystone.is_some() {
                        return;
                    }
                    let eval = &res.slots[st_b.selected_slot.min(res.slots.len() - 1)];
                    if eval.simulated_socket {
                        return;
                    }
                    let raw = res.candidate_raw.clone();
                    let slot_name = eval.slot.clone();
                    st_b.in_flight_equips += 1;
                    (st_b.action_tx.clone(), raw, slot_name)
                };
                btn.set_label("Equipping…");
                btn.set_sensitive(false);
                let _ = req.0.send(UiAction::Equip {
                    item_text: req.1,
                    slot: req.2,
                });
            });
        }
        // Hover to pause auto-hide (and allow on-demand keyboard input only when Entry widgets exist)
        let motion = EventControllerMotion::new();
        {
            let ui_e = ui.downgrade();
            motion.connect_enter(move |_, _, _| {
                let Some(ui_e) = OverlayUi::upgrade(&ui_e) else {
                    return;
                };
                let (win, has_entries) = {
                    let Ok(mut st) = ui_e.state.try_borrow_mut() else {
                        return;
                    };
                    st.hovered = true;
                    if let Some(id) = st.hide_timer.take() {
                        id.remove();
                    }
                    (st.win.clone(), st.has_editable_entries)
                };
                Self::apply_layer_keyboard_mode(&win, true, has_entries);
            });
        }
        {
            let ui_l = ui.downgrade();
            motion.connect_leave(move |_| {
                let Some(ui_l) = OverlayUi::upgrade(&ui_l) else {
                    return;
                };
                let (win, has_entries) = {
                    let Ok(mut st) = ui_l.state.try_borrow_mut() else {
                        return;
                    };
                    st.hovered = false;
                    (st.win.clone(), st.has_editable_entries)
                };
                Self::apply_layer_keyboard_mode(&win, false, has_entries);
                if win.is_visible() {
                    ui_l.reset_hide_timer();
                }
            });
        }
        win.add_controller(motion);

        // When the overlay holds keyboard focus (e.g. while typing in the Pool search box),
        // Escape collapses the expanded drawer cleanly back to compact HUD width.
        {
            let key_ctrl = EventControllerKey::new();
            key_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);
            let ui_k = ui.downgrade();
            key_ctrl.connect_key_pressed(move |_, key, _, _| {
                if key == gdk::Key::Escape
                    && let Some(ui_k) = OverlayUi::upgrade(&ui_k)
                    && ui_k.collapse_any_drawer_if_expanded()
                {
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
            win.add_controller(key_ctrl);
        }

        ui
    }
}
