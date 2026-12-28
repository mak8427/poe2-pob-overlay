use super::{
    ActiveTab, ENDCAP_PX_ONE_LINE, ENDCAP_PX_TWO_LINE, HISTORY_CAP, OverlayUi, UiAction, UiState,
};
use crate::craft::WalletState;
use crate::focus_watch;
use crate::maps::{BuildRegexContext, TabletRelicKind, TabletTier};
use crate::runtime::{Generation, PriceTag};
use crate::types::{
    ComparisonResult, GuideItemMatch, GuideProgress, ItemRarity, PriceEstimate, SlotDecision,
    SlotEvaluation,
};
use crate::ui::assets::{
    ICON_CERT_GREEN, ICON_CERT_ORANGE, ICON_CERT_RED, ICON_CERT_YELLOW, ICON_PRICE, header_endcaps,
    plate_variant, set_currency_orb, set_icon,
};
use crate::ui::craft_tab::{build_craft_body, compute_expanded_scroll_max_height};
use crate::ui::format::{
    DEEP_TAB_MAX_H, PriceCertainty, VisualDecision, canonical_decision, classify_price_certainty,
    clear_box, decision_of, diff_eval_vs_baseline, fmt_pct, format_price_pill_text,
    is_offline_estimate, is_rate_limited_price, is_sell_callout_threshold, item_display_name,
    item_title_lines, pct_delta, sell_decision_of, set_css_class, slot_family, slots_compatible,
    sync_exclusive_css_class, visual_decision,
};
use crate::ui::scaling::{scale_px, scaled_scroll_max_height};
use crate::ui::tabs::{
    build_base_hint_strip, build_breakdown_body, build_full_pob_body, build_guide_body,
    build_meta_demand_strip, build_price_body, build_price_kpis, build_summary_body,
    build_tablet_relic_body, build_tablet_relic_kpis, build_waystone_body, build_waystone_kpis,
    should_show_base_craft_hint, should_show_meta_demand, summary_has_craft_callout,
    update_hero_kpi_slots,
};
use crate::ui::tooltip_content::{RichTooltip, explain_prop_chip};
use gtk4::prelude::*;
use gtk4::{Align, Box as GtkBox, Button, FlowBox, Label, Orientation, PolicyType};
use gtk4_layer_shell::LayerShell;
use std::borrow::Cow;
use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

const PLATE_VARIANTS: [&str; 5] = ["rare", "unique", "magic", "currency", "waystone"];
const DECISIONS: [&str; 5] = ["d-massive", "d-good", "d-analyze", "d-bad", "d-unusable"];

fn clear_flow_box(fb: &FlowBox) {
    while let Some(c) = fb.first_child() {
        fb.remove(&c);
    }
}

pub(super) fn tab_index(tab: ActiveTab) -> usize {
    match tab {
        ActiveTab::Summary => 0,
        ActiveTab::Breakdown => 1,
        ActiveTab::FullPob => 2,
        ActiveTab::Guide => 3,
        ActiveTab::Price => 4,
        ActiveTab::Craft => 5,
    }
}

pub(super) fn error_has_craft_tab(res: &ComparisonResult) -> bool {
    !res.price_only
        && res.waystone.is_none()
        && !crate::maps::is_tablet_or_relic(&res.candidate_raw)
        && !res.candidate_raw.is_empty()
        && !res.item_header.item_class.trim().is_empty()
}

