mod assets;
mod build_drawer;
mod craft_tab;
pub(crate) mod format;
mod maps_drawer;
mod scaling;
mod tabs;
mod theme;
mod tooltip;
mod tooltip_content;
mod tooltip_style;

use crate::config::UiConfig;
use crate::craft::{BudgetMode, WalletState, WalletValuationMode};
use crate::focus_watch::{self, FocusContext, FocusSnapshot};
use crate::maps::{
    BuildRegexContext, MapSessionSnapshot, RegexMode, TabletRelicKind, TabletRelicReport,
};
use crate::types::{
    BuildDoctorReport, ComparisonResult, GuideItemMatch, GuideProgress, PriceEstimate,
    PriceQueryOptions, SlotEvaluation,
};
use crate::ui::assets::{
    ICON_DRAG_GRIP, ICON_FIXER_WARN, ICON_MAPS, ICON_PIN, ICON_PRICE, ICON_RESIZE_GRIP, ICON_SYNC,
    ICON_VS, header_endcaps, icon_label, icon_widget, plate_variant, set_currency_orb, set_icon,
};
use crate::ui::build_drawer::BuildDoctorUiState;
use crate::ui::format::{
    DEEP_TAB_MAX_H, canonical_decision, clear_box, decision_of, diff_eval_vs_baseline, fmt_pct,
    format_price_pill_text, is_offline_estimate, is_sell_callout_threshold, item_display_name,
    item_title_lines, pct_delta, rule, sell_decision_of, slot_family, slots_compatible,
    visual_decision,
};
use crate::ui::maps_drawer::{MapsDrawerHandles, MapsDrawerUiState, build_maps_drawer};
use crate::ui::scaling::{
    MonitorMetrics, clamp_window_pos, compute_monitor_auto_scale, effective_scale,
    resolved_window_top_left, scale_from_resize_drag, scale_px, scaled_card_width,
    scaled_scroll_max_height,
};
use crate::ui::craft_tab::{
    CraftPoolFilter, CraftSubTab, CraftUiState, build_craft_body, compute_expanded_card_width,
    compute_expanded_scroll_max_height, expanded_chrome_headroom,
};
use crate::ui::tabs::{
    DumpQueueSort, GuideUiState, PriceDraft, PriceQueueUiState, build_base_hint_strip,
    build_breakdown_body, build_full_pob_body, build_guide_body, build_hero_kpis,
    build_meta_demand_strip, build_price_body, build_price_kpis, build_summary_body,
    build_tablet_relic_body, build_tablet_relic_kpis, build_waystone_body, build_waystone_kpis,
    format_preset_display_name, should_show_base_craft_hint, should_show_meta_demand,
};
use crate::ui::theme::{build_css_scaled, is_poe2_theme};
use crate::ui::tooltip::TooltipManager;
use crate::ui::tooltip_content::{
    RichTooltip, explain_control, explain_footer, explain_item_plate, explain_maps_header_btn,
    explain_price_pill, explain_prop_chip, explain_slot_badge, explain_subtitle, explain_verdict,
    explain_verdict_hint,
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
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::mpsc;

#[derive(Debug, Clone)]
pub enum UiAction {
    Equip { item_text: String, slot: String },
    SyncNow,
    SetAnchor(String),
    SetPosition { x: i32, y: i32 },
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
        options: PriceQueryOptions,
        persist_prefs: bool,
        generation: u64,
    },
    CycleSellStrictness,
    RequestCraftReport {
        candidate_raw: String,
        slot: String,
        generation: u64,
    },
    SolveCraftPlan {
        candidate_raw: String,
        slot: String,
        targets: Vec<crate::craft::solver::CraftTargetSpec>,
        mode: crate::craft::solver::SolveMode,
        budget_ex: Option<f64>,
        generation: u64,
    },
    EvalVirtualBenchPob {
        virtual_raw: String,
        slot: String,
        generation: u64,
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
        generation: u64,
    },
    CopyPriceText(String),
    CopyRegexText(String),
    ResetMapSession,
    RequestMapSession,
    OpenUrl(String),
}

fn flip_anchor_horizontal(anchor: &str) -> &'static str {
    match anchor.trim() {
        "top-left" => "top-right",
        "bottom-left" => "bottom-right",
        "bottom-right" => "bottom-left",
        _ => "top-left",
    }
}

fn dock_flip_glyph(anchor: &str) -> &'static str {
    match anchor.trim() {
        "top-left" | "bottom-left" => "◨",
        _ => "◧",
    }
}

const HISTORY_CAP: usize = 8;
const PLATE_VARIANTS: [&str; 5] = ["rare", "unique", "magic", "currency", "waystone"];
/// Header endcap filigree size (logical px) for two-line (name + base) vs single-line plates.
const ENDCAP_PX_TWO_LINE: i32 = 42;
const ENDCAP_PX_ONE_LINE: i32 = 32;

fn clear_flow_box(fb: &FlowBox) {
    while let Some(c) = fb.first_child() {
        fb.remove(&c);
    }
}

/// Engraved PoE 2 divider (vector `divider-ornate.svg`, 260×9) or the plain CSS hairline when the
/// asset cache is unavailable. Returns `(widget, optional Picture)` so live scaling can resize it.
fn ornate_divider(scale: f64) -> (Widget, Option<Picture>) {
    if assets::asset_path(assets::DIVIDER_ORNATE).is_some() {
        let pic = assets::picture_widget(
            assets::DIVIDER_ORNATE,
            scale_px(260, scale, 180),
            scale_px(9, scale, 6),
        );
        pic.add_css_class("rule-ornate");
        pic.set_halign(Align::Center);
        pic.set_hexpand(false);
        pic.set_vexpand(false);
        let w: Widget = pic.clone().upcast();
        (w, Some(pic))
    } else {
        (rule().upcast(), None)
    }
}
const DECISIONS: [&str; 5] = ["d-massive", "d-good", "d-analyze", "d-bad", "d-unusable"];
const ALL_TABS: [ActiveTab; 6] = [
    ActiveTab::Summary,
    ActiveTab::Breakdown,
    ActiveTab::FullPob,
    ActiveTab::Guide,
    ActiveTab::Price,
    ActiveTab::Craft,
];

fn corner_asset_names(poe2: bool) -> [&'static str; 4] {
    if poe2 {
        [
            "corner-tl.svg",
            "corner-tr.svg",
            "corner-bl.svg",
            "corner-br.svg",
        ]
    } else {
        [
            "corner-tl-slate.svg",
            "corner-tr-slate.svg",
            "corner-bl-slate.svg",
            "corner-br-slate.svg",
        ]
    }
}

fn tab_index(tab: ActiveTab) -> usize {
    match tab {
        ActiveTab::Summary => 0,
        ActiveTab::Breakdown => 1,
        ActiveTab::FullPob => 2,
        ActiveTab::Guide => 3,
        ActiveTab::Price => 4,
        ActiveTab::Craft => 5,
    }
}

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

fn error_has_craft_tab(res: &ComparisonResult) -> bool {
    !res.price_only
        && res.waystone.is_none()
        && !crate::maps::is_tablet_or_relic(&res.candidate_raw)
        && !res.candidate_raw.is_empty()
        && !res.item_header.item_class.trim().is_empty()
}

fn result_supports_drawer(res: &ComparisonResult, has_tablet_relic: bool, drawer: &str) -> bool {
    let is_waystone = res.waystone.is_some();
    match drawer {
        "craft" => {
            !res.price_only
                && !is_waystone
                && !has_tablet_relic
                && ((res.ok && !res.slots.is_empty()) || error_has_craft_tab(res))
        }
        "doctor" | "guide" => {
            !res.price_only && !is_waystone && !has_tablet_relic && res.ok && !res.slots.is_empty()
        }
        "queue" | "price" => {
            !is_waystone
                && (res.price_only
                    || res.price.is_some()
                    || (!has_tablet_relic && res.ok && !res.slots.is_empty()))
        }
        _ => false,
    }
}

/// Enforces the invariant that ONLY the active tab's in-place drawer (or the Maps header drawer)
/// can expand the HUD window.
fn any_drawer_expanded_for(
    active_tab: ActiveTab,
    craft_expanded: bool,
    doctor_expanded: bool,
    queue_expanded: bool,
    maps_open: bool,
) -> bool {
    maps_open
        || (active_tab == ActiveTab::Craft && craft_expanded)
        || (active_tab == ActiveTab::Guide && doctor_expanded)
        || (active_tab == ActiveTab::Price && queue_expanded)
}

fn effective_card_width(
    cfg: &UiConfig,
    eff_scale: f64,
    mon: MonitorMetrics,
    drawer_expanded: bool,
) -> i32 {
    let compact_w = scaled_card_width(cfg, eff_scale, mon);
    if drawer_expanded {
        compute_expanded_card_width(compact_w, eff_scale, mon)
    } else {
        compact_w
    }
}

/// Estimates the overlay window height for viewport clamping & drag-origin preservation.
///
/// - When `drawer_expanded == true`, reserves the exact `expanded_chrome_headroom(eff_scale)`
///   plus `compute_expanded_scroll_max_height` so the expanded drawer never clips below the screen.
/// - When `drawer_expanded == false`, NEVER trusts stale expanded `live_win_h`; prefers the
///   freshly measured collapsed card height (capped conservatively) so user-dragged lower-half
///   HUDs stay at their dragged `pos_y` instead of jumping to the top of the screen on collapse.
fn estimate_layout_height(
    live_win_h: i32,
    measured_card_h: i32,
    eff_scale: f64,
    mon: MonitorMetrics,
    drawer_expanded: bool,
) -> i32 {
    let chrome_h = expanded_chrome_headroom(eff_scale);
    let compact_scroll = scaling::scaled_scroll_max_height(DEEP_TAB_MAX_H, eff_scale, mon);
    if drawer_expanded {
        let base_h = if live_win_h > 0 { live_win_h } else { 320 };
        let exp_scroll = compute_expanded_scroll_max_height(compact_scroll, eff_scale, mon);
        base_h.max(exp_scroll + chrome_h)
    } else {
        let fallback_h = scaling::scale_px(320, eff_scale, 220);
        let conservative_cap = (compact_scroll + chrome_h).max(fallback_h);
        if measured_card_h > 0 {
            measured_card_h.min(conservative_cap)
        } else if live_win_h > 0 {
            live_win_h.min(fallback_h)
        } else {
            fallback_h
        }
    }
}

/// Resolves the active `gdk::Monitor` and its logical pixel dimensions (`MonitorMetrics`)
/// for monitor-adaptive scaling, drag clamping, and tooltip placement.
fn resolve_active_monitor(
    win: &ApplicationWindow,
    cfg: &UiConfig,
) -> (Option<gdk::Monitor>, MonitorMetrics) {
    let Some(display) = gdk::Display::default() else {
        return (None, MonitorMetrics::default());
    };
    let monitors = display.monitors();
    let want = cfg
        .monitor
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let mut chosen: Option<gdk::Monitor> = None;
    if let Some(want_conn) = want {
        for i in 0..monitors.n_items() {
            if let Some(obj) = monitors.item(i)
                && let Ok(mon) = obj.downcast::<gdk::Monitor>()
                && mon
                    .connector()
                    .is_some_and(|c| c.eq_ignore_ascii_case(want_conn))
            {
                chosen = Some(mon);
                break;
            }
        }
    }
    if chosen.is_none()
        && let Some(surf) = win.surface()
    {
        chosen = display.monitor_at_surface(&surf);
    }
    if chosen.is_none() && monitors.n_items() > 0
        && let Some(obj) = monitors.item(0)
        && let Ok(mon) = obj.downcast::<gdk::Monitor>()
    {
        chosen = Some(mon);
    }

    let metrics = chosen
        .as_ref()
        .map(|m| {
            let g = m.geometry();
            if g.width() > 0 && g.height() > 0 {
                MonitorMetrics {
                    width: g.width(),
                    height: g.height(),
                }
            } else {
                MonitorMetrics::default()
            }
        })
        .unwrap_or_default();

    (chosen, metrics)
}

/// Pure cache key for `CssProvider::load_from_data`: skips reparsing ~77 KB of CSS on
/// Dock Flip, Reset-to-Dock, and non-theme `config.toml` reloads when unchanged.
pub(crate) fn css_cache_key(cfg: &UiConfig, eff_scale: f64) -> (String, u32, i32) {
    let op = if cfg.opacity.is_finite() {
        cfg.opacity.clamp(0.4, 1.0)
    } else {
        0.94
    };
    let sc = if eff_scale.is_finite() { eff_scale } else { 1.0 };
    (
        cfg.theme.trim().to_ascii_lowercase(),
        (op * 100.0).round() as u32,
        (sc * 100.0).round() as i32,
    )
}

/// Captures the exact subset of `res.price` that changes the `Summary` tab body
/// (SELL! callout banner visibility/text, or divine rate for breakage fix estimates),
/// allowing async `PriceUpdate`s to skip rebuilding `Summary` (~80%+ of items) when identical.
fn summary_price_signature(
    res: &ComparisonResult,
    selected_slot: usize,
) -> (bool, Option<(u64, u64, u64)>, Option<u64>) {
    if res.price_only || res.waystone.is_some() || res.slots.is_empty() {
        return (false, None, None);
    }
    let idx = selected_slot.min(res.slots.len() - 1);
    let eval = &res.slots[idx];
    let active_decision = sell_decision_of(eval);
    let sell_thresh = res.sell_threshold_ex.unwrap_or(30.0);
    let (is_sell, sell_vals) = match res.price.as_ref() {
        Some(p) => {
            let sell = is_sell_callout_threshold(false, active_decision, p, sell_thresh);
            let vals = sell.then_some((
                (p.fair_ex * 10.0).round().to_bits(),
                (p.quick_sell_ex * 10.0).round().to_bits(),
                p.divine_ex_rate.round().to_bits(),
            ));
            (sell, vals)
        }
        None => (false, None),
    };
    let breakage_div = eval
        .breakage
        .as_ref()
        .filter(|b| !b.summary.trim().is_empty() || !b.issues.is_empty())
        .map(|_| {
            res.price
                .as_ref()
                .map(|p| p.divine_ex_rate)
                .filter(|r| r.is_finite() && *r > 1.0)
                .unwrap_or(100.0)
                .round()
                .to_bits()
        });
    (is_sell, sell_vals, breakage_div)
}

#[allow(clippy::too_many_arguments)]
fn apply_window_layout(
    win: &ApplicationWindow,
    card: &GtkBox,
    cfg: &UiConfig,
    eff_scale: f64,
    mon: MonitorMetrics,
    explicit_monitor: Option<&gdk::Monitor>,
    hud_origin: &Cell<(i32, i32)>,
    craft_expanded: bool,
) {
    let target_w = effective_card_width(cfg, eff_scale, mon, craft_expanded);
    card.set_size_request(target_w, -1);
    win.set_default_size(target_w, -1);
    win.queue_resize();

    let measured_card_h = if !craft_expanded {
        let (min_w, _, _, _) = card.measure(Orientation::Horizontal, -1);
        let (min_h, nat_h, _, _) = card.measure(Orientation::Vertical, target_w.max(min_w));
        nat_h.max(min_h)
    } else {
        0
    };
    let est_h = estimate_layout_height(win.height(), measured_card_h, eff_scale, mon, craft_expanded);
    let (resolved_x, resolved_y) = resolved_window_top_left(cfg, target_w, est_h, mon);
    hud_origin.set((resolved_x, resolved_y));

    if !gtk4_layer_shell::is_supported() || !win.is_layer_window() {
        return;
    }

    for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
        win.set_anchor(edge, false);
        win.set_margin(edge, 0);
    }

    if cfg.pos_x.is_some() && cfg.pos_y.is_some() {
        win.set_anchor(Edge::Top, true);
        win.set_anchor(Edge::Left, true);
        win.set_margin(Edge::Left, resolved_x);
        win.set_margin(Edge::Top, resolved_y);
    } else {
        let eff_margin_x = if craft_expanded && mon.width > 0 {
            cfg.margin_x.min((mon.width - target_w).max(0))
        } else {
            cfg.margin_x
        };
        let eff_margin_y = if craft_expanded && mon.height > 0 {
            cfg.margin_y.min((mon.height - est_h).max(0))
        } else {
            cfg.margin_y
        };
        match cfg.anchor.as_str() {
            "top-left" => {
                win.set_anchor(Edge::Top, true);
                win.set_anchor(Edge::Left, true);
                win.set_margin(Edge::Top, eff_margin_y);
                win.set_margin(Edge::Left, eff_margin_x);
            }
            "bottom-left" => {
                win.set_anchor(Edge::Bottom, true);
                win.set_anchor(Edge::Left, true);
                win.set_margin(Edge::Bottom, eff_margin_y);
                win.set_margin(Edge::Left, eff_margin_x);
            }
            "bottom-right" => {
                win.set_anchor(Edge::Bottom, true);
                win.set_anchor(Edge::Right, true);
                win.set_margin(Edge::Bottom, eff_margin_y);
                win.set_margin(Edge::Right, eff_margin_x);
            }
            _ => {
                win.set_anchor(Edge::Top, true);
                win.set_anchor(Edge::Right, true);
                win.set_margin(Edge::Top, eff_margin_y);
                win.set_margin(Edge::Right, eff_margin_x);
            }
        }
    }

    let want_pinned_mon = cfg
        .monitor
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| !s.is_empty());
    if want_pinned_mon {
        win.set_monitor(explicit_monitor);
    } else {
        win.set_monitor(None);
    }
}

struct UiState {
    css_provider: CssProvider,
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
    nav_row: GtkBox,
    nav_tab_btns: [Button; 6],
    nav_price_icon: Image,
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
    scale_badge: Button,
    resize_grip: GtkBox,
    resize_grip_icon: Image,
    mon_geom_watch: Option<(glib::WeakRef<gdk::Monitor>, glib::SignalHandlerId)>,
    hide_timer: Option<glib::SourceId>,
    focus_hide_timer: Option<glib::SourceId>,
    scale_persist_timer: Option<glib::SourceId>,
    hovered: bool,
    dragging: bool,
    resizing: bool,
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
    current_decision: Option<&'static str>,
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
    price_generations: HashMap<String, u64>,
    action_tx: mpsc::Sender<UiAction>,
}

