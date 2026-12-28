use super::render::{should_use_on_demand_keyboard, tab_index};
use super::{
    ActiveTab, ENDCAP_PX_ONE_LINE, ENDCAP_PX_TWO_LINE, OverlayUi, UiAction, UiState,
    set_layer_anchor_if_changed, set_layer_margin_if_changed,
};
use crate::config::UiConfig;
use crate::focus_watch::{FocusContext, FocusSnapshot};
use crate::ui::assets::{self, set_icon};
use crate::ui::craft_tab::{
    compute_expanded_card_width, compute_expanded_scroll_max_height, expanded_chrome_headroom,
};
use crate::ui::format::{DEEP_TAB_MAX_H, rule};
use crate::ui::scaling::{
    self, MonitorMetrics, effective_scale, resolved_window_top_left, scale_px, scaled_card_width,
    user_scale_bounds,
};
use crate::ui::theme::{
    base_css_cache_key, build_unscaled_base_css, is_poe2_theme, is_t3_theme, scale_cached_base_css,
};
use crate::ui::tooltip::TooltipManager;
use gtk4::gdk;
use gtk4::glib;
use gtk4::prelude::*;
use gtk4::{
    Align, ApplicationWindow, Box as GtkBox, CssProvider, Image, Orientation, Picture, Widget,
};
use gtk4_layer_shell::{Edge, KeyboardMode, LayerShell};
use std::cell::Cell;
use std::rc::Rc;
use std::sync::mpsc;

pub(super) fn flip_anchor_horizontal(anchor: &str) -> &'static str {
    match anchor.trim() {
        "top-left" => "top-right",
        "bottom-left" => "bottom-right",
        "bottom-right" => "bottom-left",
        _ => "top-left",
    }
}

pub(super) fn dock_flip_glyph(anchor: &str) -> &'static str {
    match anchor.trim() {
        "top-left" | "bottom-left" => "◨",
        _ => "◧",
    }
}