pub(super) fn result_supports_drawer(
    res: &ComparisonResult,
    has_tablet_relic: bool,
    drawer: &str,
) -> bool {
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
pub(super) fn any_drawer_expanded_for(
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

/// Captures the exact subset of `res.price` that changes the `Summary` tab body
/// (SELL! callout banner visibility/text, or divine rate for breakage fix estimates),
/// allowing async `PriceUpdate`s to skip rebuilding `Summary` (~80%+ of items) when identical.
pub(super) fn summary_price_signature(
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

impl OverlayUi {
    /// Captures the active owner window for focus-loss auto-hide and clears stale focus-hide
    /// timers whenever presenting the overlay (item compare, Maps drawer, or RPC `set_drawer`).
    pub(super) fn prepare_for_present(
        st: &mut UiState,
        active_ctx: Option<focus_watch::FocusContext>,
    ) {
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
    }

    pub(crate) fn show_result(
        &self,
        res: ComparisonResult,
        price_gen: Option<Generation<PriceTag>>,
    ) {
        let (win, collapsed, had_pin, on_craft, doctor_req, keep_maps_open) = {
            let mut st = self.state.borrow_mut();
            let st = &mut *st;
            let active_ctx = st.focus.current_focus();
            let had_pin = super::resize::cancel_pending_resize_pin(st);
            if had_pin && st.ui_cfg.pos_x.is_some() && st.ui_cfg.pos_y.is_some() {
                let (x, y) = st.hud_origin.get();
                let _ = st.action_tx.send(UiAction::SetPosition { x, y });
            }
            Self::prepare_for_present(st, active_ctx);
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
                if let Some(id) = st.summary_profit_timer.take() {
                    id.remove();
                }
                st.summary_profit_screen = None;
                st.summary_profit_screened_key = None;
                st.summary_profit_gen = st.gens.summary_profit.invalidate();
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
                    *stored_raw != rc.candidate_raw || rc.price.as_ref().is_some_and(|p| !p.loading)
                });
                if clear_draft {
                    *draft = None;
                }
            }
            if !rc.candidate_raw.is_empty() {
                if let Some(req_gen) = price_gen {
                    record_price_generation(&mut st.price_generations, &rc.candidate_raw, req_gen);
                } else if rc.price.as_ref().is_some_and(|p| p.ok && !p.loading) {
                    let next_gen = st.gens.price.next();
                    record_price_generation(&mut st.price_generations, &rc.candidate_raw, next_gen);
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
            let same_as_latest = st.history.back().is_some_and(|prev| {
                !rc.candidate_raw.is_empty() && prev.candidate_raw == rc.candidate_raw
            });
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
            // Price-only cards always switch to ActiveTab::Price so Dump Queue & Price controls work.
            if rc.price_only {
                st.active_tab = ActiveTab::Price;
            } else if !st.pinned
                || (st.active_tab == ActiveTab::Price
                    && rc.price.is_none()
                    && (rc.waystone.is_some() || has_tr || is_err_item))
                || (st.active_tab == ActiveTab::Guide
                    && (rc.waystone.is_some() || has_tr || is_err_item))
                || (st.active_tab == ActiveTab::Craft
                    && (rc.waystone.is_some()
                        || has_tr
                        || (is_err_item && !error_has_craft_tab(&rc))))
            {
                st.active_tab = ActiveTab::Summary;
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
            (
                st.win.clone(),
                collapsed,
                had_pin,
                on_craft,
                doctor_req,
                keep_maps_open,
            )
        };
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
        if collapsed || had_pin {
            self.refresh_window_width_only();
        }
        if win.is_layer_window() {
            win.present();
        } else {
            win.set_visible(true);
        }
        if !on_craft && !keep_maps_open {
            self.maybe_schedule_summary_profit_screen(350);
        }
        self.reset_hide_timer();
    }

    pub(super) fn set_decision_class(st: &mut UiState, decision: Option<VisualDecision>) {
        if st.current_decision == decision {
            return;
        }
        for c in DECISIONS {
            st.card.remove_css_class(c);
            st.band.remove_css_class(c);
            st.badge_lbl.remove_css_class(c);
        }
        if let Some(d) = decision {
            let cls = format!("d-{}", d.as_str());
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
    fn set_rarity_class(
        st: &mut UiState,
        rarity: ItemRarity,
        plate_override: Option<&'static str>,
    ) {
        Self::set_plate_variant(
            st,
            plate_override.unwrap_or_else(|| plate_variant(rarity.as_str())),
        );
        let norm = if rarity.is_unique_like() {
            Some("unique")
        } else {
            match rarity {
                ItemRarity::Rare => Some("rare"),
                ItemRarity::Magic => Some("magic"),
                ItemRarity::Currency => Some("currency"),
                ItemRarity::Gem => Some("gem"),
                _ => None,
            }
        };
        if st.current_rarity.as_deref() == norm {
            return;
        }
        sync_exclusive_css_class(
            &st.title_lbl,
            &["unique", "rare", "magic", "currency", "gem"],
            norm,
        );
        sync_exclusive_css_class(
            &st.base_lbl,
            &["unique", "rare", "magic", "currency", "gem"],
            norm,
        );
        st.current_rarity = norm.map(str::to_string);
    }

    /// PoE 2 Trade header text: stacked `NAME` over `BASE TYPE` (two-line plate) or a single
    /// centered line; endcap filigree scales with the plate height and active UI scale.
    fn set_title_lines(st: &mut UiState, name: &str, base: Option<&str>) {
        if st.title_lbl.text().as_str() != name {
            st.title_lbl.set_text(name);
        }
        let base = base.map(str::trim).filter(|b| !b.is_empty());
        let has_base = base.is_some();
        if st.base_lbl.is_visible() != has_base {
            st.base_lbl.set_visible(has_base);
        }
        let base_str = base.unwrap_or("");
        if st.base_lbl.text().as_str() != base_str {
            st.base_lbl.set_text(base_str);
        }
        set_css_class(&st.plate, "plate-two-line", has_base);
        let base_px = if has_base {
            ENDCAP_PX_TWO_LINE
        } else {
            ENDCAP_PX_ONE_LINE
        };
        let px = scale_px(base_px, st.eff_scale, 22);
        if st.endcap_l.pixel_size() != px {
            st.endcap_l.set_pixel_size(px);
        }
        if st.endcap_r.pixel_size() != px {
            st.endcap_r.set_pixel_size(px);
        }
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

    pub(super) fn update_price_tab_sell_class(
        st: &UiState,
        res: &ComparisonResult,
        active_decision: Option<SlotDecision>,
    ) {
        let btn = &st.nav_tab_btns[4];
        let sell_thresh = res.sell_threshold_ex.unwrap_or(30.0);
        let is_sell = res.price.as_ref().is_some_and(|p| {
            is_sell_callout_threshold(res.price_only, active_decision, p, sell_thresh)
        });
        set_css_class(btn, "tab-price-sell", is_sell);
    }

    pub(super) fn update_craft_tab_worthy_class(st: &UiState, res: &ComparisonResult) {
        let btn = &st.nav_tab_btns[5];
        let worthy = if res.price_only || res.waystone.is_some() || !res.ok || res.slots.is_empty()
        {
            false
        } else {
            let idx = st.selected_slot.min(res.slots.len() - 1);
            let raw_eval = &res.slots[idx];
            let raw_decision = canonical_decision(raw_eval);
            let profit_sig = st
                .summary_profit_screen
                .as_ref()
                .filter(|(raw, _)| raw == &res.candidate_raw)
                .and_then(|(_, sig)| sig.as_ref());
            let cached_worth = st
                .craft_state
                .borrow()
                .report_for(&res.candidate_raw, &raw_eval.slot)
                .map(|rep| {
                    crate::craft::assess_build_craft_worth(
                        &rep.item,
                        &rep.base_hint,
                        !rep.next_moves.is_empty(),
                        Some(raw_decision.as_str()),
                        Some(raw_eval.deltas.dps_pct),
                        Some(raw_eval.deltas.ehp_pct),
                    )
                    .worth
                });
            summary_has_craft_callout(
                raw_eval,
                res.base_craft_hint.as_ref(),
                res.character.level,
                raw_decision.as_str(),
                profit_sig,
                cached_worth,
            )
        };
        set_css_class(btn, "tab-craft-worthy", worthy);
    }

    fn set_nav_active_idx(st: &UiState, active_idx: usize) {
        for (i, b) in st.nav_tab_btns.iter().enumerate() {
            set_css_class(b, "active", i == active_idx);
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

    pub(super) fn set_btn_label_if_changed(btn: &Button, text: &str) {
        if btn.label().as_deref() != Some(text) {
            btn.set_label(text);
        }
    }

    pub(super) fn configure_nav_single_tab(st: &UiState, first_label: &str) {
        st.nav_row.set_visible(true);
        Self::set_btn_label_if_changed(&st.nav_tab_btns[0], first_label);
        st.nav_tab_btns[0].set_visible(true);
        for b in &st.nav_tab_btns[1..] {
            b.set_visible(false);
        }
        st.nav_tab_btns[4].remove_css_class("tab-price-sell");
        st.nav_tab_btns[5].remove_css_class("tab-craft-worthy");
        st.nav_spacer.set_visible(false);
        st.nav_equip_btn.set_visible(false);
        Self::set_nav_active_idx(st, 0);
    }

    pub(super) fn configure_nav_two_tab(st: &UiState, first_label: &str, active_tab: ActiveTab) {
        st.nav_row.set_visible(true);
        Self::set_btn_label_if_changed(&st.nav_tab_btns[0], first_label);
        st.nav_tab_btns[0].set_visible(true);
        st.nav_tab_btns[1].set_visible(false);
        st.nav_tab_btns[2].set_visible(false);
        st.nav_tab_btns[3].set_visible(false);
        st.nav_tab_btns[4].set_visible(true);
        st.nav_tab_btns[4].remove_css_class("tab-price-sell");
        st.nav_tab_btns[5].set_visible(false);
        st.nav_tab_btns[5].remove_css_class("tab-craft-worthy");
        st.nav_spacer.set_visible(false);
        st.nav_equip_btn.set_visible(false);
        Self::set_nav_active_classes(st, active_tab, true);
    }

    pub(super) fn configure_nav_error(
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

    pub(super) fn configure_nav_price_only(st: &UiState, show_nav: bool) {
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
        st.nav_tab_btns[5].remove_css_class("tab-craft-worthy");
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
        set_css_class(&st.nav_tab_btns[4], "tab-price-sell", is_sell);
        Self::set_nav_active_classes(st, active_tab, false);

        st.nav_spacer.set_visible(true);
        st.nav_equip_btn.set_visible(true);
        Self::set_btn_label_if_changed(&st.nav_equip_btn, eq_label);
        st.nav_equip_btn.set_sensitive(eq_sensitive);
        sync_exclusive_css_class(&st.nav_equip_btn, &["primary", "done"], eq_class);
    }

    pub(super) fn clear_tab_panels(st: &mut UiState) {
        clear_box(&st.body_box);
        st.tab_panels = [None, None, None, None, None, None];
        st.tab_has_entries = [false; 6];
        st.maps_panel = None;
        st.maps_handles = None;
        st.has_editable_entries = false;
    }

    pub(super) fn invalidate_tab_panel(st: &mut UiState, idx: usize) {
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
    pub(super) fn render_body_only(&self) {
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
                        &st.cdn_warm,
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
                        &st.cdn_warm,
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
                    &st.cdn_warm,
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
                        &st.cdn_warm,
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
                let effective_eval: Cow<'_, SlotEvaluation> = if let Some((ref a_res, a_slot_idx)) =
                    baseline_a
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
                        Cow::Owned(diff_eval_vs_baseline(raw_eval, eval_a, &a_name))
                    } else {
                        Cow::Borrowed(raw_eval)
                    }
                } else {
                    Cow::Borrowed(raw_eval)
                };
                let eval = effective_eval.as_ref();
                let raw_decision = canonical_decision(raw_eval);
                let raw_sell_decision = sell_decision_of(raw_eval);
                let summary_profit = st
                    .summary_profit_screen
                    .as_ref()
                    .filter(|(raw, _)| raw == &res.candidate_raw)
                    .and_then(|(_, sig)| sig.clone());
                let cached_craft_worth = craft_state
                    .borrow()
                    .report_for(&res.candidate_raw, &raw_eval.slot)
                    .map(|rep| {
                        crate::craft::assess_build_craft_worth(
                            &rep.item,
                            &rep.base_hint,
                            !rep.next_moves.is_empty(),
                            Some(raw_decision.as_str()),
                            Some(raw_eval.deltas.dps_pct),
                            Some(raw_eval.deltas.ehp_pct),
                        )
                        .worth
                    });

                match active_tab {
                    ActiveTab::Summary => {
                        build_summary_body(
                            &panel,
                            eval,
                            res.character.level,
                            raw_decision.as_str(),
                            res.item_demand.as_ref(),
                            res.base_craft_hint.as_ref(),
                            summary_profit.as_ref(),
                            cached_craft_worth,
                            tr_opt.as_ref(),
                            raw_sell_decision,
                            res.price.as_ref(),
                            res.sell_threshold_ex.unwrap_or(30.0),
                            res.sell_hint.as_deref(),
                            compact,
                            self.clone(),
                            &tips,
                            eff_scale,
                            &st.cdn_warm,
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
                        &st.cdn_warm,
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

    pub(super) fn update_price_pill(
        st: &mut UiState,
        res: &ComparisonResult,
        active_decision: Option<SlotDecision>,
    ) {
        let title_max_chars = if res.price.is_some() { 22 } else { 34 };
        st.title_lbl.set_max_width_chars(title_max_chars);
        st.base_lbl.set_max_width_chars(title_max_chars);
        let Some(p) = &res.price else {
            st.price_pill_btn.set_visible(false);
            return;
        };

        st.price_pill_btn.set_visible(true);
        st.price_pill_warn.set_visible(false);

        let sell_thresh = res.sell_threshold_ex.unwrap_or(30.0);
        let is_sell = is_sell_callout_threshold(res.price_only, active_decision, p, sell_thresh);
        let offline_est = is_offline_estimate(p);
        let pill_txt = format_price_pill_text(p, is_sell);

        let cert_icon = |level: PriceCertainty| match level {
            PriceCertainty::High => ICON_CERT_GREEN,
            PriceCertainty::Moderate => ICON_CERT_YELLOW,
            PriceCertainty::Weak => ICON_CERT_ORANGE,
            PriceCertainty::Dead => ICON_CERT_RED,
        };

        if p.loading {
            set_css_class(&st.price_pill_btn, "price-loading", true);
            set_css_class(&st.price_pill_btn, "price-offline", offline_est);
            set_css_class(&st.price_pill_btn, "price-sell", false);
            set_css_class(&st.price_pill_btn, "price-miss", false);
            if p.ok && p.fair_ex.is_finite() && p.fair_ex > 0.0 {
                set_currency_orb(
                    &st.price_pill_icon,
                    p.fair_ex,
                    p.divine_ex_rate,
                    &st.cdn_warm,
                );
                // While refreshing live comps, never keep a stale Green checkmark from a prior
                // quote: cap the preliminary pill indicator at Yellow/Orange/Red.
                let cert = classify_price_certainty(p);
                let loading_level = if cert.level == PriceCertainty::High {
                    PriceCertainty::Moderate
                } else {
                    cert.level
                };
                set_icon(&st.price_pill_warn, cert_icon(loading_level));
                st.price_pill_warn.set_visible(true);
            } else {
                set_icon(&st.price_pill_icon, ICON_PRICE);
            }
            if st.price_pill_lbl.text().as_str() != pill_txt {
                st.price_pill_lbl.set_text(&pill_txt);
            }
            return;
        }

        if is_rate_limited_price(p) {
            set_css_class(&st.price_pill_btn, "price-loading", false);
            set_css_class(&st.price_pill_btn, "price-offline", false);
            set_css_class(&st.price_pill_btn, "price-sell", false);
            set_css_class(&st.price_pill_btn, "price-miss", true);
            set_icon(&st.price_pill_icon, ICON_PRICE);
            set_icon(&st.price_pill_warn, ICON_CERT_ORANGE);
            st.price_pill_warn.set_visible(true);
            if st.price_pill_lbl.text().as_str() != pill_txt {
                st.price_pill_lbl.set_text(&pill_txt);
            }
        } else if p.ok {
            let cert = classify_price_certainty(p);
            set_icon(&st.price_pill_warn, cert_icon(cert.level));
            st.price_pill_warn.set_visible(true);
            set_currency_orb(
                &st.price_pill_icon,
                p.fair_ex,
                p.divine_ex_rate,
                &st.cdn_warm,
            );

            set_css_class(&st.price_pill_btn, "price-loading", false);
            set_css_class(&st.price_pill_btn, "price-miss", false);
            set_css_class(&st.price_pill_btn, "price-offline", offline_est);
            set_css_class(&st.price_pill_btn, "price-sell", is_sell);
            if st.price_pill_lbl.text().as_str() != pill_txt {
                st.price_pill_lbl.set_text(&pill_txt);
            }
        } else {
            set_css_class(&st.price_pill_btn, "price-loading", false);
            set_css_class(&st.price_pill_btn, "price-offline", false);
            set_css_class(&st.price_pill_btn, "price-sell", false);
            set_css_class(&st.price_pill_btn, "price-miss", true);
            set_icon(&st.price_pill_icon, ICON_PRICE);
            set_icon(&st.price_pill_warn, ICON_CERT_RED);
            st.price_pill_warn.set_visible(true);
            st.price_pill_lbl.set_text(&pill_txt);
        }
    }

    /// Detects when the hovered item is already equipped in `eval.slot` (matching item name and zero
    /// combat/stat delta) so we show `✓ EQUIPPED` instead of `⇄ SIDEGRADE` + `replaces <same item>`.
    fn is_already_equipped_item(res: &ComparisonResult, eval: &SlotEvaluation) -> bool {
        if eval.simulated_socket || eval.unequips_offhand.is_some() {
            return false;
        }
        let eq = eval.equipped_name.trim();
        if eq.is_empty() || eq == "(empty)" {
            return false;
        }
        let d = &eval.deltas;
        if d.dps_delta.abs() >= 0.05
            || d.ehp.abs() >= 0.5
            || d.life.abs() >= 0.5
            || d.es.abs() >= 0.5
            || d.armour.abs() >= 0.5
            || d.evasion.abs() >= 0.5
            || d.fire_res.abs() >= 0.5
            || d.cold_res.abs() >= 0.5
            || d.light_res.abs() >= 0.5
            || d.chaos_res.abs() >= 0.5
            || d.spirit.abs() >= 0.5
            || d.str_delta.abs() >= 0.5
            || d.dex_delta.abs() >= 0.5
            || d.int_delta.abs() >= 0.5
            || d.move_speed_pct.abs() >= 0.5
            || (d.new_rarity_pct - d.old_rarity_pct).abs() >= 0.5
        {
            return false;
        }
        let (name, base) = item_title_lines(res);
        let expected = match base {
            Some(ref b) => format!("{name}, {b}"),
            None => name.clone(),
        };
        eq.eq_ignore_ascii_case(&expected) || eq.eq_ignore_ascii_case(&name)
    }

    /// Only surface sync status in the compact bottom footer when it carries actionable info
    /// (errors, un-synced warning, or a recent Equip action), avoiding permanent duplicate character
    /// telemetry like `Synced The_Wall____ (Lv 29) via rpc`.
    fn actionable_footer_sync(raw_status: &str) -> Option<&str> {
        let s = raw_status.trim();
        if s.is_empty() || s.starts_with("Synced ") || s == "Synced" {
            None
        } else {
            Some(s)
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
            let mut parts: Vec<String> = Vec::new();
            if let Some(p) = &res.price {
                if !p.league.is_empty() {
                    parts.push(p.league.clone());
                }
                if p.divine_ex_rate.is_finite() && p.divine_ex_rate > 0.0 {
                    parts.push(format!("1 Div ≈ {:.0} Ex", p.divine_ex_rate.round()));
                }
            }
            if parts.is_empty() {
                parts.push("Market".to_string());
            }
            st.footer_lbl.set_text(&parts.join(" · "));
        } else if res.build_name.is_empty() && res.character.level == 0 {
            let sync_txt = Self::actionable_footer_sync(&res.sync_info.last_sync_status)
                .map(|s| format!(" · {s}"))
                .unwrap_or_default();
            st.footer_lbl
                .set_text(&format!("Ctrl+C any item to retry{sync_txt}"));
        } else {
            let class_lbl = match res.character.ascend_class_name.as_deref() {
                Some(a) if !a.is_empty() && a != "None" => a,
                _ => &res.character.class_name,
            };
            let preset_lbl = crate::ui::tabs::format_preset_display_name(&res.preset_name);
            let sync_txt = Self::actionable_footer_sync(&res.sync_info.last_sync_status)
                .map(|s| format!(" · {s}"))
                .unwrap_or_default();
            st.footer_lbl.set_text(&format!(
                "{} · Lv {} {class_lbl} · {preset_lbl}{sync_txt}",
                res.build_name, res.character.level
            ));
        }
    }

    pub(super) fn render_selected(&self) {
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
        st.divider_widget
            .set_visible(!crate::ui::theme::is_t3_theme(&st.ui_cfg));
        st.kpi_box.set_visible(true);
        st.hero_kpi_box.set_visible(false);
        Self::clear_maps_panel(&mut st);

        // Sync button reflects live syncing state (icon-only; never clobber in-flight indicator)
        set_css_class(&st.sync_btn, "active", syncing);
        st.sync_btn.set_sensitive(!syncing);

        // VS baseline button state
        set_css_class(&st.vs_btn, "vs-active", baseline_a.is_some());
        let vs_txt = if baseline_a.is_some() { "VS ★" } else { "VS" };
        if st.vs_lbl.text().as_str() != vs_txt {
            st.vs_lbl.set_text(vs_txt);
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
            let ws_dec = match ws.decision {
                SlotDecision::Good => VisualDecision::Good,
                SlotDecision::Analyze => VisualDecision::Analyze,
                SlotDecision::Bad => VisualDecision::Bad,
                SlotDecision::Unusable | SlotDecision::Unspecified => VisualDecision::Unusable,
            };
            Self::set_decision_class(&mut st, Some(ws_dec));
            let ws_badge = match (ws_dec, ws.verdict.as_str()) {
                (VisualDecision::Good, v) => format!("▲ {v}"),
                (VisualDecision::Analyze, v) => format!("◆ {v}"),
                (_, v) => format!("✕ {v}"),
            };
            st.badge_lbl.set_text(&ws_badge);
            let ws_hint = match ws_dec {
                VisualDecision::Good => "safe map",
                VisualDecision::Analyze => "check mods",
                _ => "reroll",
            };
            st.hint_lbl.set_text(ws_hint);
            st.hint_lbl.set_visible(true);
            st.slot_lbl.set_visible(true);
            st.slot_lbl.set_text(&format!("T{} WAYSTONE", ws.tier));
            st.vs_btn.set_visible(baseline_a.is_some());

            let ws_title = if !ws.name.is_empty() {
                ws.name.clone()
            } else {
                item_display_name(&res)
            };
            Self::set_title_lines(&mut st, &ws_title, None);
            Self::set_rarity_class(&mut st, res.item_header.rarity, Some("waystone"));
            Self::update_price_pill(&mut st, &res, None);

            let ws_props = vec![
                format!("Area Lv {}", ws.area_level),
                format!("Rarity +{}%", ws.item_rarity_pct),
                format!("Pack +{}%", ws.pack_size_pct),
                format!("Drop +{}%", ws.waystone_drop_pct),
            ];
            Self::set_prop_chips(&st, &ws_props);

            st.sub_lbl.remove_css_class("vs-diff");
            st.sub_lbl.set_visible(false);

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
                        &st.cdn_warm,
                    ),
                )
            } else {
                build_waystone_body(&panel, ws, compact, &tips, scroll_max_h);
                (0, false)
            };
            Self::mount_tab_panel(&mut st, pidx, panel, has_entries);

            Self::render_footer(&mut st, &res, status_override);
            st.chrome_rendered = true;
            let (win, hovered, has_entries) = (st.win.clone(), st.hovered, st.has_editable_entries);
            drop(st);
            Self::apply_layer_keyboard_mode(&win, hovered, has_entries);
            return;
        }

        // ── Instant Precursor Tablet / Sekhema Relic Scanner Card ──
        let tr_opt = st.tablet_relic_for(&res);
        if let Some(ref tr) = tr_opt
            && res.slots.is_empty()
        {
            let tr_dec = match tr.tier {
                TabletTier::S => VisualDecision::Massive,
                TabletTier::A => VisualDecision::Good,
                TabletTier::B => VisualDecision::Analyze,
                TabletTier::C => VisualDecision::Bad,
            };
            Self::set_decision_class(&mut st, Some(tr_dec));
            st.badge_lbl
                .set_text(&format!("{}-TIER · {}", tr.tier, tr.verdict));
            st.hint_lbl
                .set_text(&format!("score {}/100", tr.juice_score));
            st.hint_lbl.set_visible(true);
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
            Self::set_rarity_class(&mut st, tr.rarity, Some("waystone"));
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
            st.sub_lbl.set_visible(false);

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
                        &st.cdn_warm,
                    ),
                )
            } else {
                build_tablet_relic_body(&panel, tr, div_rate, compact, &tips);
                (0, false)
            };
            Self::mount_tab_panel(&mut st, pidx, panel, has_entries);

            Self::render_footer(&mut st, &res, status_override);
            st.chrome_rendered = true;
            let (win, hovered, has_entries) = (st.win.clone(), st.hovered, st.has_editable_entries);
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
            Self::set_decision_class(
                &mut st,
                Some(if valuable {
                    VisualDecision::Good
                } else {
                    VisualDecision::Analyze
                }),
            );
            st.badge_lbl.set_text("MARKET");
            let hint_txt = match &res.price {
                Some(p) if p.loading => "pricing…",
                Some(p) if p.ok && valuable => "valuable",
                Some(p) if p.ok => "market price",
                Some(_) => "check trade",
                None => "market",
            };
            st.hint_lbl.set_text(hint_txt);
            st.hint_lbl.set_visible(!hint_txt.is_empty());

            let cat = if !res.item_header.item_class.trim().is_empty() {
                res.item_header.item_class.trim().to_uppercase()
            } else if res.item_header.rarity != ItemRarity::Unknown {
                res.item_header.rarity.as_str().to_uppercase()
            } else if let Some(p) = &res.price
                && p.rarity != ItemRarity::Unknown
            {
                p.rarity.as_str().to_uppercase()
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

            let rarity = if res.item_header.rarity != ItemRarity::Unknown {
                res.item_header.rarity
            } else {
                res.price.as_ref().map_or(ItemRarity::Unknown, |p| p.rarity)
            };
            let rarity_str = rarity.as_str();
            Self::set_rarity_class(&mut st, rarity, None);
            Self::update_price_pill(&mut st, &res, None);

            let mut prop_parts: Vec<String> = Vec::new();
            if !rarity_str.is_empty() {
                prop_parts.push(rarity_str.to_string());
            }
            if !res.item_header.item_class.is_empty()
                && !res.item_header.item_class.eq_ignore_ascii_case(rarity_str)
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
                Some(p) if p.loading => "Checking live PoE 2 market rates…".to_string(),
                Some(p) if p.ok => String::new(),
                Some(p) => p
                    .error
                    .clone()
                    .unwrap_or_else(|| "No market listings found".to_string()),
                None => String::new(),
            };
            st.sub_lbl.set_visible(!sub_txt.is_empty());
            st.sub_lbl.set_text(&sub_txt);

            clear_flow_box(&st.slot_tabs_box);
            st.slot_tabs_wrap.set_visible(false);
            clear_box(&st.blockers_box);
            st.blockers_box.set_visible(false);

            clear_box(&st.kpi_box);
            if let Some(p) = &res.price {
                build_price_kpis(&st.kpi_box, p, &tips, eff_scale, &st.cdn_warm);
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
                &st.cdn_warm,
            );
            Self::mount_tab_panel(&mut st, 4, panel, has_entries);

            Self::render_footer(&mut st, &res, status_override);
            st.chrome_rendered = true;
            let (win, hovered, has_entries) = (st.win.clone(), st.hovered, st.has_editable_entries);
            drop(st);
            Self::apply_layer_keyboard_mode(&win, hovered, has_entries);
            return;
        }

        // ── Error fallback ──
        if !res.ok || res.slots.is_empty() {
            Self::set_decision_class(&mut st, Some(VisualDecision::Unusable));
            Self::set_rarity_class(&mut st, ItemRarity::Unknown, None);
            Self::update_price_pill(&mut st, &res, None);
            st.badge_lbl.set_text("PoB 2 ERROR");
            st.hint_lbl.set_text("");
            st.hint_lbl.set_visible(false);
            st.slot_lbl.set_visible(false);
            st.vs_btn.set_visible(baseline_a.is_some());
            Self::set_title_lines(&mut st, "Could not compare item", None);
            Self::set_prop_chips(&st, &[]);
            st.sub_lbl.remove_css_class("vs-diff");
            st.sub_lbl.set_visible(true);
            st.sub_lbl.set_text(
                res.error
                    .as_deref()
                    .unwrap_or("Unable to evaluate this item"),
            );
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
                        &st.cdn_warm,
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
            let (win, hovered, has_entries) = (st.win.clone(), st.hovered, st.has_editable_entries);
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

        let already_equipped =
            matches!(vs_mode, VsMode::None) && Self::is_already_equipped_item(&res, eval);

        // ── 1. Verdict band (PoB-Mechanics Multi-Axis Tiering when available) ──
        if matches!(vs_mode, VsMode::Active { .. }) {
            let vs_dec = decision_of(eval);
            Self::set_decision_class(&mut st, Some(VisualDecision::from_slot(vs_dec)));
            st.badge_lbl.set_text(&eval.badge);
            let vs_hint = match vs_dec {
                SlotDecision::Good => "B beats A",
                SlotDecision::Analyze => "close vs A",
                SlotDecision::Bad => "keep A",
                _ => "",
            };
            st.hint_lbl.set_text(vs_hint);
            st.hint_lbl.set_visible(!vs_hint.is_empty());
        } else if already_equipped {
            Self::set_decision_class(&mut st, None);
            st.badge_lbl.set_text("✓ EQUIPPED");
            st.hint_lbl.set_text("");
            st.hint_lbl.set_visible(false);
        } else if let Some(tr) = &eval.tier_report {
            let vis_dec = visual_decision(eval);
            Self::set_decision_class(&mut st, Some(vis_dec));
            st.badge_lbl.set_text(&tr.label);
            let note_txt = if tr.label.starts_with('🔒') {
                "stash for later"
            } else {
                ""
            };
            st.hint_lbl.set_text(note_txt);
            st.hint_lbl.set_visible(!note_txt.is_empty());
        } else {
            let dec = decision_of(eval);
            Self::set_decision_class(&mut st, Some(VisualDecision::from_slot(dec)));
            st.badge_lbl.set_text(&eval.badge);
            st.hint_lbl.set_text("");
            st.hint_lbl.set_visible(false);
        }
        // Drop duplicate slot badge from verdict-band on equipment cards (Equip <Slot> right below states the slot)
        let hide_doctor_chrome =
            active_tab == ActiveTab::Guide && build_doctor_state.borrow().expanded;
        st.slot_lbl.set_visible(false);
        st.slot_lbl.set_text(&eval.slot.to_uppercase());

        // ── 2. Item identity (rarity colored, PoE 2 Trade tooltip header) ──
        let (title_name, title_base) = item_title_lines(&res);
        Self::set_title_lines(&mut st, &title_name, title_base.as_deref());
        Self::set_rarity_class(&mut st, res.item_header.rarity, None);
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
            && (p.total_dps >= 1.0 || p.armour >= 1.0 || p.evasion >= 1.0 || p.energy_shield >= 1.0)
        {
            prop_parts.push("Q0".to_string());
        }
        if p.item_level > 0 {
            prop_parts.push(format!("iLv {}", p.item_level));
        }
        if p.corrupted {
            prop_parts.push("Corrupted".to_string());
        }
        if already_equipped {
            prop_parts.push("Equipped".to_string());
        }
        Self::set_prop_chips(&st, &prop_parts);

        let extra_sub: Option<String> = if eval.simulated_socket {
            Some("Simulated Jewel socket (none allocated yet)".to_string())
        } else if let Some(off) = eval.unequips_offhand.as_deref() {
            Some(format!("Unequips offhand: {off}"))
        } else if matches!(eval.equipped_name.as_str(), "" | "(empty)") {
            Some("Empty slot".to_string())
        } else {
            None
        };
        match &vs_mode {
            VsMode::Active { a_name, .. } => {
                st.sub_lbl.add_css_class("vs-diff");
                st.sub_lbl.set_text(&format!("vs {a_name} (B − A)"));
                st.sub_lbl.set_visible(true);
            }
            VsMode::Incompatible { a_slot, a_family } => {
                st.sub_lbl.remove_css_class("vs-diff");
                st.sub_lbl.set_text(&format!(
                    "Pinned A ({a_slot}): copy another {a_family} to compare"
                ));
                st.sub_lbl.set_visible(true);
            }
            VsMode::None => {
                st.sub_lbl.remove_css_class("vs-diff");
                if let Some(txt) = extra_sub {
                    st.sub_lbl.set_text(&txt);
                    st.sub_lbl.set_visible(true);
                } else {
                    st.sub_lbl.set_text("");
                    st.sub_lbl.set_visible(false);
                }
            }
        }

        // ── 3. Multi-slot switcher ──
        clear_flow_box(&st.slot_tabs_box);
        if res.slots.len() > 1 {
            if res.slots.len() <= 4 {
                st.slot_tabs_wrap
                    .set_policy(PolicyType::Never, PolicyType::Never);
                st.slot_tabs_box.set_halign(Align::Start);
            } else {
                st.slot_tabs_wrap
                    .set_policy(PolicyType::Never, PolicyType::Automatic);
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
                        format!(
                            "Equip preview for **{}**. ★ marks the strongest slot for your build.",
                            s.slot
                        ),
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
                l.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
                l.set_max_width_chars(54);
                l.add_css_class("blocker");
                if hard {
                    l.add_css_class("hard");
                }
                tips.attach(
                    &l,
                    RichTooltip::new(
                        if hard { "Equip Blocker" } else { "Build Warning" },
                        "defense",
                        if hard {
                            "Cannot equip or use this item yet due to a missing level, [[attributes]], weapon, or [[spirit]] requirement."
                        } else {
                            "Equipping this item triggers a defense or resource warning, such as dropping below [[resistance_cap|Resistance Cap]] or overflowing [[spirit]]."
                        },
                    )
                    .section(if hard { "Blocked By" } else { "Warning" }, &txt)
                    .note(if hard {
                        "Fix the requirement via passive travel nodes, runes, or gear before equipping."
                    } else {
                        "Check [[build_breakage|Breakage Fixes]] or runes to cover the gap safely."
                    })
                    .keywords(&["attributes", "resistance_cap", "spirit", "build_breakage"]),
                );
                st.blockers_box.append(&l);
            }
        }

        // ── 5. KPI strip (persistent in-place HeroKpiSlots — zero widget teardown / SlotEvaluation clone) ──
        clear_box(&st.kpi_box);
        st.kpi_box.set_visible(false);
        st.hero_kpi_box.set_visible(true);
        update_hero_kpi_slots(&st.hero_kpi_slots, eval);

        // ── 6. Tabs + Equip (in-place update on persistent buttons) ──
        let sell_thresh = res.sell_threshold_ex.unwrap_or(30.0);
        let is_sell = res
            .price
            .as_ref()
            .is_some_and(|p| is_sell_callout_threshold(false, raw_sell_decision, p, sell_thresh));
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
        let is_equipped_here = already_equipped
            || (!eval.simulated_socket && equipped_slot.as_deref() == Some(eval.slot.as_str()));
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
        } else if raw_decision == VisualDecision::Good {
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
        Self::update_craft_tab_worthy_class(&st, &res);

        let summary_profit = st
            .summary_profit_screen
            .as_ref()
            .filter(|(raw, _)| raw == &res.candidate_raw)
            .and_then(|(_, sig)| sig.clone());
        let cached_craft_worth = craft_state
            .borrow()
            .report_for(&res.candidate_raw, &raw_eval.slot)
            .map(|rep| {
                crate::craft::assess_build_craft_worth(
                    &rep.item,
                    &rep.base_hint,
                    !rep.next_moves.is_empty(),
                    Some(raw_decision.as_str()),
                    Some(raw_eval.deltas.dps_pct),
                    Some(raw_eval.deltas.ehp_pct),
                )
                .worth
            });

        // ── 7. Body ──
        Self::clear_tab_panels(&mut st);
        let panel = GtkBox::new(Orientation::Vertical, 3);
        let has_entries = match active_tab {
            ActiveTab::Summary => {
                build_summary_body(
                    &panel,
                    eval,
                    res.character.level,
                    raw_decision.as_str(),
                    res.item_demand.as_ref(),
                    res.base_craft_hint.as_ref(),
                    summary_profit.as_ref(),
                    cached_craft_worth,
                    tr_opt.as_ref(),
                    raw_sell_decision,
                    res.price.as_ref(),
                    res.sell_threshold_ex.unwrap_or(30.0),
                    res.sell_hint.as_deref(),
                    compact,
                    self.clone(),
                    &tips,
                    eff_scale,
                    &st.cdn_warm,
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
                &st.cdn_warm,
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

pub(super) fn should_use_on_demand_keyboard(
    is_visible: bool,
    hovered: bool,
    has_editable_entries: bool,
) -> bool {
    is_visible && hovered && has_editable_entries
}

pub(super) fn record_price_generation(
    gens: &mut HashMap<String, Generation<PriceTag>>,
    candidate_raw: &str,
    generation: Generation<PriceTag>,
) {
    if candidate_raw.is_empty() || generation.is_zero() {
        return;
    }
    let entry = gens
        .entry(candidate_raw.to_string())
        .or_insert(Generation::ZERO);
    if generation > *entry {
        *entry = generation;
    }
}

pub(super) fn should_accept_price_event(
    gens: &HashMap<String, Generation<PriceTag>>,
    candidate_raw: &str,
    generation: Generation<PriceTag>,
) -> bool {
    if generation.is_zero() {
        return true;
    }
    gens.get(candidate_raw)
        .is_none_or(|&latest| generation >= latest)
}

pub(super) fn prune_price_generations(
    gens: &mut HashMap<String, Generation<PriceTag>>,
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

pub(super) fn guide_progress_differs(
    old: Option<&GuideProgress>,
    new: Option<&GuideProgress>,
) -> bool {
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
pub(super) fn apply_guide_update_to_history(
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
pub(super) fn apply_archetype_update_to_history(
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
            (x.is_nan() && y.is_nan()) || (x.is_finite() && y.is_finite() && (x - y).abs() < 1e-6)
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
pub(super) fn reconcile_wallet_update(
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
pub(super) fn clear_other_history_loading(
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
pub(super) fn cancel_loading_for_candidate(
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