impl UiState {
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
            .unwrap_or(if self.last_divine_ex_rate.is_finite() && self.last_divine_ex_rate > 1.0 {
                self.last_divine_ex_rate
            } else {
                100.0
            })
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
    pub fn build(app: &Application, cfg: &UiConfig, action_tx: mpsc::Sender<UiAction>) -> Self {
        // Warm the local-only official currency artwork cache (single background thread, once).
        assets::warm_cdn_icons();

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
        let loaded_css_key = css_cache_key(cfg, eff_scale);
        provider.load_from_data(&build_css_scaled(cfg, eff_scale));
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
        drag_grip.append(&drag_grip_icon);
        tips.attach(&drag_grip, explain_control("drag", None));

        let badge_lbl = Label::new(Some("PoB 2"));
        badge_lbl.add_css_class("verdict");
        badge_lbl.set_max_width_chars(20);
        let hint_lbl = Label::new(Some(""));
        hint_lbl.add_css_class("verdict-hint");
        hint_lbl.set_valign(Align::Baseline);
        hint_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        hint_lbl.set_max_width_chars(16);
        badge_lbl.set_valign(Align::Baseline);
        let spacer = GtkBox::new(Orientation::Horizontal, 0);
        spacer.set_hexpand(true);

        let hist_box = GtkBox::new(Orientation::Horizontal, 1);
        let hist_prev_btn = Button::with_label("‹");
        hist_prev_btn.add_css_class("hist-btn");
        hist_prev_btn.set_valign(Align::Center);
        tips.attach(&hist_prev_btn, explain_control("hist_prev", None));
        hist_prev_btn.set_visible(false);

        let hist_lbl = Label::new(Some("1/1"));
        hist_lbl.add_css_class("hist-lbl");
        hist_lbl.set_valign(Align::Center);
        hist_lbl.set_visible(false);

        let hist_next_btn = Button::with_label("›");
        hist_next_btn.add_css_class("hist-btn");
        hist_next_btn.set_valign(Align::Center);
        tips.attach(&hist_next_btn, explain_control("hist_next", None));
        hist_next_btn.set_visible(false);
        hist_box.append(&hist_prev_btn);
        hist_box.append(&hist_lbl);
        hist_box.append(&hist_next_btn);

        let slot_lbl = Label::new(Some(""));
        slot_lbl.add_css_class("slot-name");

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
        tips.attach(&vs_btn, explain_control("vs", None));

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
        tips.attach(&dock_btn, explain_control("dock", None));

        let pin_btn = Button::new();
        let pin_icon = icon_widget(ICON_PIN, scale_px(12, eff_scale, 10));
        pin_btn.set_child(Some(&pin_icon));
        pin_btn.add_css_class("hdr-btn");
        pin_btn.add_css_class("icon-only");
        pin_btn.set_valign(Align::Center);
        tips.attach(&pin_btn, explain_control("pin", None));

        let sync_btn = Button::new();
        let sync_icon = icon_widget(ICON_SYNC, scale_px(13, eff_scale, 10));
        sync_btn.set_child(Some(&sync_icon));
        sync_btn.add_css_class("hdr-btn");
        sync_btn.add_css_class("icon-only");
        sync_btn.set_valign(Align::Center);
        tips.attach(&sync_btn, explain_control("sync", None));

        let compact_btn = Button::with_label(if cfg.compact_default { "⊞" } else { "⊟" });
        compact_btn.add_css_class("hdr-btn");
        compact_btn.set_valign(Align::Center);
        tips.attach(&compact_btn, explain_control("compact", None));

        let close_btn = Button::with_label("×");
        close_btn.add_css_class("close-btn");
        close_btn.set_valign(Align::Center);
        tips.attach(&close_btn, explain_control("close", None));

        ctrl_box.append(&vs_btn);
        ctrl_box.append(&maps_btn);
        ctrl_box.append(&dock_btn);
        ctrl_box.append(&pin_btn);
        ctrl_box.append(&sync_btn);
        ctrl_box.append(&compact_btn);
        ctrl_box.append(&close_btn);

        band.append(&drag_grip);
        band.append(&badge_lbl);
        band.append(&hint_lbl);
        band.append(&spacer);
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
        let price_pill_icon = icon_widget(ICON_PRICE, scale_px(14, eff_scale, 11));
        price_pill_icon.set_valign(Align::Center);
        let price_pill_lbl = Label::new(None);
        price_pill_lbl.set_valign(Align::Center);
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
        sub_lbl.set_max_width_chars(54);
        sub_lbl.add_css_class("subtitle");
        card.append(&sub_lbl);

        // 3. Multi-slot switcher (rings / weapon sets / allocated jewel sockets)
        // Wrapped in a non-widening ScrolledWindow (`PolicyType::External` + `propagate_natural_width(false)`)
        // so wide multi-slot labels wrap cleanly inside `card_w` without stretching the HUD wider.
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
        slot_tabs_wrap.set_policy(PolicyType::External, PolicyType::Never);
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
        card.append(&div_widget);

        // 5. KPI strip (always visible)
        let kpi_box = GtkBox::new(Orientation::Horizontal, 0);
        kpi_box.add_css_class("kpi-strip");
        kpi_box.set_homogeneous(true);
        card.append(&kpi_box);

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
        let nav_craft_btn = Button::with_label("⚒ Craft");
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
        tips.attach(&nav_tab_btns[1], explain_control("tab_breakdown", None));
        tips.attach(&nav_tab_btns[2], explain_control("tab_full_pob", None));
        tips.attach(&nav_tab_btns[3], explain_control("tab_guide", None));
        tips.attach(&nav_tab_btns[4], explain_control("tab_price", None));
        tips.attach(&nav_tab_btns[5], explain_control("tab_craft", None));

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

        // 8. Footer row: status text + live scale badge + bottom-right resize grip
        let footer_row = GtkBox::new(Orientation::Horizontal, 6);
        footer_row.add_css_class("hud-footer-row");

        let footer_lbl = Label::new(Some("Hover to pause · Drag top to move · Ctrl+Scroll to zoom"));
        footer_lbl.set_xalign(0.0);
        footer_lbl.set_hexpand(true);
        footer_lbl.set_wrap(true);
        footer_lbl.set_max_width_chars(54);
        footer_lbl.add_css_class("footer");
        footer_row.append(&footer_lbl);

        let scale_badge = Button::with_label(&format!("{}%", (eff_scale * 100.0).round() as i32));
        scale_badge.add_css_class("scale-badge");
        if (cfg.scale - 1.0).abs() > 0.015 {
            scale_badge.add_css_class("scale-custom");
        }
        scale_badge.set_valign(Align::Center);
        footer_row.append(&scale_badge);

        let resize_grip = GtkBox::new(Orientation::Horizontal, 0);
        resize_grip.add_css_class("resize-grip");
        resize_grip.set_valign(Align::Center);
        resize_grip.set_cursor_from_name(Some("nwse-resize"));
        let resize_grip_icon = icon_widget(ICON_RESIZE_GRIP, scale_px(12, eff_scale, 10));
        resize_grip.append(&resize_grip_icon);
        footer_row.append(&resize_grip);

        card.append(&footer_row);

        // Render `.hud-card` corner filigree via native in-process `GtkSvg` overlay widgets
        // instead of CSS `url("file:///...svg")`, avoiding spawning external `bwrap`/`glycin-svg`.
        let corner_is_poe2 = is_poe2_theme(cfg);
        let corner_names = corner_asset_names(corner_is_poe2);
        let corner_icons = if assets::asset_uri(corner_names[0]).is_some() {
            let root_overlay = Overlay::new();
            root_overlay.set_child(Some(&card));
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
                root_overlay.add_overlay(&img);
                img
            });
            win.set_child(Some(&root_overlay));
            Some(imgs)
        } else {
            win.set_child(Some(&card));
            None
        };

        let wiki_tx = action_tx.clone();
        let ui = Self {
            state: Rc::new(RefCell::new(UiState {
                css_provider: provider,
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
                nav_row,
                nav_tab_btns: nav_tab_btns.clone(),
                nav_price_icon,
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
                scale_badge: scale_badge.clone(),
                resize_grip: resize_grip.clone(),
                resize_grip_icon,
                mon_geom_watch: None,
                hide_timer: None,
                focus_hide_timer: None,
                scale_persist_timer: None,
                hovered: false,
                dragging: false,
                resizing: false,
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
                craft_state: Rc::new(RefCell::new(CraftUiState::default())),
                build_doctor_state: Rc::new(RefCell::new(BuildDoctorUiState::default())),
                price_queue_state: Rc::new(RefCell::new(PriceQueueUiState::default())),
                maps_state: Rc::new(RefCell::new(MapsDrawerUiState::default())),
                tablet_relics: HashMap::new(),
                wallet_state: Rc::new(RefCell::new(WalletState::default())),
                pending_wallet_ops: Cell::new(0),
                last_divine_ex_rate: 100.0,
                price_generations: HashMap::new(),
                action_tx,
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
                        format!("Baseline Comparison: {badge_txt}"),
                        "build",
                        format!(
                            "Direct side-by-side PoB 2 comparison of this item (B) against your pinned Baseline A ({a_name}) — showing how B changes DPS, EHP, and survival relative to A ([[baseline_vs]])."
                        ),
                    )
                    .badge(if hint_txt.trim().is_empty() {
                        "VS Mode".to_string()
                    } else {
                        hint_txt
                    })
                    .section(
                        "How To Read",
                        "Green (+%) means this item (B) beats Baseline A; red (-%) means Baseline A is stronger. Click VS ★ in the top bar to exit comparison mode and return to equipped-gear verdicts.",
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
                        "Click ‹ or › to jump back to earlier items you compared without re-copying them in PoE 2.",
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
                    &res.item_header.rarity,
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
                let active_dec = if !res.price_only && res.waystone.is_none() && !res.slots.is_empty() {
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
            tips.attach_dynamic(&scale_badge, scale_builder.clone());
            tips.attach_dynamic(&resize_grip, scale_builder);
        }

        // ── Drag-to-move (grip + ornate header plate) with 2-tick Wayland gate & 3px threshold ──
        let wire_drag_handle = |target: &GtkBox, ui_ref: OverlayUi| {
            let drag = GestureDrag::new();
            drag.set_button(1);
            let remaining_ticks = Rc::new(Cell::new(0_u8));
            let moved_any = Rc::new(Cell::new(false));
            let detached = Rc::new(Cell::new(false));
            let start_xy = Rc::new(Cell::new((0.0_f64, 0.0_f64)));

            {
                let ui_b = ui_ref.clone();
                let moved_b = Rc::clone(&moved_any);
                let ticks_b = Rc::clone(&remaining_ticks);
                let det_b = Rc::clone(&detached);
                let sxy_b = Rc::clone(&start_xy);
                drag.connect_drag_begin(move |_, start_x, start_y| {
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
                        st.dragging = true;
                        let cur_w = {
                            let w = st.win.width();
                            if w > 0 { w } else { 420 }
                        };
                        let cur_h = {
                            let h = st.win.height();
                            if h > 0 { h } else { 320 }
                        };
                        let pos = resolved_window_top_left(&st.ui_cfg, cur_w, cur_h, st.mon_metrics);
                        st.hud_origin.set(pos);
                        st.tips.clone()
                    };
                    tips_c.set_suppressed(true);
                });
            }
            {
                let ui_u = ui_ref.clone();
                let moved_u = Rc::clone(&moved_any);
                let ticks_u = Rc::clone(&remaining_ticks);
                let det_u = Rc::clone(&detached);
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
                        let dx = off_x.round() as i32;
                        let dy = off_y.round() as i32;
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
                        let (nx, ny) = clamp_window_pos(cur_x + dx, cur_y + dy, w, h, st.mon_metrics);
                        let need_detach = !det_u.get();
                        if !need_detach && (dx == 0 && dy == 0 || (nx, ny) == (cur_x, cur_y)) {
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
                        for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
                            win.set_anchor(edge, false);
                            win.set_margin(edge, 0);
                        }
                        win.set_anchor(Edge::Top, true);
                        win.set_anchor(Edge::Left, true);
                    }
                    moved_u.set(true);
                    ticks_u.set(2);
                    win.set_margin(Edge::Left, nx);
                    win.set_margin(Edge::Top, ny);
                    win.queue_draw();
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
                let ui_e = ui_ref.clone();
                let moved_e = Rc::clone(&moved_any);
                let ticks_e = Rc::clone(&remaining_ticks);
                let det_e = Rc::clone(&detached);
                drag.connect_drag_end(move |_, _, _| {
                    ticks_e.set(0);
                    det_e.set(false);
                    let (tips_c, grip, persist) = {
                        let Ok(mut st) = ui_e.state.try_borrow_mut() else {
                            return;
                        };
                        st.dragging = false;
                        let pos = if moved_e.get() {
                            Some(st.hud_origin.get())
                        } else {
                            None
                        };
                        (
                            st.tips.clone(),
                            st.drag_grip.clone(),
                            pos.map(|(x, y)| (st.action_tx.clone(), x, y)),
                        )
                    };
                    grip.remove_css_class("dragging");
                    tips_c.set_suppressed(false);
                    if let Some((tx, x, y)) = persist {
                        let _ = tx.send(UiAction::SetPosition { x, y });
                    }
                    ui_e.reset_hide_timer();
                });
            }
            {
                let ui_c = ui_ref;
                let moved_c = Rc::clone(&moved_any);
                let ticks_c = Rc::clone(&remaining_ticks);
                let det_c = Rc::clone(&detached);
                drag.connect_cancel(move |_, _| {
                    ticks_c.set(0);
                    moved_c.set(false);
                    det_c.set(false);
                    let (tips_c, grip) = {
                        let Ok(mut st) = ui_c.state.try_borrow_mut() else {
                            return;
                        };
                        st.dragging = false;
                        (st.tips.clone(), st.drag_grip.clone())
                    };
                    grip.remove_css_class("dragging");
                    tips_c.set_suppressed(false);
                    ui_c.reset_hide_timer();
                });
            }
            target.add_controller(drag);
        };
        wire_drag_handle(&drag_grip, ui.clone());
        wire_drag_handle(&plate, ui.clone());

        // Double-click drag grip snaps back cleanly to docked corner.
        {
            let dbl = GestureClick::new();
            dbl.set_button(1);
            let ui_d = ui.clone();
            dbl.connect_released(move |_, n_press, _, _| {
                if n_press == 2 {
                    ui_d.reset_to_dock();
                }
            });
            drag_grip.add_controller(dbl);
        }

        // ── Bottom-right corner resize grip (screen-space invariant delta + 2-tick Wayland gate) ──
        {
            let rdrag = GestureDrag::new();
            rdrag.set_button(1);
            let start_scale = Rc::new(Cell::new(1.0_f64));
            let start_w = Rc::new(Cell::new(510_i32));
            let start_origin = Rc::new(Cell::new((0_i32, 0_i32)));
            let start_grip_xy = Rc::new(Cell::new((0.0_f64, 0.0_f64)));
            let last_applied = Rc::new(Cell::new(1.0_f64));
            let resized_any = Rc::new(Cell::new(false));
            let rdrag_ticks = Rc::new(Cell::new(0_u8));

            {
                let ui_b = ui.clone();
                let ss = Rc::clone(&start_scale);
                let sw = Rc::clone(&start_w);
                let so = Rc::clone(&start_origin);
                let sg = Rc::clone(&start_grip_xy);
                let la = Rc::clone(&last_applied);
                let ra = Rc::clone(&resized_any);
                let rt = Rc::clone(&rdrag_ticks);
                rdrag.connect_drag_begin(move |_, _, _| {
                    ra.set(false);
                    rt.set(0);
                    let (tips_c, grip) = {
                        let Ok(mut st) = ui_b.state.try_borrow_mut() else {
                            return;
                        };
                        if let Some(id) = st.hide_timer.take() {
                            id.remove();
                        }
                        if let Some(id) = st.scale_persist_timer.take() {
                            id.remove();
                        }
                        st.resizing = true;
                        ss.set(st.ui_cfg.scale);
                        la.set(st.ui_cfg.scale);
                        let cur_eff_w = effective_card_width(
                            &st.ui_cfg,
                            st.eff_scale,
                            st.mon_metrics,
                            st.is_any_drawer_expanded(),
                        );
                        sw.set(st.card.width().max(cur_eff_w));
                        let cur_w = {
                            let w = st.win.width();
                            if w > 0 { w } else { cur_eff_w }
                        };
                        let cur_h = {
                            let h = st.win.height();
                            if h > 0 { h } else { 320 }
                        };
                        let live_origin =
                            resolved_window_top_left(&st.ui_cfg, cur_w, cur_h, st.mon_metrics);
                        st.hud_origin.set(live_origin);
                        so.set(live_origin);
                        let gxy = st
                            .resize_grip
                            .compute_bounds(&st.win)
                            .map(|r| (r.x() as f64, r.y() as f64))
                            .unwrap_or((0.0, 0.0));
                        sg.set(gxy);
                        (st.tips.clone(), st.resize_grip.clone())
                    };
                    tips_c.set_suppressed(true);
                    grip.add_css_class("resizing");
                });
            }
            {
                let ui_u = ui.clone();
                let ss = Rc::clone(&start_scale);
                let sw = Rc::clone(&start_w);
                let so = Rc::clone(&start_origin);
                let sg = Rc::clone(&start_grip_xy);
                let la = Rc::clone(&last_applied);
                let ra = Rc::clone(&resized_any);
                let rt = Rc::clone(&rdrag_ticks);
                rdrag.connect_drag_update(move |_, dx, dy| {
                    if rt.get() > 0 {
                        return;
                    }
                    // Compute (cur_ox, cur_oy) from the ACTUAL allocated win.width()/height()
                    // matching the same GTK layout pass as compute_bounds(&st.win), never from
                    // speculative pre-layout st.hud_origin (prevents high-Hz & bottom-dock feedback).
                    let (win, cur_ox, cur_oy, cur_gx, cur_gy) = {
                        let Ok(st) = ui_u.state.try_borrow() else {
                            return;
                        };
                        if !st.resizing {
                            return;
                        }
                        let live_w = {
                            let w = st.win.width();
                            if w > 0 {
                                w
                            } else {
                                effective_card_width(
                                    &st.ui_cfg,
                                    st.eff_scale,
                                    st.mon_metrics,
                                    st.is_any_drawer_expanded(),
                                )
                            }
                        };
                        let live_h = {
                            let h = st.win.height();
                            if h > 0 { h } else { 320 }
                        };
                        let (ox, oy) = resolved_window_top_left(
                            &st.ui_cfg,
                            live_w,
                            live_h,
                            st.mon_metrics,
                        );
                        let (gx, gy) = st
                            .resize_grip
                            .compute_bounds(&st.win)
                            .map(|r| (r.x() as f64, r.y() as f64))
                            .unwrap_or_else(|| sg.get());
                        (st.win.clone(), ox, oy, gx, gy)
                    };
                    let (start_ox, start_oy) = so.get();
                    let (start_gx, start_gy) = sg.get();
                    let true_dx = (cur_ox - start_ox) as f64 + (cur_gx - start_gx) + dx;
                    let true_dy = (cur_oy - start_oy) as f64 + (cur_gy - start_gy) + dy;
                    let next = scale_from_resize_drag(ss.get(), sw.get(), true_dx, true_dy);
                    if (next - la.get()).abs() >= 0.02 {
                        la.set(next);
                        ra.set(true);
                        ui_u.apply_user_scale_live(next, false);
                        // Wait 2 frame ticks so GTK layout + Wayland configure settle before next step.
                        rt.set(2);
                        let rt_tick = Rc::clone(&rt);
                        win.add_tick_callback(move |w, _| {
                            let rem = rt_tick.get();
                            if rem <= 1 {
                                rt_tick.set(0);
                                glib::ControlFlow::Break
                            } else {
                                rt_tick.set(rem - 1);
                                w.queue_draw();
                                glib::ControlFlow::Continue
                            }
                        });
                        win.queue_draw();
                    }
                });
            }
            {
                let ui_e = ui.clone();
                let la = Rc::clone(&last_applied);
                let ra = Rc::clone(&resized_any);
                let rt = Rc::clone(&rdrag_ticks);
                rdrag.connect_drag_end(move |_, _, _| {
                    rt.set(0);
                    let (tips_c, grip, tx) = {
                        let Ok(mut st) = ui_e.state.try_borrow_mut() else {
                            return;
                        };
                        st.resizing = false;
                        if let Some(id) = st.scale_persist_timer.take() {
                            id.remove();
                        }
                        (st.tips.clone(), st.resize_grip.clone(), st.action_tx.clone())
                    };
                    grip.remove_css_class("resizing");
                    tips_c.set_suppressed(false);
                    if ra.get() {
                        let final_scale = la.get();
                        ui_e.apply_user_scale_live(final_scale, true);
                        let _ = tx.send(UiAction::SetScale(final_scale));
                    }
                    ui_e.reset_hide_timer();
                });
            }
            {
                let ui_c = ui.clone();
                let ss = Rc::clone(&start_scale);
                let ra = Rc::clone(&resized_any);
                let rt = Rc::clone(&rdrag_ticks);
                rdrag.connect_cancel(move |_, _| {
                    rt.set(0);
                    let was_resized = ra.replace(false);
                    let (tips_c, grip) = {
                        let Ok(mut st) = ui_c.state.try_borrow_mut() else {
                            return;
                        };
                        st.resizing = false;
                        (st.tips.clone(), st.resize_grip.clone())
                    };
                    grip.remove_css_class("resizing");
                    tips_c.set_suppressed(false);
                    if was_resized {
                        ui_c.apply_user_scale_live(ss.get(), true);
                    }
                    ui_c.reset_hide_timer();
                });
            }
            resize_grip.add_controller(rdrag);
        }

        // Clicking scale badge resets manual zoom to 100% (monitor auto-scale only).
        {
            let ui_s = ui.clone();
            scale_badge.connect_clicked(move |_| {
                let tx = {
                    let mut st = ui_s.state.borrow_mut();
                    if let Some(id) = st.scale_persist_timer.take() {
                        id.remove();
                    }
                    st.action_tx.clone()
                };
                ui_s.apply_user_scale_live(1.0, true);
                let _ = tx.send(UiAction::SetScale(1.0));
                ui_s.reset_hide_timer();
            });
        }

        // Ctrl + Mouse Scroll anywhere on the HUD zooms smoothly ±5% (Capture phase so child
        // ScrolledWindows on Breakdown / Full PoB / Guide / Price never swallow Ctrl+Scroll).
        {
            let scroll = EventControllerScroll::new(EventControllerScrollFlags::VERTICAL);
            scroll.set_propagation_phase(gtk4::PropagationPhase::Capture);
            let ui_sc = ui.clone();
            scroll.connect_scroll(move |ctrl, _dx, dy| {
                let state = ctrl.current_event_state();
                if !state.contains(gdk::ModifierType::CONTROL_MASK) || dy.abs() < 1e-6 {
                    return glib::Propagation::Proceed;
                }
                let step = if dy < 0.0 { 0.05 } else { -0.05 };
                let cur = ui_sc.state.borrow().ui_cfg.scale;
                let next = UiConfig::clamp_scale(((cur + step) * 20.0).round() / 20.0);
                if (next - cur).abs() >= 0.005 {
                    ui_sc.apply_user_scale_live(next, true);
                    ui_sc.schedule_persist_scale(next);
                }
                glib::Propagation::Stop
            });
            win.add_controller(scroll);
        }

        // Monitor / resolution change listeners so window & fonts re-adapt automatically!
        if let Some(display) = gdk::Display::default() {
            let state_w = Rc::downgrade(&ui.state);
            display.monitors().connect_items_changed(move |_, _, _, _| {
                if let Some(state_rc) = state_w.upgrade() {
                    OverlayUi { state: state_rc }.refresh_monitor_scaling();
                }
            });
        }
        {
            let ui_r = ui.clone();
            win.connect_realize(move |w| {
                if let Some(surf) = w.surface() {
                    let ui_e = ui_r.clone();
                    surf.connect_enter_monitor(move |_, mon| {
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
                        let state_w = Rc::downgrade(&ui_e.state);
                        let sig_id = mon.connect_geometry_notify(move |_| {
                            if let Some(state_rc) = state_w.upgrade() {
                                OverlayUi { state: state_rc }.refresh_monitor_scaling();
                            }
                        });
                        if let Ok(mut st) = ui_e.state.try_borrow_mut() {
                            st.mon_geom_watch = Some((mon.downgrade(), sig_id));
                        } else {
                            mon.disconnect(sig_id);
                        }
                    });
                }
                ui_r.refresh_monitor_scaling();
            });
        }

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
        // Maps & Session header drawer toggle
        {
            let ui_c = ui.clone();
            maps_btn.connect_clicked(move |_| ui_c.toggle_maps_drawer());
        }
        // 1-click Dock Position Flip (Left <-> Right)
        {
            let ui_c = ui.clone();
            dock_btn.connect_clicked(move |_| ui_c.flip_dock());
        }
        // Pin toggle
        {
            let ui_c = ui.clone();
            pin_btn.connect_clicked(move |_| ui_c.toggle_pin());
        }
        // Sync button (icon-only; dims & marks active while syncing)
        {
            let ui_c = ui.clone();
            sync_btn.connect_clicked(move |btn| {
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
            let ui_c = ui.clone();
            compact_btn.connect_clicked(move |_| ui_c.toggle_compact());
        }
        // Clickable async Price Pill: auto-pin HUD & jump to Price tab
        {
            let ui_c = ui.clone();
            price_pill_btn.connect_clicked(move |_| ui_c.open_price_tab_pinned());
        }
        // Persistent nav_row tooltips (dynamic for tab 0 and Equip) & click handlers (wired ONCE!)
        {
            let state_w = Rc::downgrade(&ui.state);
            tips.attach_dynamic(&nav_tab_btns[0], move || {
                let state_rc = state_w.upgrade()?;
                let st = state_rc.try_borrow().ok()?;
                let is_err = st.current_result.as_ref().is_some_and(|r| {
                    !r.price_only && r.waystone.is_none() && (!r.ok || r.slots.is_empty())
                });
                if is_err {
                    Some(RichTooltip::new(
                        "Comparison Error Details",
                        "control",
                        "Shows why PoB 2 could not compare this item (for example an unsupported item type or temporary Lua error).",
                    ))
                } else {
                    Some(explain_control("tab_summary", None))
                }
            });
        }
        {
            let state_w = Rc::downgrade(&ui.state);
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
                            "Simulated Jewel Socket Preview",
                            "control",
                            "Your character does not have an allocated Jewel Socket on the passive tree yet. The DPS and defense numbers above simulate socketing this jewel once you allocate one.",
                        )
                        .badge("Allocate a Jewel Socket first"),
                    )
                } else {
                    Some(explain_control("equip", None))
                }
            });
        }
        for (tab_id, btn) in ALL_TABS.into_iter().zip(nav_tab_btns.iter()) {
            let ui_c = ui.clone();
            btn.connect_clicked(move |_| {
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
            let ui_c = ui.clone();
            nav_equip_btn.connect_clicked(move |btn| {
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
            let ui_e = ui.clone();
            motion.connect_enter(move |_, _, _| {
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
            let ui_l = ui.clone();
            motion.connect_leave(move |_| {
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
            let ui_k = ui.clone();
            key_ctrl.connect_key_pressed(move |_, key, _, _| {
                if key == gdk::Key::Escape && ui_k.collapse_any_drawer_if_expanded() {
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
            win.add_controller(key_ctrl);
        }

        ui
    }

    fn apply_layer_keyboard_mode(
        win: &ApplicationWindow,
        hovered: bool,
        has_editable_entries: bool,
    ) {
        if !gtk4_layer_shell::is_supported() || !win.is_layer_window() {
            return;
        }
        let want_on_demand =
            should_use_on_demand_keyboard(win.is_visible(), hovered, has_editable_entries);
        win.set_keyboard_mode(if want_on_demand {
            KeyboardMode::OnDemand
        } else {
            KeyboardMode::None
        });
    }

    pub(crate) fn ensure_keyboard_on_demand(&self) {
        let win = {
            let Ok(st) = self.state.try_borrow() else {
                return;
            };
            if gtk4_layer_shell::is_supported()
                && st.win.is_layer_window()
                && should_use_on_demand_keyboard(
                    st.win.is_visible(),
                    st.hovered,
                    st.has_editable_entries,
                )
            {
                Some(st.win.clone())
            } else {
                None
            }
        };
        if let Some(w) = win {
            w.set_keyboard_mode(KeyboardMode::OnDemand);
        }
    }

    fn clear_maps_panel(st: &mut UiState) {
        if let Some(panel) = st.maps_panel.take() {
            st.body_box.remove(&panel);
        }
        st.maps_handles = None;
    }

    /// Hides item-specific mid chrome when a character-wide drawer (`Maps` or expanded `Build Doctor`)
    /// is open so unrelated item plate/KPIs/Equip buttons never crowd the drawer.
    fn sync_drawer_item_chrome(st: &mut UiState, hide_item_chrome: bool) {
        if hide_item_chrome {
            st.title_row.set_visible(false);
            st.props_box.set_visible(false);
            st.sub_lbl.set_visible(false);
            st.slot_tabs_wrap.set_visible(false);
            st.blockers_box.set_visible(false);
            st.divider_widget.set_visible(false);
            st.kpi_box.set_visible(false);
            st.nav_spacer.set_visible(false);
            st.nav_equip_btn.set_visible(false);
            st.slot_lbl.set_visible(false);
            st.item_chrome_hidden = true;
        }
    }

    /// Drops heavy cached Craft Bench payloads (stale `EconomySnapshot`, and on unpinned hide
    /// also the per-item `DeterministicCraftReport`, `CachedPoolIndex`, and `VirtualBenchState`).
    fn evict_craft_heavy_payloads(st: &mut UiState, full_hide: bool) {
        let mut cs = st.craft_state.borrow_mut();
        cs.economy = None;
        if full_hide && !st.pinned {
            cs.report = None;
            cs.report_slot = None;
            cs.cached_pool_index = None;
            cs.bench = None;
            cs.bench_for_raw = None;
        }
    }

    /// Collapses ALL in-place drawers (Craft Bench, Build Doctor, Dump Queue, Maps) and invalidates
    /// their cached expanded widget trees so GTK frees them immediately.
    fn collapse_all_drawers_in_state(st: &mut UiState) -> bool {
        let mut any = false;
        let craft_was = {
            let mut cs = st.craft_state.borrow_mut();
            if cs.expanded {
                cs.expanded = false;
                cs.economy = None;
                true
            } else {
                false
            }
        };
        if craft_was {
            Self::invalidate_tab_panel(st, 5);
            any = true;
        }
        if st.build_doctor_state.borrow_mut().collapse() {
            Self::invalidate_tab_panel(st, 3);
            any = true;
        }
        if st.price_queue_state.borrow_mut().collapse() {
            Self::invalidate_tab_panel(st, 4);
            any = true;
        }
        if st.maps_state.borrow_mut().collapse() {
            Self::clear_maps_panel(st);
            st.maps_btn.remove_css_class("active");
            any = true;
        }
        any
    }

    /// Enforces that any drawer belonging to a non-active tab is collapsed and freed.
    fn collapse_non_active_drawers_in_state(st: &mut UiState) -> bool {
        let mut any = false;
        if st.active_tab != ActiveTab::Craft {
            let was = {
                let mut cs = st.craft_state.borrow_mut();
                if cs.expanded {
                    cs.expanded = false;
                    cs.economy = None;
                    true
                } else {
                    false
                }
            };
            if was {
                Self::invalidate_tab_panel(st, 5);
                any = true;
            }
        }
        if st.active_tab != ActiveTab::Guide && st.build_doctor_state.borrow_mut().collapse() {
            Self::invalidate_tab_panel(st, 3);
            any = true;
        }
        if st.active_tab != ActiveTab::Price && st.price_queue_state.borrow_mut().collapse() {
            Self::invalidate_tab_panel(st, 4);
            any = true;
        }
        if st.maps_state.borrow_mut().collapse() {
            Self::clear_maps_panel(st);
            st.maps_btn.remove_css_class("active");
            any = true;
        }
        any
    }

    fn refresh_window_width_only(&self) {
        let (win, card, cfg, eff_scale, mon, explicit_mon, hud_origin, drawer_expanded) = {
            let Ok(st) = self.state.try_borrow() else {
                return;
            };
            let (explicit_mon, _) = resolve_active_monitor(&st.win, &st.ui_cfg);
            (
                st.win.clone(),
                st.card.clone(),
                st.ui_cfg.clone(),
                st.eff_scale,
                st.mon_metrics,
                explicit_mon,
                Rc::clone(&st.hud_origin),
                st.is_any_drawer_expanded(),
            )
        };
        apply_window_layout(
            &win,
            &card,
            &cfg,
            eff_scale,
            mon,
            explicit_mon.as_ref(),
            &hud_origin,
            drawer_expanded,
        );
    }

    pub(crate) fn toggle_craft_expand(&self) {
        let (now_expanded, has_current) = {
            let mut st = self.state.borrow_mut();
            if !st.win.is_visible() || st.active_tab != ActiveTab::Craft {
                return;
            }
            let next = {
                let mut cs = st.craft_state.borrow_mut();
                cs.expanded = !cs.expanded;
                if !cs.expanded {
                    cs.economy = None;
                }
                cs.expanded
            };
            if next {
                if st.build_doctor_state.borrow_mut().collapse() {
                    Self::invalidate_tab_panel(&mut st, 3);
                }
                if st.price_queue_state.borrow_mut().collapse() {
                    Self::invalidate_tab_panel(&mut st, 4);
                }
                if st.maps_state.borrow_mut().collapse() {
                    Self::clear_maps_panel(&mut st);
                    st.maps_btn.remove_css_class("active");
                }
                st.pinned = true;
                st.pin_btn.add_css_class("active");
                if let Some(id) = st.hide_timer.take() {
                    id.remove();
                }
            }
            Self::invalidate_tab_panel(&mut st, 5);
            (next, st.current_result.is_some())
        };
        if now_expanded {
            self.ensure_craft_report_requested();
            self.refresh_window_width_only();
            if has_current {
                self.render_body_only();
            }
        } else {
            if has_current {
                self.render_body_only();
            }
            self.refresh_window_width_only();
            self.reset_hide_timer();
        }
    }

    pub(crate) fn toggle_build_doctor_expand(&self) {
        let (now_expanded, has_current, request_gen) = {
            let mut st = self.state.borrow_mut();
            if !st.win.is_visible() || st.active_tab != ActiveTab::Guide {
                return;
            }
            let (next, req_gen) = {
                let mut ds = st.build_doctor_state.borrow_mut();
                ds.expanded = !ds.expanded;
                let g = if ds.expanded {
                    ds.begin_request_if_needed()
                } else {
                    None
                };
                (ds.expanded, g)
            };
            if next {
                let craft_was = {
                    let mut cs = st.craft_state.borrow_mut();
                    if cs.expanded {
                        cs.expanded = false;
                        true
                    } else {
                        false
                    }
                };
                if craft_was {
                    Self::invalidate_tab_panel(&mut st, 5);
                }
                if st.price_queue_state.borrow_mut().collapse() {
                    Self::invalidate_tab_panel(&mut st, 4);
                }
                if st.maps_state.borrow_mut().collapse() {
                    Self::clear_maps_panel(&mut st);
                    st.maps_btn.remove_css_class("active");
                }
                st.pinned = true;
                st.pin_btn.add_css_class("active");
                if let Some(id) = st.hide_timer.take() {
                    id.remove();
                }
            }
            Self::invalidate_tab_panel(&mut st, 3);
            let tx_req = req_gen.map(|g| (st.action_tx.clone(), g));
            (next, st.current_result.is_some(), tx_req)
        };
        if let Some((tx, generation)) = request_gen {
            let _ = tx.send(UiAction::RequestBuildDoctor { generation });
        }
        if now_expanded {
            self.refresh_window_width_only();
            if has_current {
                self.render_body_only();
            }
        } else {
            if has_current {
                self.render_body_only();
            }
            self.refresh_window_width_only();
            self.reset_hide_timer();
        }
    }

    pub fn show_build_doctor_report(&self, generation: u64, report: BuildDoctorReport) {
        let should_rerender = {
            let mut st = self.state.borrow_mut();
            if report.divine_ex_rate.is_finite() && report.divine_ex_rate > 1.0 {
                st.last_divine_ex_rate = report.divine_ex_rate;
            }
            let accepted = st
                .build_doctor_state
                .borrow_mut()
                .apply_report(generation, report);
            if accepted {
                Self::invalidate_tab_panel(&mut st, 3);
                st.active_tab == ActiveTab::Guide && st.build_doctor_state.borrow().expanded
            } else {
                false
            }
        };
        if should_rerender {
            self.render_body_only();
        }
    }

    /// Clears `build_doctor_state.loading` when `generation` matches (or is `0`) and re-renders
    /// if the Build Doctor drawer is open (worker panic / error recovery).
    pub fn clear_doctor_loading(&self, generation: u64) {
        let should_rerender = {
            let mut st = self.state.borrow_mut();
            let cleared = st.build_doctor_state.borrow_mut().clear_loading(generation);
            if cleared {
                Self::invalidate_tab_panel(&mut st, 3);
                st.active_tab == ActiveTab::Guide
                    && st.build_doctor_state.borrow().expanded
                    && st.current_result.is_some()
            } else {
                false
            }
        };
        if should_rerender {
            self.render_body_only();
        }
    }

    pub(crate) fn toggle_price_queue_expand(&self) {
        let (now_expanded, has_current) = {
            let mut st = self.state.borrow_mut();
            if !st.win.is_visible() || st.active_tab != ActiveTab::Price {
                return;
            }
            let next = {
                let mut qs = st.price_queue_state.borrow_mut();
                qs.expanded = !qs.expanded;
                qs.expanded
            };
            if next {
                let craft_was = {
                    let mut cs = st.craft_state.borrow_mut();
                    if cs.expanded {
                        cs.expanded = false;
                        true
                    } else {
                        false
                    }
                };
                if craft_was {
                    Self::invalidate_tab_panel(&mut st, 5);
                }
                if st.build_doctor_state.borrow_mut().collapse() {
                    Self::invalidate_tab_panel(&mut st, 3);
                }
                if st.maps_state.borrow_mut().collapse() {
                    Self::clear_maps_panel(&mut st);
                    st.maps_btn.remove_css_class("active");
                }
                st.pinned = true;
                st.pin_btn.add_css_class("active");
                if let Some(id) = st.hide_timer.take() {
                    id.remove();
                }
            }
            Self::invalidate_tab_panel(&mut st, 4);
            (next, st.current_result.is_some())
        };
        if now_expanded {
            self.refresh_window_width_only();
            if has_current {
                self.render_body_only();
            }
        } else {
            if has_current {
                self.render_body_only();
            }
            self.refresh_window_width_only();
            self.reset_hide_timer();
        }
    }

    pub(crate) fn set_price_queue_sort(&self, sort: DumpQueueSort) {
        let has_current = {
            let mut st = self.state.borrow_mut();
            st.price_queue_state.borrow_mut().sort = sort;
            Self::invalidate_tab_panel(&mut st, 4);
            st.current_result.is_some()
        };
        if has_current {
            self.render_body_only();
            self.reset_hide_timer();
        }
    }

    pub(crate) fn clear_price_queue(&self) {
        let has_current = {
            let mut st = self.state.borrow_mut();
            st.price_queue_state.borrow_mut().clear();
            Self::invalidate_tab_panel(&mut st, 4);
            st.current_result.is_some()
        };
        if has_current {
            self.render_body_only();
            self.reset_hide_timer();
        }
    }

    pub(crate) fn copy_price_text(&self, copy_num: String, display_label: String) {
        let tx = {
            let mut st = self.state.borrow_mut();
            let toast = format!("✓ Copied {display_label} to clipboard");
            st.status_override = Some((toast.clone(), false));
            st.footer_lbl.remove_css_class("err");
            st.footer_lbl.add_css_class("ok");
            st.footer_lbl.set_text(&toast);
            st.action_tx.clone()
        };
        let _ = tx.send(UiAction::CopyPriceText(copy_num));
        self.reset_hide_timer();
    }

    pub(crate) fn toggle_maps_drawer(&self) {
        let (now_open, has_current, tx, win) = {
            let mut st = self.state.borrow_mut();
            let next = {
                let mut ms = st.maps_state.borrow_mut();
                ms.open = !ms.open;
                ms.open
            };
            if next {
                let craft_was = {
                    let mut cs = st.craft_state.borrow_mut();
                    if cs.expanded {
                        cs.expanded = false;
                        true
                    } else {
                        false
                    }
                };
                if craft_was {
                    Self::invalidate_tab_panel(&mut st, 5);
                }
                if st.build_doctor_state.borrow_mut().collapse() {
                    Self::invalidate_tab_panel(&mut st, 3);
                }
                if st.price_queue_state.borrow_mut().collapse() {
                    Self::invalidate_tab_panel(&mut st, 4);
                }
                st.maps_btn.add_css_class("active");
                st.pinned = true;
                st.pin_btn.add_css_class("active");
                if let Some(id) = st.hide_timer.take() {
                    id.remove();
                }
                if let Some(cur) = st.current_result.as_ref()
                    && !cur.base_stats.is_empty()
                {
                    let mut ms = st.maps_state.borrow_mut();
                    if !ms.build_ctx.defense.has_stats {
                        let extra = ms.build_ctx.extra_danger_mods.clone();
                        let ctx = BuildRegexContext::from_build_state(
                            &cur.base_stats,
                            cur.character.level.max(0) as u32,
                            cur.archetype_report.as_ref(),
                            &extra,
                        );
                        ms.apply_build_context(ctx);
                    }
                }
            } else {
                st.maps_btn.remove_css_class("active");
                Self::clear_maps_panel(&mut st);
            }
            (
                next,
                st.current_result.is_some(),
                st.action_tx.clone(),
                st.win.clone(),
            )
        };
        if now_open {
            let _ = tx.send(UiAction::RequestMapSession);
            self.refresh_window_width_only();
            self.render_maps_drawer_view();
            if win.is_layer_window() {
                win.present();
            } else {
                win.set_visible(true);
            }
        } else if has_current {
            self.render_selected();
            self.refresh_window_width_only();
            self.reset_hide_timer();
        } else {
            self.hide();
        }
    }

    pub(crate) fn set_maps_regex_mode(&self, mode: RegexMode) {
        let is_open = {
            let st = self.state.borrow();
            let mut ms = st.maps_state.borrow_mut();
            ms.set_mode(mode);
            ms.open
        };
        if is_open {
            self.render_maps_drawer_view();
        }
    }

    pub(crate) fn toggle_maps_regex_rule(&self, id: &str) {
        let needs_rebuild = {
            let st = self.state.borrow();
            let mut ms = st.maps_state.borrow_mut();
            ms.toggle_rule(id);
            if ms.open {
                !st.maps_handles
                    .as_ref()
                    .is_some_and(|h| h.sync_regex_in_place(&ms))
            } else {
                false
            }
        };
        if needs_rebuild {
            self.render_maps_drawer_view();
        }
    }

    pub(crate) fn reset_maps_regex_to_build(&self) {
        let needs_rebuild = {
            let st = self.state.borrow();
            let mut ms = st.maps_state.borrow_mut();
            ms.reset_mode_to_build();
            if ms.open {
                !st.maps_handles
                    .as_ref()
                    .is_some_and(|h| h.sync_regex_in_place(&ms))
            } else {
                false
            }
        };
        if needs_rebuild {
            self.render_maps_drawer_view();
        }
    }

    pub(crate) fn clear_maps_regex_mode(&self) {
        let needs_rebuild = {
            let st = self.state.borrow();
            let mut ms = st.maps_state.borrow_mut();
            ms.clear_mode();
            if ms.open {
                !st.maps_handles
                    .as_ref()
                    .is_some_and(|h| h.sync_regex_in_place(&ms))
            } else {
                false
            }
        };
        if needs_rebuild {
            self.render_maps_drawer_view();
        }
    }

    pub(crate) fn copy_regex_text(&self, regex: String) {
        let tx = {
            let mut st = self.state.borrow_mut();
            let toast = format!("✓ Copied PoE 2 regex ({} ch) to clipboard", regex.len());
            st.status_override = Some((toast.clone(), false));
            st.footer_lbl.remove_css_class("err");
            st.footer_lbl.add_css_class("ok");
            st.footer_lbl.set_text(&toast);
            st.action_tx.clone()
        };
        let _ = tx.send(UiAction::CopyRegexText(regex));
    }

    pub(crate) fn reset_map_session(&self) {
        let tx = self.state.borrow().action_tx.clone();
        let _ = tx.send(UiAction::ResetMapSession);
    }

    pub fn update_map_session(&self, snap: MapSessionSnapshot, log_configured: bool) {
        let needs_rebuild = {
            let mut st = self.state.borrow_mut();
            if snap.divine_exalt_rate.is_finite() && snap.divine_exalt_rate > 1.0 {
                st.last_divine_ex_rate = snap.divine_exalt_rate;
            }
            if snap.in_map {
                st.maps_btn.add_css_class("maps-live");
            } else {
                st.maps_btn.remove_css_class("maps-live");
            }
            let tips = st.tips.clone();
            let maps_state_rc = Rc::clone(&st.maps_state);
            let mut ms = maps_state_rc.borrow_mut();
            ms.session = snap;
            ms.client_log_configured = log_configured;
            if ms.open && st.win.is_visible() {
                !st.maps_handles
                    .as_mut()
                    .is_some_and(|h| h.update_session_in_place(&ms, &tips))
            } else {
                false
            }
        };
        if needs_rebuild {
            self.render_maps_drawer_view();
        }
    }

    pub fn update_build_regex_context(&self, ctx: BuildRegexContext) {
        let needs_rebuild = {
            let st = self.state.borrow();
            let mut ms = st.maps_state.borrow_mut();
            ms.apply_build_context(ctx);
            if ms.open && st.win.is_visible() {
                !st.maps_handles
                    .as_ref()
                    .is_some_and(|h| h.sync_regex_in_place(&ms))
            } else {
                false
            }
        };
        if needs_rebuild {
            self.render_maps_drawer_view();
        }
    }

    pub fn show_tablet_relic_scanned(&self, raw_text: String, report: TabletRelicReport) {
        let needs_rebuild = {
            let mut st = self.state.borrow_mut();
            if st.tablet_relics.len() >= 64 {
                st.tablet_relics.clear();
            }
            if !raw_text.is_empty() {
                st.tablet_relics.insert(raw_text, report.clone());
            }
            let tips = st.tips.clone();
            let maps_state_rc = Rc::clone(&st.maps_state);
            let mut ms = maps_state_rc.borrow_mut();
            ms.last_tablet_relic = Some(report);
            if ms.open && st.win.is_visible() {
                !st.maps_handles
                    .as_ref()
                    .is_some_and(|h| h.update_scanner_in_place(&ms, &tips))
            } else {
                false
            }
        };
        if needs_rebuild {
            self.render_maps_drawer_view();
        }
    }

    /// Programmatic RPC drawer controller (`set_drawer`: `"none" | "craft" | "doctor" | "queue" | "maps"`
    /// with optional `sub_tab`), used by automated live GTK4 verification and power-user keybinds.
    pub fn apply_set_drawer(&self, drawer: &str, sub_tab: Option<&str>) {
        let d_low = drawer.trim().to_ascii_lowercase();
        let st_low = sub_tab.map(|s| s.trim().to_ascii_lowercase());
        match d_low.as_str() {
            "none" | "close" | "compact" => {
                let (has_cur, collapsed) = {
                    let mut st = self.state.borrow_mut();
                    let c = Self::collapse_all_drawers_in_state(&mut st);
                    (st.current_result.is_some(), c)
                };
                if has_cur {
                    self.render_selected();
                    if collapsed {
                        self.refresh_window_width_only();
                    }
                    self.reset_hide_timer();
                } else {
                    self.hide();
                }
            }
            "maps" => {
                if let Some(ref mode_s) = st_low {
                    let mode = match mode_s.as_str() {
                        "tablets" | "tablet" => Some(RegexMode::PrecursorTablets),
                        "relics" | "relic" => Some(RegexMode::SekhemaRelics),
                        "vendors" | "vendor" => Some(RegexMode::VendorGear),
                        "waystones" | "waystone" => Some(RegexMode::Waystones),
                        _ => None,
                    };
                    if let Some(m) = mode {
                        self.state.borrow().maps_state.borrow_mut().set_mode(m);
                    }
                }
                let already_open = self.state.borrow().maps_state.borrow().open;
                if already_open {
                    let tx = self.state.borrow().action_tx.clone();
                    let _ = tx.send(UiAction::RequestMapSession);
                    self.refresh_window_width_only();
                    self.render_maps_drawer_view();
                    let win = self.state.borrow().win.clone();
                    if win.is_layer_window() {
                        win.present();
                    } else {
                        win.set_visible(true);
                    }
                } else {
                    self.toggle_maps_drawer();
                }
            }
            "craft" => {
                let Some(win) = ({
                    let mut st = self.state.borrow_mut();
                    let supported = st.current_result.as_ref().is_some_and(|r| {
                        result_supports_drawer(r, st.tablet_relic_for(r).is_some(), "craft")
                    });
                    if !supported {
                        None
                    } else {
                        let _ = Self::collapse_all_drawers_in_state(&mut st);
                        st.active_tab = ActiveTab::Craft;
                        {
                            let mut cs = st.craft_state.borrow_mut();
                            cs.expanded = true;
                            if let Some(ref sub) = st_low {
                                match sub.as_str() {
                                    "plan" | "plan_solve" | "audit" => {
                                        cs.sub_tab = CraftSubTab::PlanAndRisk;
                                    }
                                    "bench" => cs.sub_tab = CraftSubTab::VirtualBench,
                                    "pool" => {
                                        cs.sub_tab = CraftSubTab::PoolAndEssences;
                                        if cs.pool_filter == CraftPoolFilter::Essences {
                                            cs.pool_filter = CraftPoolFilter::All;
                                        }
                                    }
                                    "essences" | "essence" => {
                                        cs.sub_tab = CraftSubTab::PoolAndEssences;
                                        cs.pool_filter = CraftPoolFilter::Essences;
                                    }
                                    "wallet" => cs.sub_tab = CraftSubTab::Wallet,
                                    _ => {}
                                }
                            }
                        }
                        st.pinned = true;
                        st.pin_btn.add_css_class("active");
                        if let Some(id) = st.hide_timer.take() {
                            id.remove();
                        }
                        Self::invalidate_tab_panel(&mut st, 5);
                        Some(st.win.clone())
                    }
                }) else {
                    return;
                };
                self.ensure_craft_report_requested();
                if st_low.as_deref() == Some("plan_solve") {
                    let solve_req = {
                        let st = self.state.borrow();
                        st.current_result.as_ref().and_then(|res| {
                            let raw = res.candidate_raw.as_str();
                            let slot = res
                                .slots
                                .get(st.selected_slot)
                                .map(|s| s.slot.clone())
                                .unwrap_or_default();
                            let mut cs = st.craft_state.borrow_mut();
                            let rep = cs.report_for(raw, &slot)?;
                            if cs.selected_targets.is_empty()
                                || cs.targets_seeded_for_raw.as_deref() != Some(raw)
                            {
                                cs.selected_targets = craft_tab::seed_default_targets(&rep);
                                cs.targets_seeded_for_raw = Some(raw.to_string());
                            }
                            if cs.selected_targets.is_empty() {
                                None
                            } else {
                                let w = st.wallet_state.borrow();
                                let budget = w.budget_ex.filter(|b| b.is_finite() && *b > 0.0);
                                Some((
                                    raw.to_string(),
                                    slot,
                                    cs.selected_targets.clone(),
                                    cs.solve_mode,
                                    budget,
                                ))
                            }
                        })
                    };
                    if let Some((raw, slot, targets, mode, budget)) = solve_req {
                        self.request_solve_craft_plan(raw, slot, targets, mode, budget);
                    }
                }
                self.refresh_window_width_only();
                self.render_selected();
                if win.is_layer_window() {
                    win.present();
                } else {
                    win.set_visible(true);
                }
            }
            "doctor" | "guide" => {
                let Some((win, req)) = ({
                    let mut st = self.state.borrow_mut();
                    let supported = st.current_result.as_ref().is_some_and(|r| {
                        result_supports_drawer(r, st.tablet_relic_for(r).is_some(), "doctor")
                    });
                    if !supported {
                        None
                    } else {
                        let _ = Self::collapse_all_drawers_in_state(&mut st);
                        st.active_tab = ActiveTab::Guide;
                        let g = {
                            let mut ds = st.build_doctor_state.borrow_mut();
                            ds.expanded = true;
                            ds.begin_request_if_needed()
                        };
                        st.pinned = true;
                        st.pin_btn.add_css_class("active");
                        if let Some(id) = st.hide_timer.take() {
                            id.remove();
                        }
                        Self::invalidate_tab_panel(&mut st, 3);
                        let req = g.map(|gen_id| (st.action_tx.clone(), gen_id));
                        Some((st.win.clone(), req))
                    }
                }) else {
                    return;
                };
                if let Some((tx, generation)) = req {
                    let _ = tx.send(UiAction::RequestBuildDoctor { generation });
                }
                self.refresh_window_width_only();
                self.render_selected();
                if win.is_layer_window() {
                    win.present();
                } else {
                    win.set_visible(true);
                }
            }
            "queue" | "price" => {
                let Some(win) = ({
                    let mut st = self.state.borrow_mut();
                    let supported = st.current_result.as_ref().is_some_and(|r| {
                        result_supports_drawer(r, st.tablet_relic_for(r).is_some(), "queue")
                    });
                    if !supported {
                        None
                    } else {
                        let _ = Self::collapse_all_drawers_in_state(&mut st);
                        st.active_tab = ActiveTab::Price;
                        st.price_queue_state.borrow_mut().expanded = true;
                        st.pinned = true;
                        st.pin_btn.add_css_class("active");
                        if let Some(id) = st.hide_timer.take() {
                            id.remove();
                        }
                        Self::invalidate_tab_panel(&mut st, 4);
                        Some(st.win.clone())
                    }
                }) else {
                    return;
                };
                self.refresh_window_width_only();
                self.render_selected();
                if win.is_layer_window() {
                    win.present();
                } else {
                    win.set_visible(true);
                }
            }
            _ => {}
        }
    }

    fn render_maps_drawer_view(&self) {
        let tips_pre_hide = {
            let Ok(st) = self.state.try_borrow() else {
                return;
            };
            st.tips.clone()
        };
        tips_pre_hide.hide_all();

        let (win, hovered) = {
            let mut st = self.state.borrow_mut();
            let eff_scale = st.eff_scale;
            let scroll_max_h = scaled_scroll_max_height(DEEP_TAB_MAX_H, eff_scale, st.mon_metrics);
            // Maps hides the item plate & KPI band (~180px headroom), so give it room to show
            // the full POE 2 SEARCH REGEX box & Copy button above the fold without scrolling.
            let maps_scroll_h = compute_expanded_scroll_max_height(
                scroll_max_h,
                eff_scale,
                st.mon_metrics,
            )
            .max(
                ((st.mon_metrics.height as f64) * 0.58)
                    .round()
                    .clamp(380.0, 560.0) as i32,
            );
            let tips = st.tips.clone();
            let maps_state = Rc::clone(&st.maps_state);
            let has_item = st.current_result.is_some();

            // Hide all unrelated item-specific chrome & verdict band item context so Maps & Session
            // always shows a clean `"ATLAS & MAPS"` header with zero Equip misclick hazard.
            st.chrome_rendered = false;
            Self::sync_drawer_item_chrome(&mut st, true);
            Self::set_decision_class(&mut st, None);
            st.badge_lbl.set_text("ATLAS & MAPS");
            st.hint_lbl.set_text(if has_item {
                "click any tab to return"
            } else {
                "endgame suite"
            });
            st.slot_lbl.set_visible(false);
            st.vs_btn.set_visible(false);
            st.hist_prev_btn.set_visible(false);
            st.hist_lbl.set_visible(false);
            st.hist_next_btn.set_visible(false);

            if let Some(cur) = st.current_result.clone() {
                let tr_opt = st.tablet_relic_for(&cur);
                if !cur.price_only && cur.waystone.is_none() && cur.ok && !cur.slots.is_empty() {
                    st.nav_row.set_visible(true);
                    for b in &st.nav_tab_btns {
                        b.set_visible(true);
                    }
                } else if tr_opt.is_some() && cur.slots.is_empty() && cur.price.is_some() {
                    Self::configure_nav_two_tab(&st, "Scanner", st.active_tab);
                } else if cur.waystone.is_some() && cur.price.is_some() {
                    Self::configure_nav_two_tab(&st, "Waystone", st.active_tab);
                } else if cur.price.is_some() {
                    Self::configure_nav_price_only(&st, true);
                } else {
                    st.nav_row.set_visible(false);
                }
                st.nav_equip_btn.set_visible(false);
                st.nav_spacer.set_visible(false);
                for b in &st.nav_tab_btns {
                    b.remove_css_class("active");
                }
            } else {
                st.nav_row.set_visible(false);
            }

            // Hide any mounted item tab panels and rebuild Maps panel cleanly.
            for p in st.tab_panels.iter().flatten() {
                p.set_visible(false);
            }
            Self::clear_maps_panel(&mut st);
            let panel = GtkBox::new(Orientation::Vertical, 3);
            let handles = build_maps_drawer(&panel, maps_state, self.clone(), &tips, maps_scroll_h);
            st.body_box.append(&panel);
            st.maps_panel = Some(panel);
            st.maps_handles = Some(handles);
            st.has_editable_entries = false;
            (st.win.clone(), st.hovered)
        };
        // Zero text inputs -> always KeyboardMode::None!
        Self::apply_layer_keyboard_mode(&win, hovered, false);
    }

    pub fn show_status_toast(&self, msg: &str, is_err: bool) {
        let mut st = self.state.borrow_mut();
        st.status_override = Some((msg.to_string(), is_err));
        st.footer_lbl.remove_css_class("ok");
        st.footer_lbl.remove_css_class("err");
        st.footer_lbl.add_css_class(if is_err { "err" } else { "ok" });
        st.footer_lbl.set_text(msg);
    }

    pub(crate) fn request_set_wallet_mode(&self, mode: BudgetMode) {
        let (valuation, budget_ex) = {
            let st = self.state.borrow();
            let w = st.wallet_state.borrow();
            (w.valuation, w.budget_ex)
        };
        self.request_update_wallet(mode, valuation, budget_ex);
    }

    pub(crate) fn request_set_wallet_valuation(&self, valuation: WalletValuationMode) {
        let (mode, budget_ex) = {
            let st = self.state.borrow();
            let w = st.wallet_state.borrow();
            (w.mode, w.budget_ex)
        };
        self.request_update_wallet(mode, valuation, budget_ex);
    }

    pub(crate) fn request_set_wallet_budget(&self, budget_ex: Option<f64>) {
        let (mode, valuation) = {
            let st = self.state.borrow();
            let w = st.wallet_state.borrow();
            (w.mode, w.valuation)
        };
        self.request_update_wallet(mode, valuation, budget_ex);
    }

    pub(crate) fn request_update_wallet(
        &self,
        mode: BudgetMode,
        valuation: WalletValuationMode,
        budget_ex: Option<f64>,
    ) {
        let (tx, should_rerender) = {
            let mut st = self.state.borrow_mut();
            {
                let mut w = st.wallet_state.borrow_mut();
                w.mode = mode;
                w.valuation = valuation;
                w.budget_ex = budget_ex;
            }
            st.pending_wallet_ops.set(st.pending_wallet_ops.get() + 1);
            Self::invalidate_tab_panel(&mut st, 5);
            (
                st.action_tx.clone(),
                st.active_tab == ActiveTab::Craft && st.current_result.is_some(),
            )
        };
        let _ = tx.send(UiAction::UpdateWallet {
            mode,
            valuation,
            budget_ex,
        });
        if should_rerender {
            self.render_body_only();
        }
        self.reset_hide_timer();
    }

    /// Optimistically adjusts a Wallet stack in-place (zero panel teardown, preserves Wallet scroll)
    /// and returns `(new_qty, total_tracked_stacks)`.
    pub(crate) fn request_adjust_wallet_stack_in_place(&self, name: String, delta: i32) -> (u32, usize) {
        let (tx, new_qty, tracked_cnt) = {
            let st = self.state.borrow();
            let (q, cnt) = {
                let mut w = st.wallet_state.borrow_mut();
                w.add_to_stack(&name, delta);
                let canon = crate::craft::canonicalize_currency_name(&name);
                (w.owned.get(&canon).copied().unwrap_or(0), w.owned.len())
            };
            st.pending_wallet_ops.set(st.pending_wallet_ops.get() + 1);
            (st.action_tx.clone(), q, cnt)
        };
        let _ = tx.send(UiAction::AdjustWalletStack { name, delta });
        self.reset_hide_timer();
        (new_qty, tracked_cnt)
    }

    pub fn update_wallet(&self, wallet: WalletState, refresh_craft: bool) {
        let (should_rerender, bg_craft_req) = {
            let mut st = self.state.borrow_mut();
            let (applied_final, ui_changed) = {
                let mut local = st.wallet_state.borrow_mut();
                reconcile_wallet_update(&mut local, wallet, &st.pending_wallet_ops)
            };
            if !applied_final {
                (false, None)
            } else {
                let on_craft = st.active_tab == ActiveTab::Craft;
                let req = if refresh_craft {
                    if on_craft
                        && let Some(res) = st.current_result.as_ref()
                        && !res.price_only
                        && res.waystone.is_none()
                        && !res.candidate_raw.is_empty()
                    {
                        let slot = st.active_slot_name();
                        let generation = st
                            .craft_state
                            .borrow_mut()
                            .start_background_refresh(&res.candidate_raw, &slot);
                        Some((
                            st.action_tx.clone(),
                            res.candidate_raw.clone(),
                            slot,
                            generation,
                        ))
                    } else {
                        st.craft_state.borrow_mut().invalidate_report();
                        None
                    }
                } else {
                    None
                };
                if ui_changed {
                    Self::invalidate_tab_panel(&mut st, 5);
                }
                (ui_changed && on_craft && st.current_result.is_some(), req)
            }
        };
        if let Some((tx, candidate_raw, slot, generation)) = bg_craft_req {
            let _ = tx.send(UiAction::RequestCraftReport {
                candidate_raw,
                slot,
                generation,
            });
        }
        if should_rerender {
            self.render_body_only();
        }
    }

    pub(crate) fn collapse_any_drawer_if_expanded(&self) -> bool {
        let (collapsed, maps_was_open, has_current) = {
            let mut st = self.state.borrow_mut();
            let was_maps = st.maps_state.borrow().open;
            let c = Self::collapse_all_drawers_in_state(&mut st);
            (c, was_maps, st.current_result.is_some())
        };
        if collapsed {
            if has_current {
                if maps_was_open {
                    self.render_selected();
                } else {
                    self.render_body_only();
                }
                self.refresh_window_width_only();
                self.reset_hide_timer();
            } else {
                self.hide();
            }
        }
        collapsed
    }

    pub(crate) fn rerender_craft_panel(&self) {
        let has_current = {
            let mut st = self.state.borrow_mut();
            Self::invalidate_tab_panel(&mut st, 5);
            st.current_result.is_some()
        };
        if has_current {
            self.render_body_only();
            self.reset_hide_timer();
        }
    }

    fn ensure_craft_report_requested(&self) {
        let req = {
            let st = self.state.borrow();
            if st.active_tab != ActiveTab::Craft {
                return;
            }
            let Some(res) = st.current_result.as_ref() else {
                return;
            };
            if res.price_only || res.waystone.is_some() || res.candidate_raw.is_empty() {
                return;
            }
            let slot = st.active_slot_name();
            let mut cs = st.craft_state.borrow_mut();
            if cs.is_loading_for(&res.candidate_raw, &slot) {
                None
            } else if cs.report_for(&res.candidate_raw, &slot).is_some() {
                if cs.expanded && cs.economy.is_none() {
                    let generation = cs.start_background_refresh(&res.candidate_raw, &slot);
                    Some((
                        st.action_tx.clone(),
                        res.candidate_raw.clone(),
                        slot,
                        generation,
                    ))
                } else {
                    None
                }
            } else {
                let generation = crate::next_craft_generation();
                cs.requested_generation = generation;
                cs.loading_raw = Some(res.candidate_raw.clone());
                cs.loading_slot = Some(slot.clone());
                Some((
                    st.action_tx.clone(),
                    res.candidate_raw.clone(),
                    slot,
                    generation,
                ))
            }
        };
        if let Some((tx, candidate_raw, slot, generation)) = req {
            let _ = tx.send(UiAction::RequestCraftReport {
                candidate_raw,
                slot,
                generation,
            });
        }
    }

    pub(crate) fn open_craft_subtab_expanded(&self, target: CraftSubTab) {
        let (has_current, was_maps) = {
            let mut st = self.state.borrow_mut();
            let was_maps = st.maps_state.borrow().open;
            if st.active_tab != ActiveTab::Craft {
                st.active_tab = ActiveTab::Craft;
            }
            if st.build_doctor_state.borrow_mut().collapse() {
                Self::invalidate_tab_panel(&mut st, 3);
            }
            if st.price_queue_state.borrow_mut().collapse() {
                Self::invalidate_tab_panel(&mut st, 4);
            }
            if st.maps_state.borrow_mut().collapse() {
                Self::clear_maps_panel(&mut st);
                st.maps_btn.remove_css_class("active");
            }
            {
                let mut cs = st.craft_state.borrow_mut();
                cs.expanded = true;
                cs.sub_tab = target;
            }
            st.pinned = true;
            st.pin_btn.add_css_class("active");
            if let Some(id) = st.hide_timer.take() {
                id.remove();
            }
            Self::invalidate_tab_panel(&mut st, 5);
            (st.current_result.is_some(), was_maps)
        };
        self.ensure_craft_report_requested();
        self.refresh_window_width_only();
        if has_current {
            if was_maps {
                self.render_selected();
            } else {
                self.render_body_only();
            }
        }
    }

    pub(crate) fn request_solve_craft_plan(
        &self,
        candidate_raw: String,
        slot: String,
        targets: Vec<crate::craft::solver::CraftTargetSpec>,
        mode: crate::craft::solver::SolveMode,
        budget_ex: Option<f64>,
    ) {
        let (tx, generation) = {
            let mut st = self.state.borrow_mut();
            let generation = st.craft_state.borrow_mut().begin_plan_solve();
            Self::invalidate_tab_panel(&mut st, 5);
            (st.action_tx.clone(), generation)
        };
        let _ = tx.send(UiAction::SolveCraftPlan {
            candidate_raw,
            slot,
            targets,
            mode,
            budget_ex,
            generation,
        });
        self.render_body_only();
        self.reset_hide_timer();
    }

    pub(crate) fn request_eval_virtual_bench_pob(&self, virtual_raw: String, slot: String) {
        let (tx, generation) = {
            let mut st = self.state.borrow_mut();
            let generation = st.craft_state.borrow_mut().begin_bench_pob_eval();
            Self::invalidate_tab_panel(&mut st, 5);
            (st.action_tx.clone(), generation)
        };
        let _ = tx.send(UiAction::EvalVirtualBenchPob {
            virtual_raw,
            slot,
            generation,
        });
        self.render_body_only();
        self.reset_hide_timer();
    }

    pub(crate) fn request_open_craft_buy_search(
        &self,
        item_type: String,
        base_name: String,
        min_ilvl: u8,
        targets: Vec<crate::craft::solver::CraftTargetSpec>,
    ) {
        let tx = self.state.borrow().action_tx.clone();
        let _ = tx.send(UiAction::OpenCraftBuySearch {
            item_type,
            base_name,
            min_ilvl,
            targets,
        });
        self.reset_hide_timer();
    }

    pub fn show_craft_plan_ready(
        &self,
        candidate_raw: String,
        generation: u64,
        plan: crate::craft::CraftPlanReport,
    ) {
        let should_rerender = {
            let mut st = self.state.borrow_mut();
            let matches_current = st
                .current_result
                .as_ref()
                .is_some_and(|r| !candidate_raw.is_empty() && r.candidate_raw == candidate_raw);
            if !matches_current {
                false
            } else {
                let accepted = st
                    .craft_state
                    .borrow_mut()
                    .apply_plan_ready(candidate_raw, generation, plan);
                if accepted {
                    Self::invalidate_tab_panel(&mut st, 5);
                    st.active_tab == ActiveTab::Craft && st.current_result.is_some()
                } else {
                    false
                }
            }
        };
        if should_rerender {
            self.render_body_only();
        }
    }

    pub fn show_craft_plan_error(&self, generation: u64, message: String) {
        let should_rerender = {
            let mut st = self.state.borrow_mut();
            let accepted = st
                .craft_state
                .borrow_mut()
                .apply_plan_error(generation, message);
            if accepted {
                Self::invalidate_tab_panel(&mut st, 5);
                st.active_tab == ActiveTab::Craft && st.current_result.is_some()
            } else {
                false
            }
        };
        if should_rerender {
            self.render_body_only();
        }
    }

    pub fn show_bench_pob_delta(
        &self,
        generation: u64,
        dps_pct: f64,
        ehp_pct: f64,
        max_hit_delta: f64,
        summary: String,
    ) {
        let should_rerender = {
            let mut st = self.state.borrow_mut();
            let accepted = st.craft_state.borrow_mut().apply_bench_pob_delta(
                generation,
                dps_pct,
                ehp_pct,
                max_hit_delta,
                summary,
            );
            if accepted {
                Self::invalidate_tab_panel(&mut st, 5);
                st.active_tab == ActiveTab::Craft && st.current_result.is_some()
            } else {
                false
            }
        };
        if should_rerender {
            self.render_body_only();
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show_craft_report(
        &self,
        candidate_raw: String,
        slot: String,
        generation: u64,
        report: crate::craft::DeterministicCraftReport,
        pool: Option<std::sync::Arc<crate::craft::CraftPool>>,
        weights: Option<std::sync::Arc<crate::craft::WeightTable>>,
        economy: Option<std::sync::Arc<crate::price::economy::EconomySnapshot>>,
    ) {
        let should_rerender = {
            let mut st = self.state.borrow_mut();
            let matches_current = st
                .current_result
                .as_ref()
                .is_some_and(|r| !candidate_raw.is_empty() && r.candidate_raw == candidate_raw);
            let active_slot = st.active_slot_name();
            let mut cs = st.craft_state.borrow_mut();
            if generation != cs.requested_generation {
                // Stale pre-switch / pre-Sync / pre-Equip reply — silently drop!
                false
            } else {
                if cs.loading_raw.as_deref() == Some(candidate_raw.as_str())
                    && cs.loading_slot.as_deref().unwrap_or("") == slot
                {
                    cs.loading_raw = None;
                    cs.loading_slot = None;
                }
                if pool.is_some() {
                    cs.pool = pool;
                }
                if weights.is_some() {
                    cs.weights = weights;
                }
                if economy.is_some() {
                    cs.economy = economy;
                }
                if !matches_current || active_slot != slot {
                    false
                } else {
                    cs.update_pinned_plan_diff(&candidate_raw, &report);
                    cs.report = Some((candidate_raw, Rc::new(report)));
                    cs.report_slot = Some(slot);
                    let viewing_wallet = st.active_tab == ActiveTab::Craft
                        && cs.expanded
                        && cs.sub_tab == CraftSubTab::Wallet;
                    drop(cs);
                    if viewing_wallet {
                        // Keep the active Wallet sub-tab panel intact so background craft
                        // refreshes never snap the Wallet scroll position back to the top;
                        // switching sub-tabs or collapsing invalidates panel 5 automatically.
                        false
                    } else {
                        Self::invalidate_tab_panel(&mut st, 5);
                        st.active_tab == ActiveTab::Craft
                    }
                }
            }
        };
        if should_rerender {
            self.render_body_only();
        }
    }

    /// Clears in-flight Craft loading state when `generation` matches (or is `0`) and re-renders
    /// if the Craft tab is currently active (worker panic / error recovery).
    pub fn clear_craft_loading(&self, generation: u64) {
        let should_rerender = {
            let mut st = self.state.borrow_mut();
            let cleared = st.craft_state.borrow_mut().clear_loading(generation);
            if cleared {
                Self::invalidate_tab_panel(&mut st, 5);
                st.active_tab == ActiveTab::Craft && st.current_result.is_some()
            } else {
                false
            }
        };
        if should_rerender {
            self.render_body_only();
        }
    }

    pub fn hide(&self) {
        let (win, tips, drag_grip, resize_grip, collapsed) = {
            let mut st = self.state.borrow_mut();
            if let Some(id) = st.hide_timer.take() {
                id.remove();
            }
            if let Some(id) = st.focus_hide_timer.take() {
                id.remove();
            }
            st.hovered = false;
            st.dragging = false;
            st.resizing = false;
            st.hidden_by_focus_loss = false;
            let collapsed = Self::collapse_all_drawers_in_state(&mut st);
            Self::clear_tab_panels(&mut st);
            Self::evict_craft_heavy_payloads(&mut st, true);
            st.chrome_rendered = false;
            (
                st.win.clone(),
                st.tips.clone(),
                st.drag_grip.clone(),
                st.resize_grip.clone(),
                collapsed,
            )
        };
        if collapsed {
            self.refresh_window_width_only();
        }
        drag_grip.remove_css_class("dragging");
        resize_grip.remove_css_class("resizing");
        tips.set_suppressed(false);
        tips.hide_all();
        if gtk4_layer_shell::is_supported() && win.is_layer_window() {
            win.set_keyboard_mode(KeyboardMode::None);
        }
        win.set_visible(false);
        crate::trim_process_heap();
    }

    /// Re-evaluates monitor resolution, applies CSS/icon/layout scaling, and updates the
    /// tooltip manager + scale badge without holding `RefCell` borrows across GTK mutations.
    fn apply_scale_and_layout(&self, rerender: bool) {
        struct ScaleSnapshot {
            css_provider: CssProvider,
            win: ApplicationWindow,
            card: GtkBox,
            cfg: UiConfig,
            eff_scale: f64,
            mon: MonitorMetrics,
            explicit_mon: Option<gdk::Monitor>,
            hud_origin: Rc<Cell<(i32, i32)>>,
            tips: TooltipManager,
            badge: Button,
            div_pic: Option<Picture>,
            corner_icons: Option<[Image; 4]>,
            corner_theme_changed: bool,
            corner_is_poe2: bool,
            two_line: bool,
            endcap_l: Image,
            endcap_r: Image,
            drag_grip_icon: Image,
            vs_icon: Image,
            maps_icon: Image,
            pin_icon: Image,
            sync_icon: Image,
            nav_price_icon: Image,
            price_pill_icon: Image,
            price_pill_warn: Image,
            resize_grip_icon: Image,
            has_res: bool,
            maps_open: bool,
            layout_scale_changed: bool,
            css_changed: bool,
            resizing: bool,
            craft_expanded: bool,
        }
        let snap = {
            let mut st = self.state.borrow_mut();
            let (explicit_mon, mon) = resolve_active_monitor(&st.win, &st.ui_cfg);
            let eff = effective_scale(&st.ui_cfg, mon);
            let want_poe2 = is_poe2_theme(&st.ui_cfg);
            let corner_theme_changed = want_poe2 != st.corner_is_poe2;
            let layout_scale_changed = mon != st.mon_metrics
                || (eff - st.eff_scale).abs() >= 0.01
                || corner_theme_changed;
            let new_css_key = css_cache_key(&st.ui_cfg, eff);
            let css_changed = new_css_key != st.loaded_css_key;
            if css_changed {
                st.loaded_css_key = new_css_key;
            }
            st.corner_is_poe2 = want_poe2;
            st.mon_metrics = mon;
            st.eff_scale = eff;
            ScaleSnapshot {
                css_provider: st.css_provider.clone(),
                win: st.win.clone(),
                card: st.card.clone(),
                cfg: st.ui_cfg.clone(),
                eff_scale: eff,
                mon,
                explicit_mon,
                hud_origin: Rc::clone(&st.hud_origin),
                tips: st.tips.clone(),
                badge: st.scale_badge.clone(),
                div_pic: st.divider_pic.clone(),
                corner_icons: st.corner_icons.clone(),
                corner_theme_changed,
                corner_is_poe2: want_poe2,
                two_line: st.base_lbl.is_visible(),
                endcap_l: st.endcap_l.clone(),
                endcap_r: st.endcap_r.clone(),
                drag_grip_icon: st.drag_grip_icon.clone(),
                vs_icon: st.vs_icon.clone(),
                maps_icon: st.maps_icon.clone(),
                pin_icon: st.pin_icon.clone(),
                sync_icon: st.sync_icon.clone(),
                nav_price_icon: st.nav_price_icon.clone(),
                price_pill_icon: st.price_pill_icon.clone(),
                price_pill_warn: st.price_pill_warn.clone(),
                resize_grip_icon: st.resize_grip_icon.clone(),
                has_res: st.current_result.is_some(),
                maps_open: st.maps_state.borrow().open,
                layout_scale_changed,
                css_changed,
                resizing: st.resizing,
                craft_expanded: st.is_any_drawer_expanded(),
            }
        };
        let eff_scale = snap.eff_scale;
        if snap.css_changed {
            snap.css_provider
                .load_from_data(&build_css_scaled(&snap.cfg, eff_scale));
        }
        snap.badge
            .set_label(&format!("{}%", (eff_scale * 100.0).round() as i32));
        if (snap.cfg.scale - 1.0).abs() > 0.015 {
            snap.badge.add_css_class("scale-custom");
        } else {
            snap.badge.remove_css_class("scale-custom");
        }
        if let Some(pic) = snap.div_pic {
            pic.set_size_request(scale_px(260, eff_scale, 180), scale_px(9, eff_scale, 6));
        }
        if let Some(corners) = snap.corner_icons {
            let cpx = scale_px(14, eff_scale, 10);
            let names = corner_asset_names(snap.corner_is_poe2);
            for (img, name) in corners.iter().zip(names.iter()) {
                img.set_pixel_size(cpx);
                if snap.corner_theme_changed {
                    set_icon(img, name);
                }
            }
        }
        let cap_px = scale_px(
            if snap.two_line {
                ENDCAP_PX_TWO_LINE
            } else {
                ENDCAP_PX_ONE_LINE
            },
            eff_scale,
            22,
        );
        snap.endcap_l.set_pixel_size(cap_px);
        snap.endcap_r.set_pixel_size(cap_px);
        snap.drag_grip_icon
            .set_pixel_size(scale_px(13, eff_scale, 10));
        snap.vs_icon.set_pixel_size(scale_px(13, eff_scale, 10));
        snap.maps_icon.set_pixel_size(scale_px(12, eff_scale, 10));
        snap.pin_icon.set_pixel_size(scale_px(12, eff_scale, 10));
        snap.sync_icon.set_pixel_size(scale_px(13, eff_scale, 10));
        snap.nav_price_icon
            .set_pixel_size(scale_px(12, eff_scale, 10));
        snap.price_pill_icon
            .set_pixel_size(scale_px(14, eff_scale, 11));
        snap.price_pill_warn
            .set_pixel_size(scale_px(12, eff_scale, 10));
        snap.resize_grip_icon
            .set_pixel_size(scale_px(12, eff_scale, 10));
        apply_window_layout(
            &snap.win,
            &snap.card,
            &snap.cfg,
            eff_scale,
            snap.mon,
            snap.explicit_mon.as_ref(),
            &snap.hud_origin,
            snap.craft_expanded,
        );
        snap.tips.update_context(&snap.cfg, eff_scale, snap.mon);
        if rerender || (snap.layout_scale_changed && !snap.resizing) {
            if snap.maps_open {
                self.render_maps_drawer_view();
            } else if snap.has_res {
                self.render_selected();
            }
        }
    }

    fn apply_user_scale_live(&self, new_scale: f64, rerender: bool) {
        let clamped = UiConfig::clamp_scale(new_scale);
        {
            let Ok(mut st) = self.state.try_borrow_mut() else {
                return;
            };
            st.ui_cfg.scale = (clamped * 100.0).round() / 100.0;
        }
        self.apply_scale_and_layout(rerender);
    }

    fn schedule_persist_scale(&self, scale: f64) {
        let mut st = self.state.borrow_mut();
        if let Some(id) = st.scale_persist_timer.take() {
            id.remove();
        }
        let tx = st.action_tx.clone();
        let ui_c = self.clone();
        let id = glib::timeout_add_local_once(std::time::Duration::from_millis(400), move || {
            if let Ok(mut st2) = ui_c.state.try_borrow_mut() {
                st2.scale_persist_timer = None;
            }
            let _ = tx.send(UiAction::SetScale(scale));
        });
        st.scale_persist_timer = Some(id);
    }

    fn refresh_monitor_scaling(&self) {
        let changed = {
            let Ok(st) = self.state.try_borrow() else {
                return;
            };
            let (_, mon) = resolve_active_monitor(&st.win, &st.ui_cfg);
            let eff = effective_scale(&st.ui_cfg, mon);
            mon != st.mon_metrics || (eff - st.eff_scale).abs() >= 0.01
        };
        if changed {
            self.apply_scale_and_layout(true);
        }
    }

    pub(crate) fn rerender_current(&self) {
        self.render_selected();
        self.reset_hide_timer();
    }

    /// Reacts to compositor window/workspace focus changes so the overlay disappears immediately
    /// when switching to another app or virtual desktop (Niri, Hyprland, Sway, X11).
    pub fn handle_focus_change(&self, snap: FocusSnapshot) {
        enum Action {
            None,
            DeferSameWorkspaceNone,
            Hide {
                win: ApplicationWindow,
                tips: TooltipManager,
            },
            Restore {
                win: ApplicationWindow,
            },
        }
        let act = {
            let Ok(mut st) = self.state.try_borrow_mut() else {
                return;
            };
            if let Some(id) = st.focus_hide_timer.take() {
                id.remove();
            }
            if !st.ui_cfg.hide_on_focus_loss || st.dragging || st.resizing {
                Action::None
            } else if st.win.is_visible() {
                if st.owner_focus.is_none() {
                    if let Some(ctx) = snap.window.as_ref()
                        && !ctx.is_self_overlay()
                    {
                        st.owner_focus = Some(ctx.clone());
                    }
                    Action::None
                } else if let Some(owner) = st.owner_focus.as_ref() {
                    if snap.window.is_none() && snap.is_same_workspace_as(owner) {
                        if st.win.is_active() {
                            // Self-focus on Wayland compositors like Niri (e.g. typing in filter Entry)
                            // clears the focused xdg-toplevel on the same workspace while our window is active.
                            Action::None
                        } else if st.hovered && st.has_editable_entries {
                            // IPC `WindowFocusChanged { id: null }` can beat Wayland `wl_keyboard::enter`
                            // by microseconds when clicking a Price-tab input/control on Niri/Hyprland.
                            // Defer 55 ms and re-verify `win.is_active()` + live snapshot before hiding.
                            Action::DeferSameWorkspaceNone
                        } else {
                            if let Some(id) = st.hide_timer.take() {
                                id.remove();
                            }
                            st.hovered = false;
                            st.hidden_by_focus_loss = st.pinned && st.current_result.is_some();
                            let _ = Self::collapse_all_drawers_in_state(&mut st);
                            Self::clear_tab_panels(&mut st);
                            Self::evict_craft_heavy_payloads(&mut st, true);
                            Action::Hide {
                                win: st.win.clone(),
                                tips: st.tips.clone(),
                            }
                        }
                    } else if !FocusContext::matches_owner(owner, snap.window.as_ref()) {
                        if let Some(id) = st.hide_timer.take() {
                            id.remove();
                        }
                        st.hovered = false;
                        // Restore automatically when returning to PoE 2 ONLY if the user pinned
                        // an active item HUD (never restore an empty window after Maps collapses).
                        st.hidden_by_focus_loss = st.pinned && st.current_result.is_some();
                        let _ = Self::collapse_all_drawers_in_state(&mut st);
                        Self::clear_tab_panels(&mut st);
                        Self::evict_craft_heavy_payloads(&mut st, true);
                        Action::Hide {
                            win: st.win.clone(),
                            tips: st.tips.clone(),
                        }
                    } else {
                        Action::None
                    }
                } else {
                    Action::None
                }
            } else if st.hidden_by_focus_loss && st.pinned {
                let back_on_owner = st
                    .owner_focus
                    .as_ref()
                    .is_some_and(|owner| FocusContext::matches_owner(owner, snap.window.as_ref()));
                if back_on_owner {
                    st.hidden_by_focus_loss = false;
                    Action::Restore {
                        win: st.win.clone(),
                    }
                } else {
                    Action::None
                }
            } else {
                Action::None
            }
        };
        match act {
            Action::None => {}
            Action::DeferSameWorkspaceNone => {
                let ui_c = self.clone();
                let id = glib::timeout_add_local_once(
                    std::time::Duration::from_millis(55),
                    move || {
                        let to_hide = {
                            let Ok(mut st) = ui_c.state.try_borrow_mut() else {
                                return;
                            };
                            st.focus_hide_timer = None;
                            if !st.ui_cfg.hide_on_focus_loss
                                || st.dragging
                                || st.resizing
                                || !st.win.is_visible()
                                || st.win.is_active()
                            {
                                None
                            } else {
                                let live = focus_watch::current_focus_snapshot();
                                let still_off_owner =
                                    st.owner_focus.as_ref().is_some_and(|owner| {
                                        !FocusContext::matches_owner(owner, live.window.as_ref())
                                    });
                                if still_off_owner {
                                    if let Some(hid) = st.hide_timer.take() {
                                        hid.remove();
                                    }
                                    st.hovered = false;
                                    st.hidden_by_focus_loss =
                                        st.pinned && st.current_result.is_some();
                                    let _ = Self::collapse_all_drawers_in_state(&mut st);
                                    Self::clear_tab_panels(&mut st);
                                    Self::evict_craft_heavy_payloads(&mut st, true);
                                    Some((st.win.clone(), st.tips.clone()))
                                } else {
                                    None
                                }
                            }
                        };
                        if let Some((win, tips)) = to_hide {
                            ui_c.refresh_window_width_only();
                            tips.hide_all();
                            if gtk4_layer_shell::is_supported() && win.is_layer_window() {
                                win.set_keyboard_mode(KeyboardMode::None);
                            }
                            win.set_visible(false);
                            crate::trim_process_heap();
                        }
                    },
                );
                if let Ok(mut st) = self.state.try_borrow_mut() {
                    st.focus_hide_timer = Some(id);
                } else {
                    id.remove();
                }
            }
            Action::Hide { win, tips } => {
                self.refresh_window_width_only();
                tips.hide_all();
                if gtk4_layer_shell::is_supported() && win.is_layer_window() {
                    win.set_keyboard_mode(KeyboardMode::None);
                }
                win.set_visible(false);
                crate::trim_process_heap();
            }
            Action::Restore { win } => {
                let (has_current, need_full, need_body) = self
                    .state
                    .try_borrow()
                    .map(|st| {
                        let has_cur = st.current_result.is_some();
                        let need_full =
                            has_cur && (!st.chrome_rendered || !st.title_row.is_visible());
                        let panel_idx = if st
                            .current_result
                            .as_ref()
                            .is_some_and(|r| r.price_only)
                        {
                            4
                        } else {
                            tab_index(st.active_tab)
                        };
                        let need_body =
                            has_cur && !need_full && st.tab_panels[panel_idx].is_none();
                        (has_cur, need_full, need_body)
                    })
                    .unwrap_or((false, false, false));
                if !has_current {
                    return;
                }
                if need_full {
                    self.render_selected();
                } else if need_body {
                    self.render_body_only();
                }
                if win.is_layer_window() {
                    win.present();
                } else {
                    win.set_visible(true);
                }
            }
        }
    }

    pub fn reload_ui_config(&self, cfg: &UiConfig) {
        let (should_apply, should_rerender) = {
            let mut st = self.state.borrow_mut();
            if let Some(id) = st.scale_persist_timer.take() {
                id.remove();
            }
            st.auto_hide_ms = cfg.auto_hide_ms.max(4000);
            if st.dragging || st.resizing {
                // Never overwrite live window geometry mid-drag/resize.
                st.ui_cfg.hide_on_focus_loss = cfg.hide_on_focus_loss;
                st.ui_cfg.auto_hide_ms = cfg.auto_hide_ms;
                (false, false)
            } else {
                let scale_changed = (st.ui_cfg.scale - cfg.scale).abs() >= 0.005
                    || st.ui_cfg.auto_scale != cfg.auto_scale
                    || st.ui_cfg.theme != cfg.theme
                    || st.ui_cfg.monitor != cfg.monitor;
                st.ui_cfg = cfg.clone();
                st.dock_btn.set_label(dock_flip_glyph(&cfg.anchor));
                (true, scale_changed && st.current_result.is_some())
            }
        };
        if should_apply {
            self.apply_scale_and_layout(should_rerender);
        }
    }

    fn reset_to_dock(&self) {
        let (win, tips, tx, anchor) = {
            let mut st = self.state.borrow_mut();
            st.ui_cfg.pos_x = None;
            st.ui_cfg.pos_y = None;
            st.hovered = false;
            st.status_override = Some((format!("Snapped to {} dock", st.ui_cfg.anchor), false));
            (
                st.win.clone(),
                st.tips.clone(),
                st.action_tx.clone(),
                st.ui_cfg.anchor.clone(),
            )
        };
        tips.hide_all();
        if gtk4_layer_shell::is_supported() && win.is_layer_window() {
            win.set_keyboard_mode(KeyboardMode::None);
        }
        self.apply_scale_and_layout(false);
        self.render_selected();
        let _ = tx.send(UiAction::SetAnchor(anchor));
        self.reset_hide_timer();
    }

    pub fn flip_dock(&self) {
        let (win, tips, tx, new_anchor) = {
            let mut st = self.state.borrow_mut();
            let next = flip_anchor_horizontal(&st.ui_cfg.anchor).to_string();
            st.ui_cfg.anchor = next.clone();
            st.ui_cfg.pos_x = None;
            st.ui_cfg.pos_y = None;
            st.dock_btn.set_label(dock_flip_glyph(&next));
            st.hovered = false;
            (st.win.clone(), st.tips.clone(), st.action_tx.clone(), next)
        };
        tips.hide_all();
        if gtk4_layer_shell::is_supported() && win.is_layer_window() {
            win.set_keyboard_mode(KeyboardMode::None);
        }
        self.apply_scale_and_layout(false);
        let _ = tx.send(UiAction::SetAnchor(new_anchor));
        self.reset_hide_timer();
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
        let (collapsed, has_current) = {
            let mut st = self.state.borrow_mut();
            if !st.win.is_visible() {
                return;
            }
            st.compact = !st.compact;
            st.compact_btn
                .set_label(if st.compact { "⊞" } else { "⊟" });
            let maps_open = st.maps_state.borrow().open;
            let collapsed = if st.compact || maps_open {
                Self::collapse_all_drawers_in_state(&mut st)
            } else {
                false
            };
            (collapsed, st.current_result.is_some())
        };
        if !has_current {
            self.hide();
            return;
        }
        self.render_selected();
        if collapsed {
            self.refresh_window_width_only();
        }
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
        let (should_rerender, collapsed_width, maps_was_open, entered_craft) = {
            let mut st = self.state.borrow_mut();
            if !st.win.is_visible() {
                return;
            }
            let was_maps = st.maps_state.borrow().open;
            let Some((is_price_only, is_two_tab, is_error, has_price, has_err_craft)) = st
                .current_result
                .as_ref()
                .map(|r| {
                    let has_tr = st.tablet_relic_for(r).is_some();
                    (
                        r.price_only,
                        r.waystone.is_some() || (has_tr && r.slots.is_empty()),
                        !r.ok || r.slots.is_empty(),
                        r.price.is_some(),
                        error_has_craft_tab(r),
                    )
                })
            else {
                return;
            };
            let prev_tab = st.active_tab;
            let next_tab = if is_price_only {
                prev_tab
            } else if is_two_tab {
                if !has_price {
                    prev_tab
                } else if prev_tab == ActiveTab::Price {
                    ActiveTab::Summary
                } else {
                    ActiveTab::Price
                }
            } else if is_error {
                let mut err_tabs = vec![ActiveTab::Summary];
                if has_price {
                    err_tabs.push(ActiveTab::Price);
                }
                if has_err_craft {
                    err_tabs.push(ActiveTab::Craft);
                }
                if err_tabs.len() <= 1 {
                    prev_tab
                } else {
                    let cur = err_tabs.iter().position(|&t| t == prev_tab).unwrap_or(0) as i32;
                    err_tabs[(cur + delta).rem_euclid(err_tabs.len() as i32) as usize]
                }
            } else {
                let cur = ALL_TABS
                    .iter()
                    .position(|&t| t == prev_tab)
                    .unwrap_or(0) as i32;
                ALL_TABS[(cur + delta).rem_euclid(ALL_TABS.len() as i32) as usize]
            };
            if !was_maps && next_tab == prev_tab {
                (false, false, false, false)
            } else {
                let collapsed = Self::collapse_all_drawers_in_state(&mut st);
                st.active_tab = next_tab;
                (true, collapsed, was_maps, next_tab == ActiveTab::Craft)
            }
        };
        if entered_craft {
            self.ensure_craft_report_requested();
        }
        if maps_was_open {
            self.render_selected();
        } else if should_rerender {
            self.render_body_only();
        }
        if collapsed_width {
            self.refresh_window_width_only();
        }
        if should_rerender {
            self.reset_hide_timer();
        }
    }

    pub fn step_history(&self, delta: isize) {
        let (changed, collapsed_width, on_craft) = {
            let mut st = self.state.borrow_mut();
            if !st.win.is_visible() || st.history.len() <= 1 {
                (false, false, false)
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
                    let has_tr = st.tablet_relic_for(&rc).is_some();
                    let is_err_item = !rc.price_only
                        && rc.waystone.is_none()
                        && !has_tr
                        && (!rc.ok || rc.slots.is_empty());
                    if st.active_tab == ActiveTab::Price
                        && rc.price.is_none()
                        && (rc.waystone.is_some() || has_tr || is_err_item)
                    {
                        st.active_tab = ActiveTab::Summary;
                    }
                    if st.active_tab == ActiveTab::Guide
                        && (rc.price_only
                            || rc.waystone.is_some()
                            || has_tr
                            || is_err_item)
                    {
                        st.active_tab = if rc.price_only {
                            ActiveTab::Price
                        } else {
                            ActiveTab::Summary
                        };
                    }
                    if st.active_tab == ActiveTab::Craft
                        && (rc.price_only
                            || rc.waystone.is_some()
                            || has_tr
                            || (is_err_item && !error_has_craft_tab(&rc)))
                    {
                        st.active_tab = if rc.price_only {
                            ActiveTab::Price
                        } else {
                            ActiveTab::Summary
                        };
                    }
                    let collapsed = if is_err_item {
                        Self::collapse_all_drawers_in_state(&mut st)
                    } else {
                        Self::collapse_non_active_drawers_in_state(&mut st)
                    };
                    *st.price_draft.borrow_mut() = None;
                    st.craft_state.borrow_mut().reset_pool_search();
                    Self::invalidate_tab_panel(&mut st, 5);
                    st.history_index = target;
                    st.selected_slot = rc.best_slot_index;
                    st.current_result = Some(rc);
                    st.equipped_slot = None;
                    st.status_override = None;
                    (true, collapsed, st.active_tab == ActiveTab::Craft)
                } else {
                    (false, false, false)
                }
            }
        };
        if changed {
            if on_craft {
                self.ensure_craft_report_requested();
            }
            self.render_selected();
        }
        if collapsed_width {
            self.refresh_window_width_only();
        }
        if changed {
            self.reset_hide_timer();
        }
    }

    pub(crate) fn request_guide_stage(
        &self,
        index: Option<usize>,
        slots: Vec<String>,
        candidate_raw: String,
    ) {
        let tx = {
            let st = self.state.borrow();
            st.guide_state.borrow_mut().stage_manual = index.is_some();
            st.action_tx.clone()
        };
        let _ = tx.send(UiAction::SetGuideStage {
            index,
            slots,
            candidate_raw,
        });
        self.reset_hide_timer();
    }

    pub(crate) fn request_set_guide_source(
        &self,
        source: String,
        slots: Vec<String>,
        candidate_raw: String,
    ) {
        let trimmed = source.trim().to_string();
        let tx = {
            let mut st = self.state.borrow_mut();
            {
                let mut g = st.guide_state.borrow_mut();
                if trimmed.is_empty() {
                    g.loading = false;
                    g.status = None;
                    g.error = Some(
                        "Paste a guide URL, PoB share code, or local .xml/.build path first."
                            .to_string(),
                    );
                    g.source_expanded = None;
                } else {
                    g.draft_text = trimmed.clone();
                    g.active_source = Some(trimmed.clone());
                    g.loading = true;
                    g.status = Some("⏳ Loading guide…".to_string());
                    g.error = None;
                }
            }
            Self::invalidate_tab_panel(&mut st, 3);
            st.action_tx.clone()
        };
        if trimmed.is_empty() {
            self.render_body_only();
            self.reset_hide_timer();
            return;
        }
        self.render_body_only();
        let _ = tx.send(UiAction::SetGuideSource {
            source: trimmed,
            slots,
            candidate_raw,
        });
        self.reset_hide_timer();
    }

    pub(crate) fn request_paste_and_load_guide(
        &self,
        slots: Vec<String>,
        candidate_raw: String,
    ) {
        let tx = {
            let mut st = self.state.borrow_mut();
            {
                let mut g = st.guide_state.borrow_mut();
                g.loading = true;
                g.status = Some("⏳ Reading clipboard & loading guide…".to_string());
                g.error = None;
            }
            Self::invalidate_tab_panel(&mut st, 3);
            st.action_tx.clone()
        };
        self.render_body_only();
        let _ = tx.send(UiAction::PasteAndLoadGuide {
            slots,
            candidate_raw,
        });
        self.reset_hide_timer();
    }

    pub(crate) fn request_refresh_guide(&self, slots: Vec<String>, candidate_raw: String) {
        let tx = {
            let mut st = self.state.borrow_mut();
            {
                let mut g = st.guide_state.borrow_mut();
                g.loading = true;
                g.status = Some("⏳ Refreshing guide…".to_string());
                g.error = None;
            }
            Self::invalidate_tab_panel(&mut st, 3);
            st.action_tx.clone()
        };
        self.render_body_only();
        let _ = tx.send(UiAction::RefreshGuide {
            slots,
            candidate_raw,
        });
        self.reset_hide_timer();
    }

    pub(crate) fn request_clear_guide(&self) {
        let (tx, candidate_raw) = {
            let mut st = self.state.borrow_mut();
            {
                let mut g = st.guide_state.borrow_mut();
                g.loading = false;
                g.status = None;
                g.error = None;
                g.active_source = None;
                g.draft_text.clear();
                g.source_expanded = None;
                g.stage_manual = false;
                g.notes_expanded = false;
            }
            Self::invalidate_tab_panel(&mut st, 3);
            let cand = st
                .current_result
                .as_ref()
                .map(|r| r.candidate_raw.clone())
                .unwrap_or_default();
            (st.action_tx.clone(), cand)
        };
        self.render_body_only();
        let _ = tx.send(UiAction::ClearGuide { candidate_raw });
        self.reset_hide_timer();
    }

    pub(crate) fn request_cycle_preset(&self, candidate_raw: String) {
        let tx = self.state.borrow().action_tx.clone();
        let _ = tx.send(UiAction::CyclePreset { candidate_raw });
        self.reset_hide_timer();
    }

    pub(crate) fn request_toggle_rotation_skill(
        &self,
        skill: String,
        include: bool,
        candidate_raw: String,
    ) {
        let tx = self.state.borrow().action_tx.clone();
        let _ = tx.send(UiAction::ToggleRotationSkill {
            skill,
            include,
            candidate_raw,
        });
        self.reset_hide_timer();
    }

    pub(crate) fn rerender_guide_panel(&self) {
        let has_current = {
            let mut st = self.state.borrow_mut();
            Self::invalidate_tab_panel(&mut st, 3);
            st.current_result.is_some()
        };
        if has_current {
            self.render_body_only();
            self.reset_hide_timer();
        }
    }

    pub(crate) fn open_price_tab_pinned(&self) {
        let (should_rerender, collapsed, was_maps) = {
            let mut st = self.state.borrow_mut();
            let was_maps = st.maps_state.borrow().open;
            st.pinned = true;
            st.pin_btn.add_css_class("active");
            if let Some(id) = st.hide_timer.take() {
                id.remove();
            }
            let collapsed = Self::collapse_all_drawers_in_state(&mut st);
            st.active_tab = ActiveTab::Price;
            (st.current_result.is_some(), collapsed, was_maps)
        };
        if should_rerender {
            if was_maps {
                self.render_selected();
            } else {
                self.render_body_only();
            }
        }
        if collapsed {
            self.refresh_window_width_only();
        }
    }

    pub(crate) fn request_price_item(
        &self,
        candidate_raw: String,
        options: PriceQueryOptions,
        persist_prefs: bool,
    ) {
        let generation = crate::next_price_generation();
        let (tx, should_rerender) = {
            let mut st = self.state.borrow_mut();
            let st = &mut *st;
            record_price_generation(&mut st.price_generations, &candidate_raw, generation);
            prune_price_generations(&mut st.price_generations, &st.history, &st.current_result);
            let finalized_other = clear_other_history_loading(&mut st.history, Some(&candidate_raw));
            if !finalized_other.is_empty() {
                let mut qs = st.price_queue_state.borrow_mut();
                for (raw, est) in finalized_other {
                    qs.update_price(&raw, &est);
                }
            }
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
            generation,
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

    pub fn show_price_update(&self, candidate_raw: &str, estimate: PriceEstimate, generation: u64) {
        enum PriceRerender {
            None,
            BodyOnly,
            Full,
        }
        let rerender = {
            let mut st = self.state.borrow_mut();
            let st = &mut *st;
            if !candidate_raw.is_empty()
                && !should_accept_price_event(&st.price_generations, candidate_raw, generation)
            {
                return;
            }
            if !candidate_raw.is_empty() {
                record_price_generation(&mut st.price_generations, candidate_raw, generation);
            }
            if estimate.divine_ex_rate.is_finite() && estimate.divine_ex_rate > 1.0 {
                st.last_divine_ex_rate = estimate.divine_ex_rate;
            }
            let is_waystone = st
                .history
                .iter()
                .any(|h| h.candidate_raw == candidate_raw && h.waystone.is_some())
                || st
                    .current_result
                    .as_ref()
                    .is_some_and(|c| c.candidate_raw == candidate_raw && c.waystone.is_some());
            let queue_updated = if is_waystone {
                false
            } else {
                st.price_queue_state
                    .borrow_mut()
                    .update_price(candidate_raw, &estimate)
            };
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
                if queue_updated
                    && st.active_tab == ActiveTab::Price
                    && st.price_queue_state.borrow().expanded
                {
                    Self::invalidate_tab_panel(st, 4);
                    PriceRerender::BodyOnly
                } else {
                    PriceRerender::None
                }
            } else {
                let prev_summary_sig = st
                    .current_result
                    .as_ref()
                    .map(|r| summary_price_signature(r, st.selected_slot));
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

                if res.price_only {
                    PriceRerender::Full
                } else if res.waystone.is_some() || !res.ok || res.slots.is_empty() {
                    Self::invalidate_tab_panel(st, 4);
                    if st.active_tab == ActiveTab::Price || !st.nav_row.is_visible() {
                        PriceRerender::Full
                    } else {
                        PriceRerender::None
                    }
                } else {
                    let next_summary_sig = Some(summary_price_signature(&res, st.selected_slot));
                    let summary_changed = prev_summary_sig != next_summary_sig;
                    if summary_changed {
                        Self::invalidate_tab_panel(st, 0);
                    }
                    Self::invalidate_tab_panel(st, 4);
                    if st.active_tab == ActiveTab::Price
                        || (summary_changed && st.active_tab == ActiveTab::Summary)
                    {
                        PriceRerender::BodyOnly
                    } else {
                        PriceRerender::None
                    }
                }
            }
        };

        match rerender {
            PriceRerender::None => {}
            PriceRerender::BodyOnly => self.render_body_only(),
            PriceRerender::Full => self.render_selected(),
        }
    }

    pub fn cancel_price_loading(&self, candidate_raw: &str, generation: u64) {
        if candidate_raw.is_empty() {
            return;
        }
        enum PriceRerender {
            None,
            BodyOnly,
            Full,
        }
        let rerender = {
            let mut st = self.state.borrow_mut();
            let st = &mut *st;
            if !should_accept_price_event(&st.price_generations, candidate_raw, generation) {
                return;
            }
            let prev_summary_sig = st
                .current_result
                .as_ref()
                .map(|r| summary_price_signature(r, st.selected_slot));
            let changed_current = cancel_loading_for_candidate(
                &mut st.history,
                st.history_index,
                &mut st.current_result,
                candidate_raw,
            );
            let cancelled_est: Option<PriceEstimate> = st
                .current_result
                .as_ref()
                .filter(|r| r.candidate_raw == candidate_raw && r.waystone.is_none())
                .and_then(|r| r.price.as_ref())
                .or_else(|| {
                    st.history
                        .iter()
                        .rev()
                        .find(|r| r.candidate_raw == candidate_raw && r.waystone.is_none())
                        .and_then(|r| r.price.as_ref())
                })
                .filter(|p| p.ok && !p.loading && p.fair_ex > 0.0)
                .cloned();
            let queue_updated = if let Some(ref est) = cancelled_est {
                st.price_queue_state
                    .borrow_mut()
                    .update_price(candidate_raw, est)
            } else {
                false
            };
            if !changed_current {
                if queue_updated
                    && st.active_tab == ActiveTab::Price
                    && st.price_queue_state.borrow().expanded
                {
                    Self::invalidate_tab_panel(st, 4);
                    PriceRerender::BodyOnly
                } else {
                    PriceRerender::None
                }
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
                if res.price_only {
                    PriceRerender::Full
                } else if res.waystone.is_some() || !res.ok || res.slots.is_empty() {
                    Self::invalidate_tab_panel(st, 4);
                    if st.active_tab == ActiveTab::Price {
                        PriceRerender::Full
                    } else {
                        PriceRerender::None
                    }
                } else {
                    let next_summary_sig = Some(summary_price_signature(&res, st.selected_slot));
                    let summary_changed = prev_summary_sig != next_summary_sig;
                    if summary_changed {
                        Self::invalidate_tab_panel(st, 0);
                    }
                    Self::invalidate_tab_panel(st, 4);
                    if st.active_tab == ActiveTab::Price
                        || (summary_changed && st.active_tab == ActiveTab::Summary)
                    {
                        PriceRerender::BodyOnly
                    } else {
                        PriceRerender::None
                    }
                }
            } else {
                PriceRerender::None
            }
        };
        match rerender {
            PriceRerender::None => {}
            PriceRerender::BodyOnly => self.render_body_only(),
            PriceRerender::Full => self.render_selected(),
        }
    }

    pub fn notify_sync_done(
        &self,
        ok: bool,
        msg: &str,
        guide_progress: Option<GuideProgress>,
        archetype_report: Option<crate::pob::archetypes::BuildArchetypeReport>,
    ) {
        let (should_rerender, request_craft, doctor_req) = {
            let mut st = self.state.borrow_mut();
            let st = &mut *st;
            st.syncing = false;
            st.sync_btn.remove_css_class("active");
            st.sync_btn.set_sensitive(true);
            let (cleared_baseline, doc_req) = if ok {
                st.craft_state.borrow_mut().invalidate_report();
                Self::invalidate_tab_panel(st, 5);
                st.build_doctor_state.borrow_mut().invalidate();
                Self::invalidate_tab_panel(st, 3);
                let d_req = if st.active_tab == ActiveTab::Guide
                    && st.build_doctor_state.borrow().expanded
                {
                    st.build_doctor_state
                        .borrow_mut()
                        .begin_request_if_needed()
                        .map(|g| (st.action_tx.clone(), g))
                } else {
                    None
                };
                (Self::clear_baseline_a(st), d_req)
            } else {
                (false, None)
            };
            st.status_override = Some((msg.to_string(), !ok));
            st.footer_lbl.remove_css_class("ok");
            st.footer_lbl.remove_css_class("err");
            st.footer_lbl.add_css_class(if ok { "ok" } else { "err" });
            st.footer_lbl.set_text(msg);
            let guide_changed = apply_guide_update_to_history(
                &mut st.history,
                st.history_index,
                &mut st.current_result,
                guide_progress,
                &[],
                "",
            );
            let (arch_changed, arch_primary_toggled) = if ok {
                apply_archetype_update_to_history(
                    &mut st.history,
                    st.history_index,
                    &mut st.current_result,
                    archetype_report,
                )
            } else {
                (false, false)
            };
            let arch_triggers_rerender =
                arch_primary_toggled || (arch_changed && st.active_tab == ActiveTab::Guide);
            let on_craft = ok && st.active_tab == ActiveTab::Craft;
            let will_rerender = st.current_result.is_some()
                && (st.active_tab == ActiveTab::Guide
                    || on_craft
                    || guide_changed
                    || arch_triggers_rerender
                    || cleared_baseline);
            if arch_changed && !will_rerender {
                Self::invalidate_tab_panel(st, 3);
            }
            (will_rerender, on_craft && st.current_result.is_some(), doc_req)
        };
        if let Some((tx, generation)) = doctor_req {
            let _ = tx.send(UiAction::RequestBuildDoctor { generation });
        }
        if request_craft {
            self.ensure_craft_report_requested();
        }
        if should_rerender {
            self.render_selected();
        }
    }

    pub fn notify_equip_done(
        &self,
        ok: bool,
        msg: &str,
        item_raw: &str,
        slot: &str,
        archetype_report: Option<crate::pob::archetypes::BuildArchetypeReport>,
    ) {
        let (request_craft, doctor_req) = {
            let mut st = self.state.borrow_mut();
            let st = &mut *st;
            st.in_flight_equips = st.in_flight_equips.saturating_sub(1);
            st.status_override = Some((msg.to_string(), !ok));
            let doc_req = if ok {
                st.craft_state.borrow_mut().invalidate_report();
                Self::invalidate_tab_panel(st, 5);
                st.build_doctor_state.borrow_mut().invalidate();
                Self::invalidate_tab_panel(st, 3);
                Self::clear_baseline_a(st);
                let _ = apply_archetype_update_to_history(
                    &mut st.history,
                    st.history_index,
                    &mut st.current_result,
                    archetype_report,
                );
                if st.active_tab == ActiveTab::Guide && st.build_doctor_state.borrow().expanded {
                    st.build_doctor_state
                        .borrow_mut()
                        .begin_request_if_needed()
                        .map(|g| (st.action_tx.clone(), g))
                } else {
                    None
                }
            } else {
                None
            };
            let matches_current = st
                .current_result
                .as_ref()
                .is_some_and(|r| r.candidate_raw == item_raw);
            if ok && matches_current {
                st.equipped_slot = Some(slot.to_string());
            }
            (
                ok && st.active_tab == ActiveTab::Craft && st.current_result.is_some(),
                doc_req,
            )
        };
        if let Some((tx, generation)) = doctor_req {
            let _ = tx.send(UiAction::RequestBuildDoctor { generation });
        }
        if request_craft {
            self.ensure_craft_report_requested();
        }
        self.render_selected();
    }

    pub fn show_guide_update(
        &self,
        gp: Option<GuideProgress>,
        slot_matches: Vec<(String, Option<GuideItemMatch>)>,
        candidate_raw: &str,
        stage_manual: Option<bool>,
        refreshed: Option<ComparisonResult>,
    ) {
        let has_current = {
            let mut st = self.state.borrow_mut();
            let st = &mut *st;
            {
                let mut g = st.guide_state.borrow_mut();
                g.loading = false;
                g.status = None;
                g.error = None;
                if let Some(m) = stage_manual {
                    g.stage_manual = m;
                }
                if let Some(ref prog) = gp {
                    g.active_source = Some(prog.source_url.clone());
                    g.draft_text = prog.source_url.clone();
                    // Auto-collapse source editor once a guide loads cleanly.
                    g.source_expanded = None;
                } else {
                    g.active_source = None;
                    g.draft_text.clear();
                    g.source_expanded = None;
                    g.stage_manual = false;
                    g.notes_expanded = false;
                }
            }
            let cur_differs = st
                .current_result
                .as_ref()
                .is_some_and(|cur| guide_progress_differs(cur.guide_progress.as_ref(), gp.as_ref()));
            if cur_differs || refreshed.is_some() {
                Self::clear_baseline_a(st);
            }
            apply_guide_update_to_history(
                &mut st.history,
                st.history_index,
                &mut st.current_result,
                gp,
                &slot_matches,
                candidate_raw,
            );
            if let Some(mut new_res) = refreshed
                && st.current_result.as_ref().is_some_and(|cur| {
                    !cur.candidate_raw.is_empty() && cur.candidate_raw == new_res.candidate_raw
                })
            {
                if let Some(cur) = st.current_result.as_ref() {
                    if new_res.price.is_none() {
                        new_res.price = cur.price.clone();
                    }
                    if new_res.sell_threshold_ex.is_none() {
                        new_res.sell_threshold_ex = cur.sell_threshold_ex;
                    }
                    if new_res.sell_hint.is_none() {
                        new_res.sell_hint = cur.sell_hint.clone();
                    }
                    if new_res.sell_strictness.is_none() {
                        new_res.sell_strictness = cur.sell_strictness.clone();
                    }
                    if new_res.base_craft_hint.is_none() {
                        new_res.base_craft_hint = cur.base_craft_hint.clone();
                    }
                }
                let rc = Rc::new(new_res);
                let h_idx = st.history_index;
                if let Some(slot_h) = st.history.get_mut(h_idx)
                    && slot_h.candidate_raw == rc.candidate_raw
                {
                    *slot_h = Rc::clone(&rc);
                }
                st.current_result = Some(rc);
                Self::clear_tab_panels(st);
            } else {
                Self::invalidate_tab_panel(st, 3);
            }
            st.current_result.is_some()
        };
        if has_current {
            self.render_selected();
            self.reset_hide_timer();
        }
    }

    pub fn show_guide_status(
        &self,
        loading: bool,
        source: Option<String>,
        status: Option<String>,
        error: Option<String>,
        stage_manual: Option<bool>,
    ) {
        let (has_current, on_guide_tab, had_error_change) = {
            let mut st = self.state.borrow_mut();
            let st = &mut *st;
            let prev_has_err = st.guide_state.borrow().error.is_some();
            {
                let mut g = st.guide_state.borrow_mut();
                g.loading = loading;
                g.status = status;
                g.error = error.clone();
                if let Some(src) = source {
                    g.active_source = Some(src.clone());
                    if g.draft_text.is_empty() || !loading {
                        g.draft_text = src;
                    }
                }
                if let Some(m) = stage_manual {
                    g.stage_manual = m;
                }
                if g.error.is_some() {
                    // Auto-expand Guide Source alongside actionable fetch errors.
                    g.source_expanded = None;
                }
            }
            let now_has_err = st.guide_state.borrow().error.is_some();
            Self::invalidate_tab_panel(st, 3);
            (
                st.current_result.is_some(),
                st.active_tab == ActiveTab::Guide,
                prev_has_err != now_has_err,
            )
        };
        if has_current {
            if had_error_change {
                self.render_selected();
            } else if on_guide_tab {
                self.render_body_only();
            }
        }
    }

    pub fn apply_preset_update(&self, preset: String, refreshed: Option<ComparisonResult>) {
        let has_current = {
            let mut st = self.state.borrow_mut();
            let st = &mut *st;
            Self::clear_baseline_a(st);
            let norm = crate::config::AppConfig::normalize_preset_name(&preset).to_string();
            for hist_rc in st.history.iter_mut() {
                if !hist_rc.price_only {
                    Rc::make_mut(hist_rc).preset_name = norm.clone();
                }
            }
            let h_idx = st.history_index;
            if let Some(mut new_res) = refreshed
                && st
                    .current_result
                    .as_ref()
                    .is_some_and(|cur| !cur.candidate_raw.is_empty() && cur.candidate_raw == new_res.candidate_raw)
            {
                if let Some(cur) = st.current_result.as_ref() {
                    if new_res.price.is_none() {
                        new_res.price = cur.price.clone();
                    }
                    if new_res.sell_threshold_ex.is_none() {
                        new_res.sell_threshold_ex = cur.sell_threshold_ex;
                    }
                    if new_res.sell_hint.is_none() {
                        new_res.sell_hint = cur.sell_hint.clone();
                    }
                    if new_res.sell_strictness.is_none() {
                        new_res.sell_strictness = cur.sell_strictness.clone();
                    }
                    if new_res.base_craft_hint.is_none() {
                        new_res.base_craft_hint = cur.base_craft_hint.clone();
                    }
                }
                let rc = Rc::new(new_res);
                if let Some(slot_h) = st.history.get_mut(h_idx)
                    && slot_h.candidate_raw == rc.candidate_raw
                {
                    *slot_h = Rc::clone(&rc);
                }
                st.current_result = Some(rc);
            } else if let Some(cur_rc) = st.current_result.as_mut()
                && !cur_rc.price_only
            {
                Rc::make_mut(cur_rc).preset_name = norm.clone();
            }
            st.status_override = Some((
                format!("✓ Scoring preset → {}", format_preset_display_name(&norm)),
                false,
            ));
            Self::clear_tab_panels(st);
            st.current_result.is_some()
        };
        if has_current {
            self.render_selected();
            self.reset_hide_timer();
        }
    }

    pub fn apply_comparison_refresh(
        &self,
        mut refreshed: ComparisonResult,
        status: Option<String>,
    ) {
        let updated = {
            let mut st = self.state.borrow_mut();
            let st = &mut *st;
            let matches = st
                .current_result
                .as_ref()
                .is_some_and(|cur| {
                    !cur.candidate_raw.is_empty() && cur.candidate_raw == refreshed.candidate_raw
                });
            if !matches {
                false
            } else {
                if let Some(cur) = st.current_result.as_ref() {
                    if refreshed.price.is_none() {
                        refreshed.price = cur.price.clone();
                    }
                    if refreshed.sell_threshold_ex.is_none() {
                        refreshed.sell_threshold_ex = cur.sell_threshold_ex;
                    }
                    if refreshed.sell_hint.is_none() {
                        refreshed.sell_hint = cur.sell_hint.clone();
                    }
                    if refreshed.sell_strictness.is_none() {
                        refreshed.sell_strictness = cur.sell_strictness.clone();
                    }
                    if refreshed.base_craft_hint.is_none() {
                        refreshed.base_craft_hint = cur.base_craft_hint.clone();
                    }
                }
                let rc = Rc::new(refreshed);
                let h_idx = st.history_index;
                if let Some(slot_h) = st.history.get_mut(h_idx)
                    && slot_h.candidate_raw == rc.candidate_raw
                {
                    *slot_h = Rc::clone(&rc);
                }
                st.current_result = Some(rc);
                if let Some(msg) = status {
                    st.status_override = Some((msg, false));
                }
                Self::clear_tab_panels(st);
                true
            }
        };
        if updated {
            self.render_selected();
            self.reset_hide_timer();
        }
    }

    fn reset_hide_timer(&self) {
        let Ok(mut st) = self.state.try_borrow_mut() else {
            return;
        };
        if let Some(id) = st.hide_timer.take() {
            id.remove();
        }
        if st.hovered
            || st.pinned
            || st.dragging
            || st.resizing
            || st.tips.is_any_hovered()
            || !st.win.is_visible()
        {
            return;
        }
        let ms = st.auto_hide_ms;
        let ui_c = self.clone();
        let id = glib::timeout_add_local_once(
            std::time::Duration::from_millis(ms as u64),
            move || {
                let to_hide = {
                    let Ok(mut st2) = ui_c.state.try_borrow_mut() else {
                        return;
                    };
                    st2.hide_timer = None;
                    if !st2.hovered
                        && !st2.pinned
                        && !st2.dragging
                        && !st2.resizing
                        && !st2.tips.is_any_hovered()
                    {
                        st2.hovered = false;
                        let collapsed = Self::collapse_all_drawers_in_state(&mut st2);
                        Self::clear_tab_panels(&mut st2);
                        Self::evict_craft_heavy_payloads(&mut st2, true);
                        st2.chrome_rendered = false;
                        Some((st2.win.clone(), st2.tips.clone(), collapsed))
                    } else {
                        None
                    }
                };
                if let Some((win, tips, collapsed)) = to_hide {
                    if collapsed {
                        ui_c.refresh_window_width_only();
                    }
                    tips.hide_all();
                    if gtk4_layer_shell::is_supported() && win.is_layer_window() {
                        win.set_keyboard_mode(KeyboardMode::None);
                    }
                    win.set_visible(false);
                    crate::trim_process_heap();
                }
            },
        );
        st.hide_timer = Some(id);
    }

    pub fn show_result(&self, res: ComparisonResult, price_gen: Option<u64>) {
        let active_ctx = focus_watch::current_focus();
        let win = {
            let mut st = self.state.borrow_mut();
            let st = &mut *st;
            if let Some(id) = st.focus_hide_timer.take() {
                id.remove();
            }
            if !st.win.is_visible() {
                st.hovered = false;
            }
            let keep_existing_owner = st.win.is_visible()
                && st.owner_focus.is_some()
                && (active_ctx.as_ref().is_some_and(|c| c.is_self_overlay())
                    || (active_ctx.is_none() && st.win.is_active()));
            if !keep_existing_owner {
                st.owner_focus = active_ctx.filter(|c| !c.is_self_overlay());
            }
            st.hidden_by_focus_loss = false;
            let rc = Rc::new(res);
            if let Some(p) = &rc.price
                && p.divine_ex_rate.is_finite()
                && p.divine_ex_rate > 1.0
            {
                st.last_divine_ex_rate = p.divine_ex_rate;
            }
            st.price_queue_state.borrow_mut().upsert_from_result(&rc);
            let item_changed = st
                .current_result
                .as_ref()
                .is_some_and(|prev| prev.candidate_raw != rc.candidate_raw);
            if item_changed {
                st.craft_state.borrow_mut().reset_pool_search();
            }
            let build_changed = rc.reloaded_build
                || st.current_result.as_ref().is_some_and(|prev| {
                    !rc.price_only
                        && !rc.build_file.is_empty()
                        && !prev.build_file.is_empty()
                        && rc.build_file != prev.build_file
                });
            if build_changed {
                st.craft_state.borrow_mut().invalidate_report();
                Self::invalidate_tab_panel(st, 5);
                st.build_doctor_state.borrow_mut().invalidate();
                Self::invalidate_tab_panel(st, 3);
            }
            // Clear stale Baseline A whenever the build reloaded or switched to another build file.
            let clear_vs = st.baseline_a.as_ref().is_some_and(|(a_res, _)| {
                rc.reloaded_build
                    || (!rc.price_only
                        && !rc.build_file.is_empty()
                        && !a_res.build_file.is_empty()
                        && rc.build_file != a_res.build_file)
            });
            if clear_vs {
                Self::clear_baseline_a(st);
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
            if !rc.candidate_raw.is_empty() {
                if let Some(req_gen) = price_gen {
                    record_price_generation(&mut st.price_generations, &rc.candidate_raw, req_gen);
                } else if rc.price.as_ref().is_some_and(|p| p.ok && !p.loading) {
                    record_price_generation(
                        &mut st.price_generations,
                        &rc.candidate_raw,
                        crate::next_price_generation(),
                    );
                }
            }
            // Only keep loading spinners for `rc.candidate_raw` when this Show actually carries
            // an active `loading == true` request; otherwise clear all stale duplicate spinners.
            let keep_loading_raw = rc
                .price
                .as_ref()
                .is_some_and(|p| p.loading)
                .then_some(rc.candidate_raw.as_str());
            let finalized_other = clear_other_history_loading(&mut st.history, keep_loading_raw);
            if !finalized_other.is_empty() {
                let mut qs = st.price_queue_state.borrow_mut();
                for (raw, est) in finalized_other {
                    qs.update_price(&raw, &est);
                }
            }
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
            if let Some(ref gp) = rc.guide_progress {
                let mut g = st.guide_state.borrow_mut();
                if g.active_source.as_deref() == Some(gp.source_url.as_str()) {
                    g.loading = false;
                    g.status = None;
                    g.error = None;
                }
                if g.active_source.is_none() {
                    g.active_source = Some(gp.source_url.clone());
                }
                if g.draft_text.is_empty() {
                    g.draft_text = gp.source_url.clone();
                }
            }
            let tr_opt = st.tablet_relic_for(&rc);
            let has_tr = tr_opt.is_some();
            let is_err_item = !rc.price_only
                && rc.waystone.is_none()
                && !has_tr
                && (!rc.ok || rc.slots.is_empty());
            if let Some(tr) = tr_opt {
                st.maps_state.borrow_mut().last_tablet_relic = Some(tr);
            }
            if !rc.base_stats.is_empty() {
                let mut ms = st.maps_state.borrow_mut();
                if build_changed || !ms.build_ctx.defense.has_stats {
                    let extra = ms.build_ctx.extra_danger_mods.clone();
                    let ctx = BuildRegexContext::from_build_state(
                        &rc.base_stats,
                        rc.character.level.max(0) as u32,
                        rc.archetype_report.as_ref(),
                        &extra,
                    );
                    ms.apply_build_context(ctx);
                }
            }
            // If Maps drawer is open and user just scanned a Tablet/Relic, keep Maps open and
            // refresh its conditional Scanner Card in place! For all other items, close Maps.
            let keep_maps_open = st.maps_state.borrow().open && has_tr;
            // Preserve active tab while pinned so users inspecting Breakdown/Full PoB/Guide/Price/Craft
            // can Ctrl+C multiple items without getting bounced back to Summary.
            if !st.pinned
                || (st.active_tab == ActiveTab::Price
                    && rc.price.is_none()
                    && (rc.waystone.is_some() || has_tr || is_err_item))
                || (st.active_tab == ActiveTab::Guide
                    && (rc.price_only || rc.waystone.is_some() || has_tr || is_err_item))
                || (st.active_tab == ActiveTab::Craft
                    && (rc.price_only
                        || rc.waystone.is_some()
                        || has_tr
                        || (is_err_item && !error_has_craft_tab(&rc))))
            {
                st.active_tab = if rc.price_only {
                    ActiveTab::Price
                } else {
                    ActiveTab::Summary
                };
            }
            let collapsed = if keep_maps_open {
                false
            } else if is_err_item {
                Self::collapse_all_drawers_in_state(st)
            } else {
                Self::collapse_non_active_drawers_in_state(st)
            };
            let doctor_req = if build_changed
                && !keep_maps_open
                && st.active_tab == ActiveTab::Guide
                && st.build_doctor_state.borrow().expanded
            {
                st.build_doctor_state
                    .borrow_mut()
                    .begin_request_if_needed()
                    .map(|g| (st.action_tx.clone(), g))
            } else {
                None
            };
            let on_craft = !keep_maps_open && st.active_tab == ActiveTab::Craft;
            st.current_result = Some(rc);
            prune_price_generations(&mut st.price_generations, &st.history, &st.current_result);
            (st.win.clone(), collapsed, on_craft, doctor_req, keep_maps_open)
        };
        let (win, collapsed, on_craft, doctor_req, keep_maps_open) = win;
        if let Some((tx, generation)) = doctor_req {
            let _ = tx.send(UiAction::RequestBuildDoctor { generation });
        }
        // NEVER request craft report on regular Ctrl+C unless ActiveTab::Craft is already open!
        if on_craft {
            self.ensure_craft_report_requested();
        }
        if keep_maps_open {
            self.render_maps_drawer_view();
        } else {
            // `render_selected()` calls `tips.hide_all()` once before rebuilding chrome/body.
            self.render_selected();
        }
        if collapsed {
            self.refresh_window_width_only();
        }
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
    /// centered line; endcap filigree scales with the plate height and active UI scale.
    fn set_title_lines(st: &mut UiState, name: &str, base: Option<&str>) {
        st.title_lbl.set_text(name);
        let base = base.map(str::trim).filter(|b| !b.is_empty());
        st.base_lbl.set_visible(base.is_some());
        st.base_lbl.set_text(base.unwrap_or(""));
        let base_px = if base.is_some() {
            st.plate.add_css_class("plate-two-line");
            ENDCAP_PX_TWO_LINE
        } else {
            st.plate.remove_css_class("plate-two-line");
            ENDCAP_PX_ONE_LINE
        };
        let px = scale_px(base_px, st.eff_scale, 22);
        st.endcap_l.set_pixel_size(px);
        st.endcap_r.set_pixel_size(px);
    }

    /// Populates the item properties strip with individually hoverable `.prop-chip` labels
    /// packed into manual tight horizontal rows (no `GtkFlowBox` equal-column gaps or stretched
    /// dotted underlines, and never inflates natural width past 510px!).
    fn set_prop_chips(st: &UiState, parts: &[String]) {
        clear_box(&st.props_box);
        if parts.is_empty() {
            st.props_box.set_visible(false);
            return;
        }
        st.props_box.set_visible(true);
        let mut row = GtkBox::new(Orientation::Horizontal, 5);
        row.set_halign(Align::Start);
        let mut chars = 0usize;
        for (i, part) in parts.iter().enumerate() {
            let txt = if i + 1 < parts.len() {
                format!("{part} ·")
            } else {
                part.clone()
            };
            let len = txt.chars().count();
            if chars > 0 && chars + len > 62 {
                st.props_box.append(&row);
                row = GtkBox::new(Orientation::Horizontal, 5);
                row.set_halign(Align::Start);
                chars = 0;
            }
            chars += len + 2;
            let lbl = Label::new(Some(&txt));
            lbl.add_css_class("item-props");
            lbl.add_css_class("prop-chip");
            lbl.set_xalign(0.0);
            let part_owned = part.clone();
            st.tips
                .attach_dynamic(&lbl, move || Some(explain_prop_chip(&part_owned)));
            row.append(&lbl);
        }
        st.props_box.append(&row);
    }

    fn update_price_tab_sell_class(
        st: &UiState,
        res: &ComparisonResult,
        active_decision: Option<&str>,
    ) {
        let btn = &st.nav_tab_btns[4];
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

    fn set_nav_active_idx(st: &UiState, active_idx: usize) {
        for (i, b) in st.nav_tab_btns.iter().enumerate() {
            if i == active_idx {
                b.add_css_class("active");
            } else {
                b.remove_css_class("active");
            }
        }
    }

    fn set_nav_active_classes(st: &UiState, active_tab: ActiveTab, two_tab_mode: bool) {
        let active_idx = if two_tab_mode {
            if active_tab == ActiveTab::Price { 4 } else { 0 }
        } else {
            tab_index(active_tab)
        };
        Self::set_nav_active_idx(st, active_idx);
    }

    fn set_btn_label_if_changed(btn: &Button, text: &str) {
        if btn.label().as_deref() != Some(text) {
            btn.set_label(text);
        }
    }

    fn configure_nav_two_tab(st: &UiState, first_label: &str, active_tab: ActiveTab) {
        st.nav_row.set_visible(true);
        Self::set_btn_label_if_changed(&st.nav_tab_btns[0], first_label);
        st.nav_tab_btns[0].set_visible(true);
        st.nav_tab_btns[1].set_visible(false);
        st.nav_tab_btns[2].set_visible(false);
        st.nav_tab_btns[3].set_visible(false);
        st.nav_tab_btns[4].set_visible(true);
        st.nav_tab_btns[4].remove_css_class("tab-price-sell");
        st.nav_tab_btns[5].set_visible(false);
        st.nav_spacer.set_visible(false);
        st.nav_equip_btn.set_visible(false);
        Self::set_nav_active_classes(st, active_tab, true);
    }

    fn configure_nav_error(
        st: &UiState,
        has_price: bool,
        has_craft: bool,
        active_tab: ActiveTab,
    ) {
        if !has_price && !has_craft {
            st.nav_row.set_visible(false);
            return;
        }
        st.nav_row.set_visible(true);
        Self::set_btn_label_if_changed(&st.nav_tab_btns[0], "Error");
        st.nav_tab_btns[0].set_visible(true);
        st.nav_tab_btns[1].set_visible(false);
        st.nav_tab_btns[2].set_visible(false);
        st.nav_tab_btns[3].set_visible(false);
        st.nav_tab_btns[4].set_visible(has_price);
        st.nav_tab_btns[4].remove_css_class("tab-price-sell");
        st.nav_tab_btns[5].set_visible(has_craft);
        st.nav_spacer.set_visible(false);
        st.nav_equip_btn.set_visible(false);
        let idx = if has_price && active_tab == ActiveTab::Price {
            4
        } else if has_craft && active_tab == ActiveTab::Craft {
            5
        } else {
            0
        };
        Self::set_nav_active_idx(st, idx);
    }

    fn configure_nav_price_only(st: &UiState, show_nav: bool) {
        st.nav_row.set_visible(show_nav);
        if !show_nav {
            return;
        }
        st.nav_tab_btns[0].set_visible(false);
        st.nav_tab_btns[1].set_visible(false);
        st.nav_tab_btns[2].set_visible(false);
        st.nav_tab_btns[3].set_visible(false);
        st.nav_tab_btns[4].set_visible(true);
        st.nav_tab_btns[4].remove_css_class("tab-price-sell");
        st.nav_tab_btns[5].set_visible(false);
        st.nav_spacer.set_visible(false);
        st.nav_equip_btn.set_visible(false);
        Self::set_nav_active_classes(st, ActiveTab::Price, false);
    }

    #[allow(clippy::too_many_arguments)]
    fn configure_nav_equipment(
        st: &UiState,
        active_tab: ActiveTab,
        guide_tab_label: &str,
        is_sell: bool,
        eq_label: &str,
        eq_sensitive: bool,
        eq_class: Option<&'static str>,
    ) {
        st.nav_row.set_visible(true);
        Self::set_btn_label_if_changed(&st.nav_tab_btns[0], "Summary");
        Self::set_btn_label_if_changed(&st.nav_tab_btns[3], guide_tab_label);
        for b in &st.nav_tab_btns {
            b.set_visible(true);
        }
        if is_sell {
            st.nav_tab_btns[4].add_css_class("tab-price-sell");
        } else {
            st.nav_tab_btns[4].remove_css_class("tab-price-sell");
        }
        Self::set_nav_active_classes(st, active_tab, false);

        st.nav_spacer.set_visible(true);
        st.nav_equip_btn.set_visible(true);
        Self::set_btn_label_if_changed(&st.nav_equip_btn, eq_label);
        st.nav_equip_btn.set_sensitive(eq_sensitive);
        st.nav_equip_btn.remove_css_class("primary");
        st.nav_equip_btn.remove_css_class("done");
        if let Some(cls) = eq_class {
            st.nav_equip_btn.add_css_class(cls);
        }
    }

    fn clear_tab_panels(st: &mut UiState) {
        clear_box(&st.body_box);
        st.tab_panels = [None, None, None, None, None, None];
        st.tab_has_entries = [false; 6];
        st.maps_panel = None;
        st.maps_handles = None;
        st.has_editable_entries = false;
    }

    fn invalidate_tab_panel(st: &mut UiState, idx: usize) {
        if let Some(panel) = st.tab_panels[idx].take() {
            st.body_box.remove(&panel);
        }
        st.tab_has_entries[idx] = false;
    }

    fn mount_tab_panel(st: &mut UiState, idx: usize, panel: GtkBox, has_entries: bool) {
        // Cap cached tab panels to active tab + Summary (idx == 0), freeing hidden heavy tabs immediately!
        for i in 0..st.tab_panels.len() {
            if i == idx {
                continue;
            }
            if i == 0 {
                if let Some(p) = st.tab_panels[i].as_ref() {
                    p.set_visible(false);
                }
            } else if let Some(stale) = st.tab_panels[i].take() {
                st.body_box.remove(&stale);
                st.tab_has_entries[i] = false;
            }
        }
        if let Some(old) = st.tab_panels[idx].take() {
            st.body_box.remove(&old);
        }
        panel.set_visible(true);
        st.body_box.append(&panel);
        st.tab_panels[idx] = Some(panel);
        st.tab_has_entries[idx] = has_entries;
        st.has_editable_entries = has_entries;
    }

    /// Fast-path refresh when ONLY `active_tab` or a non-`price_only` price estimate updated:
    /// updates the persistent tab button `.active` classes and switches to the cached tab panel
    /// in O(1) when already built for the current item, building lazily only on first visit or
    /// after targeted invalidation (e.g. `PriceUpdate`).
    fn render_body_only(&self) {
        let (tips_pre_hide, need_full) = {
            let Ok(st) = self.state.try_borrow() else {
                return;
            };
            if st.maps_state.borrow().open || st.current_result.is_none() {
                return;
            }
            let want_hide_chrome =
                st.active_tab == ActiveTab::Guide && st.build_doctor_state.borrow().expanded;
            let restoring_chrome = !want_hide_chrome && st.item_chrome_hidden;
            (st.tips.clone(), !st.chrome_rendered || restoring_chrome)
        };
        if need_full {
            self.render_selected();
            return;
        }
        tips_pre_hide.hide_all();

        let (
            res,
            idx,
            active_tab,
            compact,
            baseline_a,
            price_draft,
            guide_state,
            craft_state,
            build_doctor_state,
            price_queue_state,
            wallet_state,
            div_rate,
        ) = {
            let st = self.state.borrow();
            let Some(r) = st.current_result.clone() else {
                return;
            };
            let dr = st.effective_divine_rate(&r);
            (
                r,
                st.selected_slot,
                st.active_tab,
                st.compact,
                st.baseline_a.clone(),
                Rc::clone(&st.price_draft),
                Rc::clone(&st.guide_state),
                Rc::clone(&st.craft_state),
                Rc::clone(&st.build_doctor_state),
                Rc::clone(&st.price_queue_state),
                Rc::clone(&st.wallet_state),
                dr,
            )
        };

        let mut st = self.state.borrow_mut();
        let eff_scale = st.eff_scale;
        let scroll_max_h = scaled_scroll_max_height(DEEP_TAB_MAX_H, eff_scale, st.mon_metrics);
        let expanded_scroll_h =
            compute_expanded_scroll_max_height(scroll_max_h, eff_scale, st.mon_metrics);
        let craft_scroll_h = if craft_state.borrow().expanded {
            expanded_scroll_h
        } else {
            scroll_max_h
        };
        let guide_scroll_h = if build_doctor_state.borrow().expanded {
            expanded_scroll_h
        } else {
            scroll_max_h
        };
        let price_scroll_h = if price_queue_state.borrow().expanded {
            expanded_scroll_h
        } else {
            scroll_max_h
        };
        let tips = st.tips.clone();
        let tr_opt = st.tablet_relic_for(&res);

        let panel_idx = if res.price_only {
            4
        } else if res.waystone.is_some() || (tr_opt.is_some() && res.slots.is_empty()) {
            if res.price.is_some() {
                Self::set_nav_active_classes(&st, active_tab, true);
            }
            if res.price.is_some() && active_tab == ActiveTab::Price {
                4
            } else {
                0
            }
        } else if !res.ok || res.slots.is_empty() {
            let has_craft = error_has_craft_tab(&res);
            let p_idx = if res.price.is_some() && active_tab == ActiveTab::Price {
                4
            } else if has_craft && active_tab == ActiveTab::Craft {
                5
            } else {
                0
            };
            if res.price.is_some() || has_craft {
                Self::set_nav_active_idx(&st, p_idx);
            }
            p_idx
        } else {
            Self::set_nav_active_classes(&st, active_tab, false);
            tab_index(active_tab)
        };

        if st.tab_panels[panel_idx].is_some() {
            for i in 0..st.tab_panels.len() {
                if i == panel_idx {
                    if let Some(p) = st.tab_panels[i].as_ref() {
                        p.set_visible(true);
                    }
                } else if i == 0 {
                    if let Some(p) = st.tab_panels[i].as_ref() {
                        p.set_visible(false);
                    }
                } else if let Some(stale) = st.tab_panels[i].take() {
                    st.body_box.remove(&stale);
                    st.tab_has_entries[i] = false;
                }
            }
            st.has_editable_entries = st.tab_has_entries[panel_idx];
        } else {
            let panel = GtkBox::new(Orientation::Vertical, 3);
            let has_entries = if let Some(ws) = &res.waystone {
                if panel_idx == 4 {
                    build_price_body(
                        &panel,
                        &res,
                        self.clone(),
                        Rc::clone(&price_draft),
                        Rc::clone(&price_queue_state),
                        true,
                        false,
                        &tips,
                        eff_scale,
                        price_scroll_h,
                    )
                } else {
                    build_waystone_body(&panel, ws, compact, &tips, scroll_max_h);
                    false
                }
            } else if let Some(ref tr) = tr_opt
                && res.slots.is_empty()
            {
                if panel_idx == 4 {
                    build_price_body(
                        &panel,
                        &res,
                        self.clone(),
                        Rc::clone(&price_draft),
                        Rc::clone(&price_queue_state),
                        true,
                        false,
                        &tips,
                        eff_scale,
                        price_scroll_h,
                    )
                } else {
                    build_tablet_relic_body(&panel, tr, div_rate, compact, &tips);
                    false
                }
            } else if res.price_only {
                build_price_body(
                    &panel,
                    &res,
                    self.clone(),
                    Rc::clone(&price_draft),
                    Rc::clone(&price_queue_state),
                    false,
                    compact,
                    &tips,
                    eff_scale,
                    price_scroll_h,
                )
            } else if !res.ok || res.slots.is_empty() {
                if panel_idx == 4 {
                    build_price_body(
                        &panel,
                        &res,
                        self.clone(),
                        Rc::clone(&price_draft),
                        Rc::clone(&price_queue_state),
                        true,
                        false,
                        &tips,
                        eff_scale,
                        price_scroll_h,
                    )
                } else if panel_idx == 5 {
                    build_craft_body(
                        &panel,
                        &res,
                        "",
                        self.clone(),
                        Rc::clone(&craft_state),
                        Rc::clone(&wallet_state),
                        div_rate,
                        &tips,
                        craft_scroll_h,
                    )
                } else {
                    if let Some(hint) = res
                        .base_craft_hint
                        .as_ref()
                        .filter(|h| should_show_base_craft_hint(h))
                    {
                        build_base_hint_strip(&panel, hint, &tips);
                    }
                    if let Some(demand) = res
                        .item_demand
                        .as_ref()
                        .filter(|d| should_show_meta_demand(d))
                    {
                        build_meta_demand_strip(&panel, demand, "unusable", &tips);
                    }
                    false
                }
            } else {
                let clamped_idx = idx.min(res.slots.len() - 1);
                let raw_eval = &res.slots[clamped_idx];
                let effective_eval: Cow<'_, SlotEvaluation> =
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
                                slots_compatible(&pinned_a.slot, &raw_eval.slot)
                                    .then_some(pinned_a)
                            });
                        if let Some(eval_a) = matched_a {
                            let a_name = item_display_name(a_res);
                            Cow::Owned(diff_eval_vs_baseline(raw_eval, eval_a, &a_name))
                        } else {
                            Cow::Borrowed(raw_eval)
                        }
                    } else {
                        Cow::Borrowed(raw_eval)
                    };
                let eval = effective_eval.as_ref();
                let raw_sell_decision = sell_decision_of(raw_eval);

                match active_tab {
                    ActiveTab::Summary => {
                        build_summary_body(
                            &panel,
                            eval,
                            res.item_demand.as_ref(),
                            res.base_craft_hint.as_ref(),
                            tr_opt.as_ref(),
                            raw_sell_decision,
                            res.price.as_ref(),
                            res.sell_threshold_ex.unwrap_or(30.0),
                            res.sell_hint.as_deref(),
                            compact,
                            self.clone(),
                            &tips,
                            eff_scale,
                        );
                        false
                    }
                    ActiveTab::Breakdown => {
                        build_breakdown_body(&panel, &res, eval, self.clone(), &tips, scroll_max_h);
                        false
                    }
                    ActiveTab::FullPob => {
                        build_full_pob_body(&panel, eval, &tips, scroll_max_h);
                        false
                    }
                    ActiveTab::Guide => build_guide_body(
                        &panel,
                        &res,
                        eval,
                        self.clone(),
                        Rc::clone(&guide_state),
                        Rc::clone(&build_doctor_state),
                        &tips,
                        guide_scroll_h,
                    ),
                    ActiveTab::Price => build_price_body(
                        &panel,
                        &res,
                        self.clone(),
                        Rc::clone(&price_draft),
                        Rc::clone(&price_queue_state),
                        true,
                        false,
                        &tips,
                        eff_scale,
                        price_scroll_h,
                    ),
                    ActiveTab::Craft => build_craft_body(
                        &panel,
                        &res,
                        &raw_eval.slot,
                        self.clone(),
                        Rc::clone(&craft_state),
                        Rc::clone(&wallet_state),
                        div_rate,
                        &tips,
                        craft_scroll_h,
                    ),
                }
            };
            Self::mount_tab_panel(&mut st, panel_idx, panel, has_entries);
        }

        if active_tab == ActiveTab::Guide && build_doctor_state.borrow().expanded {
            Self::sync_drawer_item_chrome(&mut st, true);
        }

        let (win, hovered, has_entries) = (st.win.clone(), st.hovered, st.has_editable_entries);
        drop(st);
        Self::apply_layer_keyboard_mode(&win, hovered, has_entries);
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
        st.price_pill_btn.remove_css_class("price-offline");
        st.price_pill_btn.remove_css_class("price-miss");
        st.price_pill_warn.set_visible(false);

        let sell_thresh = res.sell_threshold_ex.unwrap_or(30.0);
        let is_sell = is_sell_callout_threshold(res.price_only, active_decision, p, sell_thresh);
        let offline_est = is_offline_estimate(p);
        let pill_txt = format_price_pill_text(p, is_sell);

        if p.loading {
            st.price_pill_btn.add_css_class("price-loading");
            if offline_est {
                st.price_pill_btn.add_css_class("price-offline");
            }
            if p.ok && p.fair_ex.is_finite() && p.fair_ex > 0.0 {
                set_currency_orb(&st.price_pill_icon, p.fair_ex, p.divine_ex_rate);
            } else {
                set_icon(&st.price_pill_icon, ICON_PRICE);
            }
            st.price_pill_lbl.set_text(&pill_txt);
            return;
        }

        if p.ok {
            let has_warn = p
                .fixer_warning
                .as_deref()
                .is_some_and(|w| !w.trim().is_empty());
            st.price_pill_warn.set_visible(has_warn);
            set_currency_orb(&st.price_pill_icon, p.fair_ex, p.divine_ex_rate);

            if offline_est {
                st.price_pill_btn.add_css_class("price-offline");
            }
            if is_sell {
                st.price_pill_btn.add_css_class("price-sell");
            }
            st.price_pill_lbl.set_text(&pill_txt);
        } else {
            st.price_pill_btn.add_css_class("price-miss");
            set_icon(&st.price_pill_icon, ICON_PRICE);
            st.price_pill_lbl.set_text(&pill_txt);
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
        // Hide any open tooltip stack BEFORE acquiring `self.state.borrow_mut()` so unmapping
        // child widgets / hover callbacks can never re-entrantly panic on RefCell::borrow_mut().
        let (tips_pre_hide, maps_open) = {
            let Ok(st) = self.state.try_borrow() else {
                return;
            };
            if st.maps_state.borrow().open {
                (None, true)
            } else if st.current_result.is_none() {
                return;
            } else {
                (Some(st.tips.clone()), false)
            }
        };
        if maps_open {
            self.render_maps_drawer_view();
            return;
        }
        if let Some(tips) = tips_pre_hide {
            tips.hide_all();
        }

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
            guide_state,
            craft_state,
            build_doctor_state,
            price_queue_state,
            wallet_state,
            div_rate,
        ) = {
            let st = self.state.borrow();
            let Some(r) = st.current_result.clone() else {
                return;
            };
            let dr = st.effective_divine_rate(&r);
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
                Rc::clone(&st.guide_state),
                Rc::clone(&st.craft_state),
                Rc::clone(&st.build_doctor_state),
                Rc::clone(&st.price_queue_state),
                Rc::clone(&st.wallet_state),
                dr,
            )
        };

        let mut st = self.state.borrow_mut();

        // Restore item chrome whenever leaving Maps / Build Doctor drawer view
        st.item_chrome_hidden = false;
        st.title_row.set_visible(true);
        st.divider_widget.set_visible(true);
        st.kpi_box.set_visible(true);
        Self::clear_maps_panel(&mut st);

        // Sync button reflects live syncing state (icon-only; never clobber in-flight indicator)
        if syncing {
            st.sync_btn.add_css_class("active");
            st.sync_btn.set_sensitive(false);
        } else {
            st.sync_btn.remove_css_class("active");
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

        let eff_scale = st.eff_scale;
        let scroll_max_h = scaled_scroll_max_height(DEEP_TAB_MAX_H, eff_scale, st.mon_metrics);
        let expanded_scroll_h =
            compute_expanded_scroll_max_height(scroll_max_h, eff_scale, st.mon_metrics);
        let craft_scroll_h = if craft_state.borrow().expanded {
            expanded_scroll_h
        } else {
            scroll_max_h
        };
        let guide_scroll_h = if build_doctor_state.borrow().expanded {
            expanded_scroll_h
        } else {
            scroll_max_h
        };
        let price_scroll_h = if price_queue_state.borrow().expanded {
            expanded_scroll_h
        } else {
            scroll_max_h
        };
        let tips = st.tips.clone();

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

            let ws_props = vec![
                format!("Area Lv {}", ws.area_level),
                format!("Rarity +{}%", ws.item_rarity_pct),
                format!("Pack +{}%", ws.pack_size_pct),
                format!("Drop +{}%", ws.waystone_drop_pct),
            ];
            Self::set_prop_chips(&st, &ws_props);

            st.sub_lbl.remove_css_class("vs-diff");
            st.sub_lbl.set_visible(true);
            st.sub_lbl
                .set_text(&format!("Waystone Risk Scan · {} mods", ws.mods.len()));

            clear_flow_box(&st.slot_tabs_box);
            st.slot_tabs_wrap.set_visible(false);
            clear_box(&st.blockers_box);
            st.blockers_box.set_visible(false);
            if res.price.is_some() {
                Self::configure_nav_two_tab(&st, "Waystone", active_tab);
            } else {
                st.nav_row.set_visible(false);
            }

            clear_box(&st.kpi_box);
            build_waystone_kpis(&st.kpi_box, ws, &tips);

            Self::clear_tab_panels(&mut st);
            let panel = GtkBox::new(Orientation::Vertical, 3);
            let (pidx, has_entries) = if res.price.is_some() && active_tab == ActiveTab::Price {
                (
                    4,
                    build_price_body(
                        &panel,
                        &res,
                        self.clone(),
                        Rc::clone(&price_draft),
                        Rc::clone(&price_queue_state),
                        true,
                        false,
                        &tips,
                        eff_scale,
                        price_scroll_h,
                    ),
                )
            } else {
                build_waystone_body(&panel, ws, compact, &tips, scroll_max_h);
                (0, false)
            };
            Self::mount_tab_panel(&mut st, pidx, panel, has_entries);

            Self::render_footer(&mut st, &res, status_override);
            st.chrome_rendered = true;
            let (win, hovered, has_entries) =
                (st.win.clone(), st.hovered, st.has_editable_entries);
            drop(st);
            Self::apply_layer_keyboard_mode(&win, hovered, has_entries);
            return;
        }

        // ── Instant Precursor Tablet / Sekhema Relic Scanner Card ──
        let tr_opt = st.tablet_relic_for(&res);
        if let Some(ref tr) = tr_opt
            && res.slots.is_empty()
        {
            let tr_dec = match tr.tier.as_str() {
                "S" => "massive",
                "A" => "good",
                "B" => "analyze",
                _ => "bad",
            };
            Self::set_decision_class(&mut st, Some(tr_dec));
            st.badge_lbl.set_text(&format!("{}-TIER · {}", tr.tier, tr.verdict));
            st.hint_lbl.set_text(&format!("score {}/100", tr.juice_score));
            st.slot_lbl.set_visible(true);
            st.slot_lbl.set_text(match tr.kind {
                TabletRelicKind::PrecursorTablet => "PRECURSOR TABLET",
                TabletRelicKind::SekhemaRelic => "SEKHEMA RELIC",
            });
            st.vs_btn.set_visible(baseline_a.is_some());

            let (disp_name, disp_base) = item_title_lines(&res);
            let title = if !disp_name.trim().is_empty() {
                disp_name
            } else {
                tr.name.clone()
            };
            Self::set_title_lines(&mut st, &title, disp_base.as_deref());
            Self::set_rarity_class(&mut st, &tr.rarity, Some("waystone"));
            Self::update_price_pill(&mut st, &res, None);

            let mut tr_props = Vec::new();
            match tr.kind {
                TabletRelicKind::PrecursorTablet => {
                    tr_props.push(tr.mechanic.label().to_string());
                    if let Some(m) = tr.maps_in_range {
                        tr_props.push(format!("{m} maps in range"));
                    }
                }
                TabletRelicKind::SekhemaRelic => {
                    if let Some(shape) = tr.relic_shape {
                        tr_props.push(format!("Footprint {}", shape.footprint()));
                    }
                }
            }
            if let Some(ilv) = tr.item_level {
                tr_props.push(format!("iLv {ilv}"));
            }
            if tr.corrupted {
                tr_props.push("Corrupted".to_string());
            }
            Self::set_prop_chips(&st, &tr_props);

            st.sub_lbl.remove_css_class("vs-diff");
            st.sub_lbl.set_visible(true);
            st.sub_lbl.set_text(&tr.plain_summary);

            clear_flow_box(&st.slot_tabs_box);
            st.slot_tabs_wrap.set_visible(false);
            clear_box(&st.blockers_box);
            st.blockers_box.set_visible(false);
            if res.price.is_some() {
                Self::configure_nav_two_tab(&st, "Scanner", active_tab);
            } else {
                st.nav_row.set_visible(false);
            }

            clear_box(&st.kpi_box);
            build_tablet_relic_kpis(&st.kpi_box, tr, div_rate, &tips);

            Self::clear_tab_panels(&mut st);
            let panel = GtkBox::new(Orientation::Vertical, 3);
            let (pidx, has_entries) = if res.price.is_some() && active_tab == ActiveTab::Price {
                (
                    4,
                    build_price_body(
                        &panel,
                        &res,
                        self.clone(),
                        Rc::clone(&price_draft),
                        Rc::clone(&price_queue_state),
                        true,
                        false,
                        &tips,
                        eff_scale,
                        price_scroll_h,
                    ),
                )
            } else {
                build_tablet_relic_body(&panel, tr, div_rate, compact, &tips);
                (0, false)
            };
            Self::mount_tab_panel(&mut st, pidx, panel, has_entries);

            Self::render_footer(&mut st, &res, status_override);
            st.chrome_rendered = true;
            let (win, hovered, has_entries) =
                (st.win.clone(), st.hovered, st.has_editable_entries);
            drop(st);
            Self::apply_layer_keyboard_mode(&win, hovered, has_entries);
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
            Self::set_prop_chips(&st, &prop_parts);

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

            clear_flow_box(&st.slot_tabs_box);
            st.slot_tabs_wrap.set_visible(false);
            clear_box(&st.blockers_box);
            st.blockers_box.set_visible(false);

            clear_box(&st.kpi_box);
            if let Some(p) = &res.price {
                build_price_kpis(&st.kpi_box, p, &tips, eff_scale);
            }

            // Hide PoB-only tabs (Breakdown, Full PoB, Guide) & Equip button cleanly
            let show_nav = res.price.as_ref().is_some_and(|p| {
                !p.histogram.is_empty() || !p.comps.is_empty() || !p.active_filters.is_empty()
            });
            Self::configure_nav_price_only(&st, show_nav);

            Self::clear_tab_panels(&mut st);
            let panel = GtkBox::new(Orientation::Vertical, 3);
            let has_entries = build_price_body(
                &panel,
                &res,
                self.clone(),
                Rc::clone(&price_draft),
                Rc::clone(&price_queue_state),
                false,
                compact,
                &tips,
                eff_scale,
                price_scroll_h,
            );
            Self::mount_tab_panel(&mut st, 4, panel, has_entries);

            Self::render_footer(&mut st, &res, status_override);
            st.chrome_rendered = true;
            let (win, hovered, has_entries) =
                (st.win.clone(), st.hovered, st.has_editable_entries);
            drop(st);
            Self::apply_layer_keyboard_mode(&win, hovered, has_entries);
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
            Self::set_prop_chips(&st, &[]);
            st.sub_lbl.remove_css_class("vs-diff");
            st.sub_lbl.set_visible(true);
            st.sub_lbl
                .set_text(res.error.as_deref().unwrap_or("Unknown error"));
            clear_box(&st.kpi_box);
            let has_craft = error_has_craft_tab(&res);
            Self::configure_nav_error(&st, res.price.is_some(), has_craft, active_tab);
            clear_box(&st.blockers_box);
            st.blockers_box.set_visible(false);
            clear_flow_box(&st.slot_tabs_box);
            st.slot_tabs_wrap.set_visible(false);
            Self::clear_tab_panels(&mut st);
            let panel = GtkBox::new(Orientation::Vertical, 3);
            let (pidx, has_entries) = if res.price.is_some() && active_tab == ActiveTab::Price {
                (
                    4,
                    build_price_body(
                        &panel,
                        &res,
                        self.clone(),
                        Rc::clone(&price_draft),
                        Rc::clone(&price_queue_state),
                        true,
                        false,
                        &tips,
                        eff_scale,
                        price_scroll_h,
                    ),
                )
            } else if has_craft && active_tab == ActiveTab::Craft {
                (
                    5,
                    build_craft_body(
                        &panel,
                        &res,
                        "",
                        self.clone(),
                        Rc::clone(&craft_state),
                        Rc::clone(&wallet_state),
                        div_rate,
                        &tips,
                        craft_scroll_h,
                    ),
                )
            } else {
                if let Some(hint) = res
                    .base_craft_hint
                    .as_ref()
                    .filter(|h| should_show_base_craft_hint(h))
                {
                    build_base_hint_strip(&panel, hint, &tips);
                }
                if let Some(demand) = res
                    .item_demand
                    .as_ref()
                    .filter(|d| should_show_meta_demand(d))
                {
                    build_meta_demand_strip(&panel, demand, "unusable", &tips);
                }
                (0, false)
            };
            Self::mount_tab_panel(&mut st, pidx, panel, has_entries);
            Self::render_footer(&mut st, &res, status_override);
            st.chrome_rendered = true;
            let (win, hovered, has_entries) =
                (st.win.clone(), st.hovered, st.has_editable_entries);
            drop(st);
            Self::apply_layer_keyboard_mode(&win, hovered, has_entries);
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
        // Drop duplicate slot badge from verdict-band on equipment cards (Equip <Slot> right below states the slot)
        let hide_doctor_chrome =
            active_tab == ActiveTab::Guide && build_doctor_state.borrow().expanded;
        st.slot_lbl.set_visible(false);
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
        Self::set_prop_chips(&st, &prop_parts);

        let eq_disp = || {
            if eval.simulated_socket {
                return "simulated for 1 Jewel socket (none allocated on tree yet)".to_string();
            }
            match (eval.unequips_offhand.as_deref(), eval.equipped_name.as_str()) {
                (Some(off), "" | "(empty)") => format!("replaces {off} (offhand)"),
                (Some(off), eq) => format!("replaces {eq} + {off}"),
                (None, "" | "(empty)") => "replaces nothing — empty slot".to_string(),
                (None, eq) => format!("replaces {eq}"),
            }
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
        clear_flow_box(&st.slot_tabs_box);
        if res.slots.len() > 1 {
            if res.slots.len() <= 4 {
                st.slot_tabs_wrap
                    .set_policy(PolicyType::External, PolicyType::Never);
                st.slot_tabs_box.set_halign(Align::Start);
            } else {
                st.slot_tabs_wrap
                    .set_policy(PolicyType::External, PolicyType::Automatic);
                st.slot_tabs_wrap
                    .set_max_content_height(scale_px(84, eff_scale, 64));
                st.slot_tabs_box.set_halign(Align::Fill);
            }
            st.slot_tabs_wrap.set_min_content_height(0);
            st.slot_tabs_wrap.set_visible(true);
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
                btn.set_valign(Align::Center);
                if i == clamped_idx {
                    btn.add_css_class("active");
                }
                tips.attach(
                    &btn,
                    RichTooltip::new(
                        format!("Compare In {}", s.slot),
                        "control",
                        format!("Click to simulate equipping this item in **{}** instead (★ marks the highest-scoring slot).", s.slot),
                    ),
                );
                let ui_c = self.clone();
                btn.connect_clicked(move |_| {
                    let on_craft = {
                        let mut st = ui_c.state.borrow_mut();
                        st.selected_slot = i;
                        st.active_tab == ActiveTab::Craft
                    };
                    if on_craft {
                        ui_c.ensure_craft_report_requested();
                    }
                    ui_c.render_selected();
                    ui_c.reset_hide_timer();
                });
                st.slot_tabs_box.insert(&btn, -1);
                if let Some(fc) = btn.parent() {
                    fc.set_focusable(false);
                    fc.set_valign(Align::Start);
                }
            }
        } else {
            st.slot_tabs_wrap.set_visible(false);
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
                l.set_max_width_chars(54);
                l.add_css_class("blocker");
                if hard {
                    l.add_css_class("hard");
                }
                tips.attach(
                    &l,
                    RichTooltip::new(
                        if hard { "Hard Requirement Blocker" } else { "Build Warning" },
                        "defense",
                        if hard {
                            "Your character CANNOT equip or use this item right now because a mandatory requirement (Level, Attributes, Weapon Type, or Spirit) is broken."
                        } else {
                            "This swap introduces a meaningful defensive or resource warning (such as uncapping a resistance or draining Spirit/Mana)."
                        },
                    )
                    .section("Details", &txt)
                    .keywords(&["attributes", "resistance_cap", "spirit"]),
                );
                st.blockers_box.append(&l);
            }
        }

        // ── 5. KPI strip ──
        clear_box(&st.kpi_box);
        build_hero_kpis(&st.kpi_box, eval, &tips);

        // ── 6. Tabs + Equip (in-place update on persistent buttons) ──
        let sell_thresh = res.sell_threshold_ex.unwrap_or(30.0);
        let is_sell = res.price.as_ref().is_some_and(|p| {
            is_sell_callout_threshold(false, raw_sell_decision, p, sell_thresh)
        });
        let guide_has_error = guide_state.borrow().error.is_some();
        let guide_tab_label = if guide_has_error {
            "Guide !"
        } else if res.guide_progress.is_some() {
            "Guide ★"
        } else if res
            .archetype_report
            .as_ref()
            .is_some_and(|r| r.primary.is_some())
        {
            "Build"
        } else {
            "Guide"
        };
        let is_equipped_here =
            !eval.simulated_socket && equipped_slot.as_deref() == Some(eval.slot.as_str());
        let eq_label = if eval.simulated_socket {
            "No Socket Yet".to_string()
        } else if equipping {
            "Equipping…".to_string()
        } else if is_equipped_here {
            "✓ Equipped".to_string()
        } else {
            format!("Equip {}", eval.slot)
        };
        let eq_sensitive = !eval.simulated_socket && !equipping && !is_equipped_here;
        let eq_class = if eval.simulated_socket {
            None
        } else if is_equipped_here {
            Some("done")
        } else if raw_decision == "good" {
            Some("primary")
        } else {
            None
        };
        Self::configure_nav_equipment(
            &st,
            active_tab,
            guide_tab_label,
            is_sell,
            &eq_label,
            eq_sensitive,
            eq_class,
        );

        // ── 7. Body ──
        Self::clear_tab_panels(&mut st);
        let panel = GtkBox::new(Orientation::Vertical, 3);
        let has_entries = match active_tab {
            ActiveTab::Summary => {
                build_summary_body(
                    &panel,
                    eval,
                    res.item_demand.as_ref(),
                    res.base_craft_hint.as_ref(),
                    tr_opt.as_ref(),
                    raw_sell_decision,
                    res.price.as_ref(),
                    res.sell_threshold_ex.unwrap_or(30.0),
                    res.sell_hint.as_deref(),
                    compact,
                    self.clone(),
                    &tips,
                    eff_scale,
                );
                false
            }
            ActiveTab::Breakdown => {
                build_breakdown_body(&panel, &res, eval, self.clone(), &tips, scroll_max_h);
                false
            }
            ActiveTab::FullPob => {
                build_full_pob_body(&panel, eval, &tips, scroll_max_h);
                false
            }
            ActiveTab::Guide => build_guide_body(
                &panel,
                &res,
                eval,
                self.clone(),
                Rc::clone(&guide_state),
                Rc::clone(&build_doctor_state),
                &tips,
                guide_scroll_h,
            ),
            ActiveTab::Price => build_price_body(
                &panel,
                &res,
                self.clone(),
                Rc::clone(&price_draft),
                Rc::clone(&price_queue_state),
                true,
                false,
                &tips,
                eff_scale,
                price_scroll_h,
            ),
            ActiveTab::Craft => build_craft_body(
                &panel,
                &res,
                &raw_eval.slot,
                self.clone(),
                Rc::clone(&craft_state),
                Rc::clone(&wallet_state),
                div_rate,
                &tips,
                craft_scroll_h,
            ),
        };
        Self::mount_tab_panel(&mut st, tab_index(active_tab), panel, has_entries);
        if hide_doctor_chrome {
            Self::sync_drawer_item_chrome(&mut st, true);
        }

        // ── 8. Footer: preserve live action status or show build context + timing ──
        Self::render_footer(&mut st, &res, status_override);
        st.chrome_rendered = true;
        let (win, hovered, has_entries) = (st.win.clone(), st.hovered, st.has_editable_entries);
        drop(st);
        Self::apply_layer_keyboard_mode(&win, hovered, has_entries);
    }
}

fn should_use_on_demand_keyboard(
    is_visible: bool,
    hovered: bool,
    has_editable_entries: bool,
) -> bool {
    is_visible && hovered && has_editable_entries
}

fn record_price_generation(gens: &mut HashMap<String, u64>, candidate_raw: &str, generation: u64) {
    if candidate_raw.is_empty() || generation == 0 {
        return;
    }
    let entry = gens.entry(candidate_raw.to_string()).or_insert(0);
    if generation > *entry {
        *entry = generation;
    }
}

fn should_accept_price_event(
    gens: &HashMap<String, u64>,
    candidate_raw: &str,
    generation: u64,
) -> bool {
    if generation == 0 {
        return true;
    }
    gens.get(candidate_raw)
        .is_none_or(|&latest| generation >= latest)
}

fn prune_price_generations(
    gens: &mut HashMap<String, u64>,
    history: &VecDeque<Rc<ComparisonResult>>,
    current_result: &Option<Rc<ComparisonResult>>,
) {
    if gens.len() <= HISTORY_CAP * 4 {
        return;
    }
    gens.retain(|raw, _| {
        history.iter().any(|h| h.candidate_raw == *raw)
            || current_result
                .as_ref()
                .is_some_and(|c| c.candidate_raw == *raw)
    });
}

fn guide_progress_differs(old: Option<&GuideProgress>, new: Option<&GuideProgress>) -> bool {
    match (old, new) {
        (None, None) => false,
        (Some(_), None) | (None, Some(_)) => true,
        (Some(a), Some(b)) => {
            a.source_url != b.source_url
                || a.guide_title != b.guide_title
                || a.active_stage_index != b.active_stage_index
                || a.active_stage_name != b.active_stage_name
        }
    }
}

/// Applies a guide update or guide removal (`gp = None`) consistently across `history` and
/// `current_result`, clearing stale `slot.guide_match` entries whenever the guide is removed
/// or switches to a different guide/stage.
/// Returns `true` if `current_result` was modified.
fn apply_guide_update_to_history(
    history: &mut VecDeque<Rc<ComparisonResult>>,
    history_index: usize,
    current_result: &mut Option<Rc<ComparisonResult>>,
    gp: Option<GuideProgress>,
    slot_matches: &[(String, Option<GuideItemMatch>)],
    candidate_raw: &str,
) -> bool {
    let apply_one = |rc: &mut Rc<ComparisonResult>| -> bool {
        let matches_candidate = !candidate_raw.is_empty() && rc.candidate_raw == candidate_raw;
        let differs = guide_progress_differs(rc.guide_progress.as_ref(), gp.as_ref());
        let progress_changed = rc.guide_progress != gp;
        let has_stale_slot_matches =
            (gp.is_none() || differs) && rc.slots.iter().any(|s| s.guide_match.is_some());
        if !progress_changed && !has_stale_slot_matches && !matches_candidate {
            return false;
        }
        let m = Rc::make_mut(rc);
        m.guide_progress = gp.clone();
        if gp.is_none() {
            for slot_eval in &mut m.slots {
                slot_eval.guide_match = None;
            }
        } else if matches_candidate {
            for (slot_name, gm) in slot_matches {
                if let Some(slot_eval) = m.slots.iter_mut().find(|s| s.slot == *slot_name) {
                    slot_eval.guide_match = gm.clone();
                }
            }
        } else if differs {
            for slot_eval in &mut m.slots {
                slot_eval.guide_match = None;
            }
        }
        true
    };

    let mut hist_cur_changed = false;
    for (i, hist_rc) in history.iter_mut().enumerate() {
        let changed = apply_one(hist_rc);
        if i == history_index && changed {
            hist_cur_changed = true;
        }
    }

    if let Some(cur_rc) = current_result.as_mut() {
        if let Some(h_rc) = history.get(history_index)
            && h_rc.candidate_raw == cur_rc.candidate_raw
        {
            *cur_rc = Rc::clone(h_rc);
            return hist_cur_changed;
        }
        return apply_one(cur_rc);
    }
    false
}

/// Applies a fresh `BuildArchetypeReport` across `history` and `current_result` only when it
/// actually changed, re-sharing `Rc::clone(h_rc)` with `current_result` to avoid double-cloning.
/// Returns `(changed, primary_toggled)` for the active result.
fn apply_archetype_update_to_history(
    history: &mut VecDeque<Rc<ComparisonResult>>,
    history_index: usize,
    current_result: &mut Option<Rc<ComparisonResult>>,
    archetype_report: Option<crate::pob::archetypes::BuildArchetypeReport>,
) -> (bool, bool) {
    let Some(ar) = archetype_report else {
        return (false, false);
    };
    let new_has_primary = ar.primary.is_some();
    let apply_one = |rc: &mut Rc<ComparisonResult>| -> (bool, bool) {
        if rc.archetype_report.as_ref() == Some(&ar) {
            return (false, false);
        }
        let old_has_primary = rc
            .archetype_report
            .as_ref()
            .is_some_and(|r| r.primary.is_some());
        Rc::make_mut(rc).archetype_report = Some(ar.clone());
        (true, old_has_primary != new_has_primary)
    };

    let mut hist_cur_changed = false;
    let mut hist_cur_toggled = false;
    for (i, hist_rc) in history.iter_mut().enumerate() {
        let (changed, toggled) = apply_one(hist_rc);
        if i == history_index {
            hist_cur_changed = changed;
            hist_cur_toggled = toggled;
        }
    }

    if let Some(cur_rc) = current_result.as_mut() {
        if let Some(h_rc) = history.get(history_index)
            && h_rc.candidate_raw == cur_rc.candidate_raw
        {
            *cur_rc = Rc::clone(h_rc);
            return (hist_cur_changed, hist_cur_toggled);
        }
        return apply_one(cur_rc);
    }
    (false, false)
}

/// Compares the UI-visible fields of two `WalletState` values (ignoring `updated_epoch`).
fn wallet_states_equal(a: &WalletState, b: &WalletState) -> bool {
    let budget_eq = match (a.budget_ex, b.budget_ex) {
        (None, None) => true,
        (Some(x), Some(y)) => {
            (x.is_nan() && y.is_nan())
                || (x.is_finite() && y.is_finite() && (x - y).abs() < 1e-6)
        }
        _ => false,
    };
    a.league == b.league
        && a.mode == b.mode
        && a.valuation == b.valuation
        && budget_eq
        && a.owned == b.owned
}

/// Reconciles an incoming worker `WalletState` reply against optimistic local UI edits.
/// Returns `(applied_final, ui_changed)`:
/// - `applied_final` is `true` only once all pending optimistic edits have settled (`pending_ops == 0`),
///   preventing rapid multi-clicks from flickering back to stale intermediate counts.
/// - `ui_changed` is `true` only when the visible wallet fields actually changed compared to what
///   was already rendered optimistically, avoiding redundant panel rebuilds & scroll jumps.
fn reconcile_wallet_update(
    local: &mut WalletState,
    incoming: WalletState,
    pending_ops: &Cell<usize>,
) -> (bool, bool) {
    let remaining = pending_ops.get().saturating_sub(1);
    pending_ops.set(remaining);
    if remaining > 0 {
        return (false, false);
    }
    let changed = !wallet_states_equal(local, &incoming);
    *local = incoming;
    (true, changed)
}

/// Clears `price.loading` on any history entry whose `candidate_raw` does not match
/// `keep_candidate_raw` (or ALL history entries when `keep_candidate_raw` is `None`).
/// Populates offline `ange_safety` on finalized gear items and returns non-waystone finalized
/// estimates so the Dump Queue stays up to date during rapid triage.
fn clear_other_history_loading(
    history: &mut VecDeque<Rc<ComparisonResult>>,
    keep_candidate_raw: Option<&str>,
) -> Vec<(String, PriceEstimate)> {
    let mut finalized = Vec::new();
    for hist_rc in history.iter_mut() {
        let keep = keep_candidate_raw.is_some_and(|raw| hist_rc.candidate_raw == raw);
        if !keep && hist_rc.price.as_ref().is_some_and(|p| p.loading) {
            let is_waystone = hist_rc.waystone.is_some();
            let raw = hist_rc.candidate_raw.clone();
            if let Some(p) = Rc::make_mut(hist_rc).price.as_mut() {
                p.loading = false;
                if p.ok && p.fair_ex > 0.0 && p.ange_safety.is_none() {
                    p.ange_safety = crate::price::compute_ange_safety(&raw, p);
                }
                if !is_waystone && p.ok && p.fair_ex > 0.0 {
                    finalized.push((raw, p.clone()));
                }
            }
        }
    }
    finalized
}

/// Clears `price.loading` on matching `candidate_raw` entries in `history` and `current_result`,
/// populating `ange_safety` for offline-valued gear so cancelled rapid-triage lookups never lose
/// Safe Ange floor or Meta Sleeper badges.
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
            if p.ok && p.fair_ex > 0.0 && p.ange_safety.is_none() {
                p.ange_safety = crate::price::compute_ange_safety(candidate_raw, p);
            }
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
            if p.ok && p.fair_ex > 0.0 && p.ange_safety.is_none() {
                p.ange_safety = crate::price::compute_ange_safety(candidate_raw, p);
            }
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

        clear_other_history_loading(&mut history, Some("item_c"));

        assert!(!history[0].price.as_ref().unwrap().loading);
        assert!(!history[0].price.as_ref().unwrap().ok);
        // Existing priced item keeps its prior ok=true & fair_ex when loading is cleared
        assert!(!history[1].price.as_ref().unwrap().loading);
        assert!(history[1].price.as_ref().unwrap().ok);
        assert_eq!(history[1].price.as_ref().unwrap().fair_ex, 42.0);
        // Active item_c stays loading
        assert!(history[2].price.as_ref().unwrap().loading);

        // Passing None (e.g., show_result with loading=false for a duplicate item_c) clears ALL
        // stale spinners including older duplicates of item_c.
        clear_other_history_loading(&mut history, None);
        assert!(!history[2].price.as_ref().unwrap().loading);
    }

    #[test]
    fn dock_flip_toggles_horizontal_edges_and_glyphs() {
        assert_eq!(flip_anchor_horizontal("top-right"), "top-left");
        assert_eq!(flip_anchor_horizontal("top-left"), "top-right");
        assert_eq!(flip_anchor_horizontal("bottom-right"), "bottom-left");
        assert_eq!(flip_anchor_horizontal("bottom-left"), "bottom-right");
        assert_eq!(dock_flip_glyph("top-right"), "◧");
        assert_eq!(dock_flip_glyph("bottom-right"), "◧");
        assert_eq!(dock_flip_glyph("top-left"), "◨");
        assert_eq!(dock_flip_glyph("bottom-left"), "◨");
    }

    #[test]
    fn generation_guard_rejects_stale_cancel_after_fresh_retry() {
        let mut gens = HashMap::new();
        record_price_generation(&mut gens, "item_a", 1);
        assert!(should_accept_price_event(&gens, "item_a", 1));

        // User clicks Retry -> UI bumps generation to 2 for item_a.
        record_price_generation(&mut gens, "item_a", 2);
        // Delayed PriceCancelled or PriceUpdate from Job 1 MUST be rejected!
        assert!(!should_accept_price_event(&gens, "item_a", 1));
        // Job 2 events are accepted.
        assert!(should_accept_price_event(&gens, "item_a", 2));
        // Unrelated item_b is unaffected.
        assert!(should_accept_price_event(&gens, "item_b", 1));
    }

    #[test]
    fn apply_guide_update_clears_and_syncs_across_history_and_removes_stale_matches() {
        let make_gp = |src: &str, stage_idx: usize, stage_name: &str| GuideProgress {
            guide_title: format!("Guide {src}"),
            source_url: src.to_string(),
            active_stage_index: stage_idx,
            active_stage_name: stage_name.to_string(),
            ..Default::default()
        };
        let make_item = |raw: &str, gp: Option<GuideProgress>, match_pct: i64| {
            Rc::new(ComparisonResult {
                ok: true,
                candidate_raw: raw.to_string(),
                guide_progress: gp,
                slots: vec![SlotEvaluation {
                    slot: "Helmet".to_string(),
                    guide_match: Some(GuideItemMatch {
                        match_pct,
                        summary: format!("{match_pct}%"),
                        ..Default::default()
                    }),
                    ..Default::default()
                }],
                ..Default::default()
            })
        };

        let gp1 = make_gp("https://pobb.in/guide1", 0, "Act 1");
        let mut history = VecDeque::new();
        history.push_back(make_item("item_a", Some(gp1.clone()), 80));
        history.push_back(make_item("item_b", Some(gp1.clone()), 60));
        let mut current = Some(Rc::clone(&history[1]));

        // Switching stage on item_b updates item_b's guide_match AND clears stale match on item_a.
        let gp1_s2 = make_gp("https://pobb.in/guide1", 1, "Endgame");
        let new_match = GuideItemMatch {
            match_pct: 95,
            summary: "95%".to_string(),
            ..Default::default()
        };
        assert!(apply_guide_update_to_history(
            &mut history,
            1,
            &mut current,
            Some(gp1_s2.clone()),
            &[("Helmet".to_string(), Some(new_match))],
            "item_b",
        ));
        assert_eq!(history[1].slots[0].guide_match.as_ref().unwrap().match_pct, 95);
        assert_eq!(
            current.as_ref().unwrap().slots[0]
                .guide_match
                .as_ref()
                .unwrap()
                .match_pct,
            95
        );
        assert_eq!(
            history[0].guide_progress.as_ref().unwrap().active_stage_index,
            1
        );
        assert!(
            history[0].slots[0].guide_match.is_none(),
            "stale guide_match on non-target history entry must be cleared on stage switch"
        );

        // Clearing the guide (None) wipes guide_progress AND slot.guide_match across ALL entries.
        assert!(apply_guide_update_to_history(
            &mut history,
            1,
            &mut current,
            None,
            &[],
            "",
        ));
        assert!(history[0].guide_progress.is_none());
        assert!(history[1].guide_progress.is_none());
        assert!(current.as_ref().unwrap().guide_progress.is_none());
        assert!(history[1].slots[0].guide_match.is_none());
        assert!(current.as_ref().unwrap().slots[0].guide_match.is_none());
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

    #[test]
    fn on_demand_keyboard_requires_visible_hovered_and_editable_entries() {
        assert!(should_use_on_demand_keyboard(true, true, true));
        assert!(!should_use_on_demand_keyboard(false, true, true));
        assert!(!should_use_on_demand_keyboard(true, false, true));
        assert!(!should_use_on_demand_keyboard(true, true, false));
        assert!(!should_use_on_demand_keyboard(false, false, false));
    }

    #[test]
    fn apply_guide_update_detects_gem_equipped_flips_and_passive_node_swaps() {
        use crate::types::{GuidePassiveNode, GuideSkillCheck, GuideSkillGroupCheck};

        let base_gp = GuideProgress {
            guide_title: "Titan Guide".to_string(),
            source_url: "https://pobb.in/titan".to_string(),
            active_stage_index: 0,
            active_stage_name: "Endgame".to_string(),
            allocated_in_stage: 50,
            total_in_stage: 60,
            next_nodes: vec![GuidePassiveNode {
                id: 1001,
                name: "Titanic Might".to_string(),
                node_type: "Notable".to_string(),
                stats: vec!["+10% Armour".to_string()],
            }],
            skill_groups: vec![GuideSkillGroupCheck {
                active_name: "Shield Wall".to_string(),
                active_equipped: true,
                supports: vec![GuideSkillCheck {
                    name: "Brutality".to_string(),
                    is_support: true,
                    equipped: false,
                }],
            }],
            ..Default::default()
        };

        let mut history = VecDeque::new();
        history.push_back(Rc::new(ComparisonResult {
            ok: true,
            candidate_raw: "item_a".to_string(),
            guide_progress: Some(base_gp.clone()),
            slots: vec![SlotEvaluation {
                slot: "Helmet".to_string(),
                guide_match: Some(GuideItemMatch {
                    match_pct: 75,
                    summary: "75%".to_string(),
                    ..Default::default()
                }),
                ..Default::default()
            }],
            ..Default::default()
        }));
        let mut current = Some(Rc::clone(&history[0]));

        // Identical GuideProgress is a clean no-op.
        assert!(!apply_guide_update_to_history(
            &mut history,
            0,
            &mut current,
            Some(base_gp.clone()),
            &[],
            "",
        ));

        // 1. Equipping a support gem (same lengths, same counts, only `equipped` flips false->true)
        //    MUST trigger an immediate Guide tab refresh while preserving slot.guide_match!
        let mut gp_gem_equipped = base_gp.clone();
        gp_gem_equipped.skill_groups[0].supports[0].equipped = true;
        assert!(apply_guide_update_to_history(
            &mut history,
            0,
            &mut current,
            Some(gp_gem_equipped.clone()),
            &[],
            "",
        ));
        assert!(
            current.as_ref().unwrap().guide_progress.as_ref().unwrap().skill_groups[0].supports[0]
                .equipped
        );
        assert_eq!(
            current.as_ref().unwrap().slots[0].guide_match.as_ref().unwrap().match_pct,
            75,
            "same-stage gem update must preserve existing slot guide_match"
        );

        // 2. Swapping a passive node (same allocated_in_stage, same next_nodes.len(), different node)
        //    MUST also trigger an immediate Guide tab refresh!
        let mut gp_node_swapped = gp_gem_equipped;
        gp_node_swapped.next_nodes[0].id = 2002;
        gp_node_swapped.next_nodes[0].name = "Juggernaut".to_string();
        assert!(apply_guide_update_to_history(
            &mut history,
            0,
            &mut current,
            Some(gp_node_swapped),
            &[],
            "",
        ));
        assert_eq!(
            current.as_ref().unwrap().guide_progress.as_ref().unwrap().next_nodes[0].id,
            2002
        );
    }

    #[test]
    fn apply_archetype_update_shares_rc_skips_unchanged_and_tracks_primary_toggle() {
        use crate::pob::archetypes::{ArchetypeMatch, BuildArchetypeReport, ComboState, ComboStatus};

        let mut history = VecDeque::new();
        history.push_back(Rc::new(ComparisonResult {
            ok: true,
            candidate_raw: "raw-item-1".to_string(),
            ..Default::default()
        }));
        let mut current = Some(Rc::clone(&history[0]));

        // 1. None update (e.g. failed sync) is a clean no-op
        assert_eq!(
            apply_archetype_update_to_history(&mut history, 0, &mut current, None),
            (false, false)
        );
        assert!(Rc::ptr_eq(&history[0], current.as_ref().unwrap()));

        // 2. None -> Some(primary) reports (changed=true, primary_toggled=true) and re-shares Rc
        let rep1 = BuildArchetypeReport {
            primary: Some(ArchetypeMatch {
                id: "eviscerate_master_at_arms".to_string(),
                name: "Eviscerate Master at Arms".to_string(),
                ascendancy: "Master at Arms".to_string(),
                meta_share_pct: 15.6,
                confidence: 88.0,
                ..Default::default()
            }),
            combos: vec![ComboStatus {
                name: "Engage -> Eviscerate".to_string(),
                role: "boss".to_string(),
                state: ComboState::Partial,
                ..Default::default()
            }],
            ..Default::default()
        };
        assert_eq!(
            apply_archetype_update_to_history(&mut history, 0, &mut current, Some(rep1.clone())),
            (true, true)
        );
        assert!(
            Rc::ptr_eq(&history[0], current.as_ref().unwrap()),
            "current_result must re-share Rc with active history entry"
        );

        // 3. Identical report on subsequent background sync is a clean no-op (no HUD teardown!)
        assert_eq!(
            apply_archetype_update_to_history(&mut history, 0, &mut current, Some(rep1.clone())),
            (false, false)
        );
        assert!(Rc::ptr_eq(&history[0], current.as_ref().unwrap()));

        // 4. Combo state change with same primary presence reports (changed=true, primary_toggled=false)
        let mut rep2 = rep1;
        rep2.combos[0].state = ComboState::Active;
        assert_eq!(
            apply_archetype_update_to_history(&mut history, 0, &mut current, Some(rep2.clone())),
            (true, false)
        );
        assert!(Rc::ptr_eq(&history[0], current.as_ref().unwrap()));
        assert_eq!(
            current.as_ref().unwrap().archetype_report.as_ref(),
            Some(&rep2)
        );
    }

    #[test]
    fn unified_drawer_expansion_requires_matching_active_tab() {
        assert!(!any_drawer_expanded_for(ActiveTab::Summary, true, true, true, false));
        assert!(!any_drawer_expanded_for(ActiveTab::Breakdown, true, true, true, false));
        assert!(!any_drawer_expanded_for(ActiveTab::FullPob, true, true, true, false));

        assert!(any_drawer_expanded_for(ActiveTab::Craft, true, false, false, false));
        assert!(!any_drawer_expanded_for(ActiveTab::Craft, false, true, true, false));

        assert!(any_drawer_expanded_for(ActiveTab::Guide, false, true, false, false));
        assert!(!any_drawer_expanded_for(ActiveTab::Guide, true, false, true, false));

        assert!(any_drawer_expanded_for(ActiveTab::Price, false, false, true, false));
        assert!(!any_drawer_expanded_for(ActiveTab::Price, true, true, false, false));

        // Maps header drawer expands regardless of which item tab was last active
        assert!(any_drawer_expanded_for(ActiveTab::Summary, false, false, false, true));
        assert!(any_drawer_expanded_for(ActiveTab::Breakdown, false, false, false, true));
    }

    #[test]
    fn estimate_layout_height_reserves_expanded_chrome_and_preserves_dragged_y_on_collapse() {
        let mon = MonitorMetrics {
            width: 1920,
            height: 1080,
        };
        // Expanded reserves exact expanded_chrome_headroom + expanded scroll height
        let exp_h = estimate_layout_height(420, 0, 1.0, mon, true);
        let expected_exp = compute_expanded_scroll_max_height(
            scaling::scaled_scroll_max_height(DEEP_TAB_MAX_H, 1.0, mon),
            1.0,
            mon,
        ) + expanded_chrome_headroom(1.0);
        assert_eq!(exp_h, expected_exp);
        assert!(exp_h <= mon.height);

        // Collapsing from a stale 1000px expanded window MUST ignore stale live_win_h=1000
        // and use the freshly measured compact card height (e.g. 380px) so a lower-half
        // user-dragged HUD stays at pos_y=640 instead of jumping to the top of the screen!
        let collapsed_h = estimate_layout_height(1000, 380, 1.0, mon, false);
        assert_eq!(collapsed_h, 380);
        let cfg = UiConfig {
            pos_x: Some(1350),
            pos_y: Some(640),
            ..Default::default()
        };
        let (_, resolved_y) = resolved_window_top_left(&cfg, 510, collapsed_h, mon);
        assert_eq!(resolved_y, 640);

        // Even when measured_card_h is unavailable (0), fallback stays conservative (320px), not 1000px
        let fallback_collapsed = estimate_layout_height(1000, 0, 1.0, mon, false);
        assert_eq!(fallback_collapsed, 320);
        let (_, resolved_y_fb) = resolved_window_top_left(&cfg, 510, fallback_collapsed, mon);
        assert_eq!(resolved_y_fb, 640);
    }

    #[test]
    fn reconcile_wallet_update_prevents_flicker_and_skips_unchanged_rebuilds() {
        let pending = Cell::new(0);
        let mut local = WalletState::new("Standard");
        local.add_to_stack("Exalted Orb", 10);

        // 1. User clicks +1 twice rapidly (optimistic local = 12, pending = 2)
        local.add_to_stack("Exalted Orb", 1);
        pending.set(pending.get() + 1);
        local.add_to_stack("Exalted Orb", 1);
        pending.set(pending.get() + 1);
        assert_eq!(local.owned.get("exalted orb"), Some(&12));

        // Intermediate worker reply (count = 11) must NOT overwrite local or trigger rebuild
        let mut reply1 = WalletState::new("Standard");
        reply1.add_to_stack("Exalted Orb", 11);
        reply1.updated_epoch = 1;
        assert_eq!(reconcile_wallet_update(&mut local, reply1, &pending), (false, false));
        assert_eq!(pending.get(), 1);
        assert_eq!(local.owned.get("exalted orb"), Some(&12));

        // Final worker reply (count = 12, newer updated_epoch) settles pending=0 without UI rebuild
        let mut reply2 = WalletState::new("Standard");
        reply2.add_to_stack("Exalted Orb", 12);
        reply2.updated_epoch = 2;
        assert_eq!(reconcile_wallet_update(&mut local, reply2, &pending), (true, false));
        assert_eq!(pending.get(), 0);
        assert_eq!(local.updated_epoch, 2);

        // Passive stash Ctrl+C capture (pending = 0, new stack) applies AND triggers UI rebuild
        let mut passive = local.clone();
        passive.add_to_stack("Divine Orb", 3);
        passive.updated_epoch = 3;
        assert_eq!(reconcile_wallet_update(&mut local, passive, &pending), (true, true));
        assert_eq!(local.owned.get("divine orb"), Some(&3));
    }

    #[test]
    fn cancel_loading_and_superseded_history_populate_ange_safety_and_sleepers() {
        let sleeper_boots = "\
Item Class: Boots
Rarity: Rare
Gale Stride
Satin Slippers
--------
Item Level: 82
--------
35% increased Movement Speed
+92 to maximum Life
+40% to Cold Resistance
";
        let mut history = VecDeque::new();
        history.push_back(Rc::new(ComparisonResult {
            ok: true,
            candidate_raw: sleeper_boots.to_string(),
            price: Some(PriceEstimate {
                ok: true,
                loading: true,
                fair_ex: 120.0,
                quick_sell_ex: 100.0,
                divine_ex_rate: 100.0,
                ange_safety: None,
                ..Default::default()
            }),
            ..Default::default()
        }));
        let mut current = Some(Rc::clone(&history[0]));

        // Cancelling the in-flight lookup must populate ange_safety (Safe Ange floor & Meta Sleeper)
        assert!(cancel_loading_for_candidate(
            &mut history,
            0,
            &mut current,
            sleeper_boots
        ));
        let p = current.as_ref().unwrap().price.as_ref().unwrap();
        assert!(!p.loading);
        let ange = p
            .ange_safety
            .as_ref()
            .expect("cancelled offline-valued gear must retain Safe Ange safety");
        assert!(ange.safe_floor_ex >= 120.0);
        assert!(ange.is_meta_sleeper);

        // Superseded item cleared via clear_other_history_loading also populates ange_safety
        // and returns the finalized estimate for Dump Queue sync
        let mut hist2 = VecDeque::new();
        hist2.push_back(Rc::new(ComparisonResult {
            ok: true,
            candidate_raw: sleeper_boots.to_string(),
            price: Some(PriceEstimate {
                ok: true,
                loading: true,
                fair_ex: 150.0,
                quick_sell_ex: 125.0,
                divine_ex_rate: 100.0,
                ange_safety: None,
                ..Default::default()
            }),
            ..Default::default()
        }));
        let finalized = clear_other_history_loading(&mut hist2, Some("other_item"));
        assert_eq!(finalized.len(), 1);
        assert!(finalized[0].1.ange_safety.is_some());
        assert!(finalized[0].1.ange_safety.as_ref().unwrap().is_meta_sleeper);
    }

    #[test]
    fn result_supports_drawer_gates_waystone_price_only_and_tablet_items() {
        let gear = ComparisonResult {
            ok: true,
            slots: vec![crate::types::SlotEvaluation::default()],
            ..Default::default()
        };
        assert!(result_supports_drawer(&gear, false, "craft"));
        assert!(result_supports_drawer(&gear, false, "doctor"));
        assert!(result_supports_drawer(&gear, false, "queue"));

        let price_only = ComparisonResult {
            ok: true,
            price_only: true,
            price: Some(PriceEstimate::default()),
            ..Default::default()
        };
        assert!(!result_supports_drawer(&price_only, false, "craft"));
        assert!(!result_supports_drawer(&price_only, false, "doctor"));
        assert!(result_supports_drawer(&price_only, false, "queue"));

        let waystone = ComparisonResult {
            ok: true,
            waystone: Some(crate::types::WaystoneReport::default()),
            ..Default::default()
        };
        assert!(!result_supports_drawer(&waystone, false, "craft"));
        assert!(!result_supports_drawer(&waystone, false, "doctor"));
        assert!(!result_supports_drawer(&waystone, false, "queue"));

        let tablet_unpriced = ComparisonResult {
            ok: true,
            ..Default::default()
        };
        assert!(!result_supports_drawer(&tablet_unpriced, true, "craft"));
        assert!(!result_supports_drawer(&tablet_unpriced, true, "doctor"));
        assert!(!result_supports_drawer(&tablet_unpriced, true, "queue"));
    }

    #[test]
    fn css_cache_key_ignores_layout_only_fields_and_tracks_theme_opacity_scale() {
        let mut cfg_a = UiConfig {
            theme: "PoE2".to_string(),
            opacity: 0.94,
            anchor: "top-right".to_string(),
            margin_x: 16,
            ..UiConfig::default()
        };
        let mut cfg_b = cfg_a.clone();
        cfg_b.anchor = "top-left".to_string();
        cfg_b.margin_x = 40;
        cfg_b.pos_x = Some(100);
        cfg_b.auto_hide_ms = 20000;
        assert_eq!(css_cache_key(&cfg_a, 1.0), css_cache_key(&cfg_b, 1.0));

        cfg_a.theme = "obsidian".to_string();
        assert_ne!(css_cache_key(&cfg_a, 1.0), css_cache_key(&cfg_b, 1.0));

        let mut cfg_c = cfg_b.clone();
        cfg_c.opacity = 0.80;
        assert_ne!(css_cache_key(&cfg_b, 1.0), css_cache_key(&cfg_c, 1.0));
        assert_ne!(css_cache_key(&cfg_b, 1.0), css_cache_key(&cfg_b, 1.25));
    }

    #[test]
    fn summary_price_signature_stable_for_non_sell_updates_and_changes_on_sell_flip() {
        let mut res = ComparisonResult {
            ok: true,
            sell_threshold_ex: Some(30.0),
            slots: vec![crate::types::SlotEvaluation {
                decision: "bad".to_string(),
                ..Default::default()
            }],
            price: Some(PriceEstimate {
                ok: false,
                loading: true,
                fair_ex: 0.0,
                divine_ex_rate: 100.0,
                ..Default::default()
            }),
            ..Default::default()
        };
        let sig_loading = summary_price_signature(&res, 0);

        // Ordinary low-value price update (no SELL! banner, no breakage) keeps Summary identical!
        res.price = Some(PriceEstimate {
            ok: true,
            loading: false,
            fair_ex: 5.0,
            quick_sell_ex: 4.0,
            divine_ex_rate: 100.0,
            ..Default::default()
        });
        assert_eq!(sig_loading, summary_price_signature(&res, 0));

        // High-value SELL! update flips signature so Summary rebuilds with the SELL! callout.
        res.price = Some(PriceEstimate {
            ok: true,
            loading: false,
            fair_ex: 120.0,
            quick_sell_ex: 100.0,
            divine_ex_rate: 100.0,
            ..Default::default()
        });
        assert_ne!(sig_loading, summary_price_signature(&res, 0));
    }
}