/// Engraved PoE 2 divider (vector `divider-ornate.svg`, 260×9) or the plain CSS hairline when the
/// asset cache is unavailable. Returns `(widget, optional Picture)` so live scaling can resize it.
pub(super) fn ornate_divider(scale: f64) -> (Widget, Option<Picture>) {
    if assets::is_materialized() {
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

pub(super) fn corner_asset_names(poe2: bool) -> [&'static str; 4] {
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

pub(super) fn effective_card_width(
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
pub(super) fn estimate_layout_height(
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
pub(super) fn resolve_active_monitor(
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
    if chosen.is_none()
        && monitors.n_items() > 0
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
    let sc = if eff_scale.is_finite() {
        eff_scale
    } else {
        1.0
    };
    (
        cfg.theme.trim().to_ascii_lowercase(),
        (op * 100.0).round() as u32,
        (sc * 100.0).round() as i32,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn apply_window_layout(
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
    let width_changed = card.width_request() != target_w || win.default_width() != target_w;
    if card.width_request() != target_w {
        card.set_size_request(target_w, -1);
    }
    if win.default_width() != target_w {
        win.set_default_size(target_w, -1);
    }
    if width_changed {
        win.queue_resize();
    }

    let is_top_docked =
        cfg.pos_x.is_none() && cfg.pos_y.is_none() && !cfg.anchor.starts_with("bottom");
    let measured_card_h = if !craft_expanded && win.is_visible() && !is_top_docked {
        let (min_w, _, _, _) = card.measure(Orientation::Horizontal, -1);
        let (min_h, nat_h, _, _) = card.measure(Orientation::Vertical, target_w.max(min_w));
        nat_h.max(min_h)
    } else {
        0
    };
    let est_h = estimate_layout_height(
        win.height(),
        measured_card_h,
        eff_scale,
        mon,
        craft_expanded,
    );
    let (resolved_x, resolved_y) = resolved_window_top_left(cfg, target_w, est_h, mon);
    hud_origin.set((resolved_x, resolved_y));

    if !gtk4_layer_shell::is_supported() || !win.is_layer_window() {
        return;
    }

    let (a_top, a_bot, a_left, a_right, m_top, m_bot, m_left, m_right) =
        if cfg.pos_x.is_some() && cfg.pos_y.is_some() {
            (true, false, true, false, resolved_y, 0, resolved_x, 0)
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
                "top-left" => (true, false, true, false, eff_margin_y, 0, eff_margin_x, 0),
                "bottom-left" => (false, true, true, false, 0, eff_margin_y, eff_margin_x, 0),
                "bottom-right" => (false, true, false, true, 0, eff_margin_y, 0, eff_margin_x),
                _ => (true, false, false, true, eff_margin_y, 0, 0, eff_margin_x),
            }
        };

    set_layer_anchor_if_changed(win, Edge::Top, a_top);
    set_layer_anchor_if_changed(win, Edge::Bottom, a_bot);
    set_layer_anchor_if_changed(win, Edge::Left, a_left);
    set_layer_anchor_if_changed(win, Edge::Right, a_right);
    set_layer_margin_if_changed(win, Edge::Top, m_top);
    set_layer_margin_if_changed(win, Edge::Bottom, m_bot);
    set_layer_margin_if_changed(win, Edge::Left, m_left);
    set_layer_margin_if_changed(win, Edge::Right, m_right);

    let want_pinned_mon = cfg
        .monitor
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| !s.is_empty());
    let want_mon = if want_pinned_mon {
        explicit_monitor
    } else {
        None
    };
    if win.monitor().as_ref() != want_mon {
        win.set_monitor(want_mon);
    }
}

pub(super) struct PendingTeardown {
    pub(super) had_pin: bool,
    pin_pos: Option<(i32, i32)>,
    scale: Option<f64>,
    tx: mpsc::Sender<UiAction>,
}

impl PendingTeardown {
    pub(super) fn flush(self) {
        if let Some((x, y)) = self.pin_pos {
            let _ = self.tx.send(UiAction::SetPosition { x, y });
        }
        if let Some(scale) = self.scale {
            let _ = self.tx.send(UiAction::SetScale(scale));
        }
    }
}

impl OverlayUi {
    pub(super) fn apply_layer_keyboard_mode(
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

    pub(super) fn clear_maps_panel(st: &mut UiState) {
        if let Some(panel) = st.maps_panel.take() {
            st.body_box.remove(&panel);
        }
        st.maps_handles = None;
    }

    /// Hides item-specific mid chrome when a character-wide drawer (`Maps` or expanded `Build Doctor`)
    /// is open so unrelated item plate/KPIs/Equip buttons never crowd the drawer.
    pub(super) fn sync_drawer_item_chrome(st: &mut UiState, hide_item_chrome: bool) {
        if hide_item_chrome {
            st.title_row.set_visible(false);
            st.props_box.set_visible(false);
            st.sub_lbl.set_visible(false);
            st.slot_tabs_wrap.set_visible(false);
            st.blockers_box.set_visible(false);
            st.divider_widget.set_visible(false);
            st.kpi_box.set_visible(false);
            st.hero_kpi_box.set_visible(false);
            st.nav_spacer.set_visible(false);
            st.nav_equip_btn.set_visible(false);
            st.slot_lbl.set_visible(false);
            st.item_chrome_hidden = true;
        }
    }

    /// Drops heavy cached Craft Bench payloads (stale `EconomySnapshot`, and on unpinned hide
    /// also the per-item `DeterministicCraftReport`, `CachedPoolIndex`, `VirtualBenchState`, and
    /// mounted sub-tab handles holding strong `Rc<DeterministicCraftReport>` refs).
    fn evict_craft_heavy_payloads(st: &mut UiState, full_hide: bool) {
        let mut cs = st.craft_state.borrow_mut();
        cs.economy = None;
        if full_hide && !st.pinned {
            cs.report = None;
            cs.report_slot = None;
            cs.cached_pool_index = None;
            cs.bench = None;
            cs.bench_for_raw = None;
            cs.plan_left_box = None;
            cs.bench_handles = None;
        }
    }

    /// Collapses ALL in-place drawers (Craft Bench, Build Doctor, Dump Queue, Maps) and invalidates
    /// their cached expanded widget trees so GTK frees them immediately.
    pub(super) fn collapse_all_drawers_in_state(st: &mut UiState) -> bool {
        let mut any = false;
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
    pub(super) fn collapse_non_active_drawers_in_state(st: &mut UiState) -> bool {
        let mut any = false;
        if st.active_tab != ActiveTab::Craft {
            let was = {
                let mut cs = st.craft_state.borrow_mut();
                if cs.expanded {
                    cs.expanded = false;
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

    pub(super) fn refresh_window_width_only(&self) {
        let (win, card, cfg, eff_scale, mon, explicit_mon, hud_origin, drawer_expanded) = {
            let Ok(st) = self.state.try_borrow() else {
                return;
            };
            if st.resize_drag.is_some() {
                return;
            }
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

    /// Shared teardown helper (R10-2): cancels all pending transient UI timers and any
    /// in-flight `after_paint` resize pin, returning pending debounced position/scale writes
    /// to flush after dropping the `RefCell` borrow.
    pub(super) fn cancel_transient_timers_and_pin(st: &mut UiState) -> PendingTeardown {
        if let Some(id) = st.hide_timer.take() {
            id.remove();
        }
        if let Some(id) = st.focus_hide_timer.take() {
            id.remove();
        }
        if let Some(id) = st.scale_rerender_timer.take() {
            id.remove();
        }
        if let Some(id) = st.summary_profit_timer.take() {
            id.remove();
        }
        let scale = st.scale_persist_timer.take().map(|id| {
            id.remove();
            st.ui_cfg.scale
        });
        let had_pin = super::resize::cancel_pending_resize_pin(st);
        let pin_pos = if had_pin && st.ui_cfg.pos_x.is_some() && st.ui_cfg.pos_y.is_some() {
            Some(st.hud_origin.get())
        } else {
            None
        };
        PendingTeardown {
            had_pin,
            pin_pos,
            scale,
            tx: st.action_tx.clone(),
        }
    }

    pub fn hide(&self) {
        let (win, tips, drag_grip, resize_grip, collapsed, interrupted, teardown) = {
            let mut st = self.state.borrow_mut();
            let teardown = Self::cancel_transient_timers_and_pin(&mut st);
            st.hovered = false;
            st.dragging = false;
            let interrupted = st.resize_drag.take().map(|_| {
                (
                    st.card.clone(),
                    st.resize_preview.clone(),
                    st.corner_icons.clone(),
                )
            });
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
                interrupted,
                teardown,
            )
        };
        if let Some((card, preview, icons)) = interrupted {
            preview.clear();
            card.set_visible(true);
            for icon in icons.iter().flatten() {
                icon.set_visible(true);
            }
            self.refresh_window_width_only();
        } else if collapsed || teardown.had_pin {
            self.refresh_window_width_only();
        }
        teardown.flush();
        drag_grip.remove_css_class("dragging");
        resize_grip.remove_css_class("resizing");
        tips.set_suppressed(false);
        tips.hide_all();
        if gtk4_layer_shell::is_supported() && win.is_layer_window() {
            win.set_keyboard_mode(KeyboardMode::None);
        }
        win.set_visible(false);
        crate::platform::trim_process_heap();
    }

    /// Re-evaluates monitor resolution, applies CSS/icon/layout scaling, and updates the
    /// tooltip manager without holding `RefCell` borrows across GTK mutations.
    pub(super) fn apply_scale_and_layout(&self, rerender: bool, defer_rerender: bool) {
        struct ScaleSnapshot {
            css_provider: CssProvider,
            base_css: Rc<String>,
            win: ApplicationWindow,
            card: GtkBox,
            cfg: UiConfig,
            eff_scale: f64,
            mon: MonitorMetrics,
            explicit_mon: Option<gdk::Monitor>,
            hud_origin: Rc<Cell<(i32, i32)>>,
            tips: TooltipManager,
            div_widget: Widget,
            div_pic: Option<Picture>,
            corner_icons: Option<[Image; 4]>,
            corner_theme_changed: bool,
            corner_is_poe2: bool,
            is_t3: bool,
            item_chrome_hidden: bool,
            two_line: bool,
            endcap_l: Image,
            endcap_r: Image,
            drag_grip_icon: Image,
            vs_icon: Image,
            maps_icon: Image,
            pin_icon: Image,
            sync_icon: Image,
            nav_price_icon: Image,
            nav_craft_icon: Image,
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
            let is_t3 = is_t3_theme(&st.ui_cfg);
            let corner_theme_changed = want_poe2 != st.corner_is_poe2;
            let layout_scale_changed =
                mon != st.mon_metrics || (eff - st.eff_scale).abs() >= 0.01 || corner_theme_changed;
            let new_base_key = base_css_cache_key(&st.ui_cfg);
            let base_changed = new_base_key != st.base_css_key;
            if base_changed {
                st.base_css_key = new_base_key;
                st.cached_base_css = Rc::new(build_unscaled_base_css(&st.ui_cfg));
            }
            let new_css_key = css_cache_key(&st.ui_cfg, eff);
            let css_changed = base_changed || new_css_key != st.loaded_css_key;
            if css_changed {
                st.loaded_css_key = new_css_key;
            }
            st.corner_is_poe2 = want_poe2;
            st.mon_metrics = mon;
            st.eff_scale = eff;
            ScaleSnapshot {
                css_provider: st.css_provider.clone(),
                base_css: Rc::clone(&st.cached_base_css),
                win: st.win.clone(),
                card: st.card.clone(),
                cfg: st.ui_cfg.clone(),
                eff_scale: eff,
                mon,
                explicit_mon,
                hud_origin: Rc::clone(&st.hud_origin),
                tips: st.tips.clone(),
                div_widget: st.divider_widget.clone(),
                div_pic: st.divider_pic.clone(),
                corner_icons: st.corner_icons.clone(),
                corner_theme_changed,
                corner_is_poe2: want_poe2,
                is_t3,
                item_chrome_hidden: st.item_chrome_hidden,
                two_line: st.base_lbl.is_visible(),
                endcap_l: st.endcap_l.clone(),
                endcap_r: st.endcap_r.clone(),
                drag_grip_icon: st.drag_grip_icon.clone(),
                vs_icon: st.vs_icon.clone(),
                maps_icon: st.maps_icon.clone(),
                pin_icon: st.pin_icon.clone(),
                sync_icon: st.sync_icon.clone(),
                nav_price_icon: st.nav_price_icon.clone(),
                nav_craft_icon: st.nav_craft_icon.clone(),
                price_pill_icon: st.price_pill_icon.clone(),
                price_pill_warn: st.price_pill_warn.clone(),
                resize_grip_icon: st.resize_grip_icon.clone(),
                has_res: st.current_result.is_some(),
                maps_open: st.maps_state.borrow().open,
                layout_scale_changed,
                css_changed,
                resizing: st.resize_drag.is_some(),
                craft_expanded: st.is_any_drawer_expanded(),
            }
        };
        let eff_scale = snap.eff_scale;
        if snap.css_changed {
            snap.css_provider
                .load_from_data(&scale_cached_base_css(&snap.base_css, eff_scale));
        }
        let show_div = !snap.is_t3 && !snap.item_chrome_hidden;
        if snap.div_widget.is_visible() != show_div {
            snap.div_widget.set_visible(show_div);
        }
        if snap.layout_scale_changed || snap.css_changed {
            if let Some(pic) = snap.div_pic {
                pic.set_size_request(scale_px(260, eff_scale, 180), scale_px(9, eff_scale, 6));
            }
            if let Some(corners) = snap.corner_icons {
                let cpx = scale_px(14, eff_scale, 10);
                let names = corner_asset_names(snap.corner_is_poe2);
                for (img, name) in corners.iter().zip(names.iter()) {
                    if img.is_visible() != !snap.is_t3 {
                        img.set_visible(!snap.is_t3);
                    }
                    if img.pixel_size() != cpx {
                        img.set_pixel_size(cpx);
                    }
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
            if snap.endcap_l.pixel_size() != cap_px {
                snap.endcap_l.set_pixel_size(cap_px);
            }
            if snap.endcap_r.pixel_size() != cap_px {
                snap.endcap_r.set_pixel_size(cap_px);
            }
            let set_px_if_changed = |img: &Image, px: i32| {
                if img.pixel_size() != px {
                    img.set_pixel_size(px);
                }
            };
            set_px_if_changed(&snap.drag_grip_icon, scale_px(13, eff_scale, 10));
            set_px_if_changed(&snap.vs_icon, scale_px(13, eff_scale, 10));
            set_px_if_changed(&snap.maps_icon, scale_px(12, eff_scale, 10));
            set_px_if_changed(&snap.pin_icon, scale_px(12, eff_scale, 10));
            set_px_if_changed(&snap.sync_icon, scale_px(13, eff_scale, 10));
            set_px_if_changed(&snap.nav_price_icon, scale_px(12, eff_scale, 10));
            set_px_if_changed(&snap.nav_craft_icon, scale_px(12, eff_scale, 10));
            set_px_if_changed(&snap.price_pill_icon, scale_px(14, eff_scale, 11));
            set_px_if_changed(&snap.price_pill_warn, scale_px(12, eff_scale, 10));
            set_px_if_changed(&snap.resize_grip_icon, scale_px(12, eff_scale, 10));
        }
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
        if !defer_rerender && (rerender || (snap.layout_scale_changed && !snap.resizing)) {
            if snap.maps_open {
                self.render_maps_drawer_view();
            } else if snap.has_res {
                self.render_selected();
            }
        }
    }

    pub(super) fn apply_user_scale_and_pos_live(
        &self,
        new_scale: f64,
        new_pos: Option<(i32, i32)>,
        rerender: bool,
    ) {
        {
            let Ok(mut st) = self.state.try_borrow_mut() else {
                return;
            };
            let (lo, hi) = user_scale_bounds(&st.ui_cfg, st.mon_metrics);
            let clamped = UiConfig::clamp_scale(new_scale).clamp(lo, hi);
            st.ui_cfg.scale = (clamped * 100.0).round() / 100.0;
            if rerender && let Some(id) = st.scale_rerender_timer.take() {
                id.remove();
            }
            if let Some((x, y)) = new_pos {
                st.ui_cfg.pos_x = Some(x);
                st.ui_cfg.pos_y = Some(y);
                st.hud_origin.set((x, y));
            }
        }
        self.apply_scale_and_layout(rerender, !rerender);
    }

    /// Coalesces rapid `Ctrl+Scroll` zoom detents: applies scaled CSS & window geometry on the
    /// next main-loop idle pass without tearing down the widget tree per detent, then performs one
    /// single settle re-render after scrolling pauses (150 ms) and persists config after 400 ms.
    pub(super) fn apply_ctrl_scroll_zoom(&self, new_scale: f64) {
        let (final_scale, queue_idle) = {
            let Ok(mut st) = self.state.try_borrow_mut() else {
                return;
            };
            let (lo, hi) = user_scale_bounds(&st.ui_cfg, st.mon_metrics);
            let clamped = UiConfig::clamp_scale(new_scale).clamp(lo, hi);
            let rounded = (clamped * 100.0).round() / 100.0;
            st.ui_cfg.scale = rounded;
            let need_idle = !st.scale_apply_queued;
            st.scale_apply_queued = true;
            if let Some(id) = st.scale_rerender_timer.take() {
                id.remove();
            }
            let ui_r = self.clone();
            let id =
                glib::timeout_add_local_once(std::time::Duration::from_millis(150), move || {
                    let (visible, maps_open, has_res) = {
                        let Ok(mut st2) = ui_r.state.try_borrow_mut() else {
                            return;
                        };
                        st2.scale_rerender_timer = None;
                        (
                            st2.win.is_visible(),
                            st2.maps_state.borrow().open,
                            st2.current_result.is_some(),
                        )
                    };
                    if visible {
                        if maps_open {
                            ui_r.render_maps_drawer_view();
                        } else if has_res {
                            ui_r.render_selected();
                        }
                    }
                });
            st.scale_rerender_timer = Some(id);
            (rounded, need_idle)
        };
        if queue_idle {
            let ui_i = self.clone();
            glib::idle_add_local_once(move || {
                if let Ok(mut st2) = ui_i.state.try_borrow_mut() {
                    st2.scale_apply_queued = false;
                }
                ui_i.apply_scale_and_layout(false, true);
            });
        }
        self.schedule_persist_scale(final_scale);
    }

    pub(super) fn schedule_persist_scale(&self, scale: f64) {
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

    pub(super) fn refresh_monitor_scaling(&self) {
        let changed = {
            let Ok(st) = self.state.try_borrow() else {
                return;
            };
            if st.resize_drag.is_some() {
                return;
            }
            let (_, mon) = resolve_active_monitor(&st.win, &st.ui_cfg);
            let eff = effective_scale(&st.ui_cfg, mon);
            mon != st.mon_metrics || (eff - st.eff_scale).abs() >= 0.01
        };
        if changed {
            self.apply_scale_and_layout(true, false);
        }
    }

    // Focus loss suspends the current comparison even when unpinned. An explicit
    // close clears this flag, and a standalone drawer has no item to restore.
    fn suspend_for_focus_loss(st: &mut UiState) -> (ApplicationWindow, TooltipManager) {
        Self::cancel_transient_timers_and_pin(st).flush();
        st.hovered = false;
        st.hidden_by_focus_loss = st.current_result.is_some();
        Self::collapse_all_drawers_in_state(st);
        Self::clear_tab_panels(st);
        Self::evict_craft_heavy_payloads(st, true);
        (st.win.clone(), st.tips.clone())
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
            if !st.ui_cfg.hide_on_focus_loss || st.dragging || st.resize_drag.is_some() {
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
                            let (win, tips) = Self::suspend_for_focus_loss(&mut st);
                            Action::Hide { win, tips }
                        }
                    } else if !FocusContext::matches_owner(owner, snap.window.as_ref()) {
                        let (win, tips) = Self::suspend_for_focus_loss(&mut st);
                        Action::Hide { win, tips }
                    } else {
                        Action::None
                    }
                } else {
                    Action::None
                }
            } else if st.hidden_by_focus_loss && st.current_result.is_some() {
                let back_on_owner = st.owner_focus.as_ref().is_some_and(|owner| {
                    snap.window.as_ref().is_some_and(|cur| {
                        !cur.is_self_overlay() && FocusContext::matches_owner(owner, Some(cur))
                    })
                });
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
                let id =
                    glib::timeout_add_local_once(std::time::Duration::from_millis(55), move || {
                        let to_hide = {
                            let Ok(mut st) = ui_c.state.try_borrow_mut() else {
                                return;
                            };
                            st.focus_hide_timer = None;
                            if !st.ui_cfg.hide_on_focus_loss
                                || st.dragging
                                || st.resize_drag.is_some()
                                || !st.win.is_visible()
                                || st.win.is_active()
                            {
                                None
                            } else {
                                let live = st.focus.current_snapshot();
                                let still_off_owner =
                                    st.owner_focus.as_ref().is_some_and(|owner| {
                                        !FocusContext::matches_owner(owner, live.window.as_ref())
                                    });
                                if still_off_owner {
                                    Some(Self::suspend_for_focus_loss(&mut st))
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
                            crate::platform::trim_process_heap();
                        }
                    });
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
                crate::platform::trim_process_heap();
            }
            Action::Restore { win } => {
                let (has_current, need_full, need_body, on_craft) = self
                    .state
                    .try_borrow()
                    .map(|st| {
                        let has_cur = st.current_result.is_some();
                        let price_only = st.current_result.as_ref().is_some_and(|r| r.price_only);
                        let need_full =
                            has_cur && (!st.chrome_rendered || !st.title_row.is_visible());
                        let panel_idx = if price_only {
                            4
                        } else {
                            tab_index(st.active_tab)
                        };
                        let need_body = has_cur && !need_full && st.tab_panels[panel_idx].is_none();
                        let on_craft = has_cur
                            && !price_only
                            && st.active_tab == ActiveTab::Craft
                            && !st.maps_state.borrow().open;
                        (has_cur, need_full, need_body, on_craft)
                    })
                    .unwrap_or((false, false, false, false));
                if !has_current {
                    return;
                }
                if on_craft {
                    self.ensure_craft_report_requested();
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
                self.reset_hide_timer();
            }
        }
    }

    pub fn reload_ui_config(&self, cfg: &UiConfig) {
        let (should_apply, should_rerender) = {
            let mut st = self.state.borrow_mut();
            if let Some(id) = st.scale_persist_timer.take() {
                id.remove();
            }
            if let Some(id) = st.scale_rerender_timer.take() {
                id.remove();
            }
            st.auto_hide_ms = cfg.auto_hide_ms.max(4000);
            if st.dragging || st.resize_drag.is_some() {
                // Never overwrite live window geometry mid-drag/resize.
                st.ui_cfg.hide_on_focus_loss = cfg.hide_on_focus_loss;
                st.ui_cfg.auto_hide_ms = cfg.auto_hide_ms;
                (false, false)
            } else {
                super::resize::cancel_pending_resize_pin(&mut st);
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
            self.apply_scale_and_layout(should_rerender, false);
        }
    }

    pub(super) fn reset_to_dock(&self) {
        let (win, tips, drag_grip, tx, anchor) = {
            let mut st = self.state.borrow_mut();
            super::resize::cancel_pending_resize_pin(&mut st);
            st.ui_cfg.pos_x = None;
            st.ui_cfg.pos_y = None;
            st.dragging = false;
            st.hovered = false;
            let msg = format!("Snapped to {} dock", st.ui_cfg.anchor);
            st.status_override = Some((msg.clone(), false));
            st.footer_lbl.remove_css_class("err");
            st.footer_lbl.add_css_class("ok");
            st.footer_lbl.set_text(&msg);
            (
                st.win.clone(),
                st.tips.clone(),
                st.drag_grip.clone(),
                st.action_tx.clone(),
                st.ui_cfg.anchor.clone(),
            )
        };
        drag_grip.remove_css_class("dragging");
        tips.set_suppressed(false);
        tips.hide_all();
        if gtk4_layer_shell::is_supported() && win.is_layer_window() {
            win.set_keyboard_mode(KeyboardMode::None);
        }
        self.apply_scale_and_layout(false, true);
        let _ = tx.send(UiAction::SetAnchor(anchor));
        self.reset_hide_timer();
    }

    pub fn flip_dock(&self) {
        let (win, tips, tx, new_anchor) = {
            let mut st = self.state.borrow_mut();
            super::resize::cancel_pending_resize_pin(&mut st);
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
        self.apply_scale_and_layout(false, true);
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
            st.compact_btn.set_label(if st.compact { "⊞" } else { "⊟" });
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

    pub(super) fn reset_hide_timer(&self) {
        let Ok(mut st) = self.state.try_borrow_mut() else {
            return;
        };
        if let Some(id) = st.hide_timer.take() {
            id.remove();
        }
        if st.hovered
            || st.pinned
            || st.dragging
            || st.resize_drag.is_some()
            || st.tips.is_any_hovered()
            || !st.win.is_visible()
        {
            return;
        }
        let ms = st.auto_hide_ms;
        let ui_c = self.clone();
        let id =
            glib::timeout_add_local_once(std::time::Duration::from_millis(ms as u64), move || {
                let to_hide = {
                    let Ok(mut st2) = ui_c.state.try_borrow_mut() else {
                        return;
                    };
                    st2.hide_timer = None;
                    if !st2.hovered
                        && !st2.pinned
                        && !st2.dragging
                        && st2.resize_drag.is_none()
                        && !st2.tips.is_any_hovered()
                    {
                        st2.hovered = false;
                        let teardown = Self::cancel_transient_timers_and_pin(&mut st2);
                        let collapsed = Self::collapse_all_drawers_in_state(&mut st2);
                        Self::clear_tab_panels(&mut st2);
                        Self::evict_craft_heavy_payloads(&mut st2, true);
                        st2.chrome_rendered = false;
                        Some((
                            st2.win.clone(),
                            st2.tips.clone(),
                            collapsed || teardown.had_pin,
                            teardown,
                        ))
                    } else {
                        None
                    }
                };
                if let Some((win, tips, need_width_refresh, teardown)) = to_hide {
                    if need_width_refresh {
                        ui_c.refresh_window_width_only();
                    }
                    teardown.flush();
                    tips.hide_all();
                    if gtk4_layer_shell::is_supported() && win.is_layer_window() {
                        win.set_keyboard_mode(KeyboardMode::None);
                    }
                    win.set_visible(false);
                    crate::platform::trim_process_heap();
                }
            });
        st.hide_timer = Some(id);
    }
}
