use super::render::{
    apply_archetype_update_to_history, apply_guide_update_to_history, cancel_loading_for_candidate,
    clear_other_history_loading, error_has_craft_tab, guide_progress_differs,
    prune_price_generations, reconcile_wallet_update, record_price_generation,
    result_supports_drawer, should_accept_price_event, summary_price_signature,
};
use super::{ALL_TABS, ActiveTab, OverlayUi, UiAction, UiState};
use crate::craft::{BudgetMode, WalletState, WalletValuationMode};
use crate::maps::{BuildRegexContext, MapSessionSnapshot, RegexMode, TabletRelicReport};
use crate::runtime::{
    BenchPobTag, CraftPlanTag, CraftTag, DoctorTag, Generation, PriceTag, ProfitVerifyTag,
    SummaryProfitTag,
};
use crate::types::{
    BuildDoctorReport, ComparisonResult, GuideItemMatch, GuideProgress, PriceEstimate,
    PriceQueryOptions,
};
use crate::ui::craft_tab::{
    self, CraftMoveGoal, CraftPoolFilter, CraftSubTab, compute_expanded_scroll_max_height,
};
use crate::ui::format::{
    DEEP_TAB_MAX_H, VisualDecision, canonical_decision, item_display_name, sell_decision_of,
};
use crate::ui::maps_drawer::build_maps_drawer;
use crate::ui::scaling::scaled_scroll_max_height;
use crate::ui::tabs::{DumpQueueSort, format_preset_display_name};
use gtk4::prelude::*;
use gtk4::{Box as GtkBox, Orientation};
use gtk4_layer_shell::LayerShell;
use std::rc::Rc;

impl OverlayUi {
    pub(crate) fn toggle_craft_expand(&self) {
        let (now_expanded, has_current) = {
            let mut st = self.state.borrow_mut();
            if !st.win.is_visible() || st.active_tab != ActiveTab::Craft {
                return;
            }
            let next = {
                let mut cs = st.craft_state.borrow_mut();
                cs.expanded = !cs.expanded;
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
            self.ensure_craft_report_requested();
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

    pub(crate) fn show_build_doctor_report(
        &self,
        generation: Generation<DoctorTag>,
        report: BuildDoctorReport,
    ) {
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
    pub(crate) fn clear_doctor_loading(&self, generation: Generation<DoctorTag>) {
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

    /// Forces a fresh Build Doctor audit (invalidate + re-request) from the drawer's Refresh/Retry controls.
    pub(crate) fn request_refresh_build_doctor(&self) {
        let req = {
            let mut st = self.state.borrow_mut();
            let g = {
                let mut ds = st.build_doctor_state.borrow_mut();
                ds.invalidate();
                ds.begin_request_if_needed()
            };
            Self::invalidate_tab_panel(&mut st, 3);
            g.map(|gen_id| (st.action_tx.clone(), gen_id))
        };
        if let Some((tx, generation)) = req {
            let _ = tx.send(UiAction::RequestBuildDoctor { generation });
        }
        self.render_body_only();
        self.reset_hide_timer();
    }

    pub(crate) fn toggle_price_queue_expand(&self) {
        let (now_expanded, has_current) = {
            let mut st = self.state.borrow_mut();
            let is_price_only = st.current_result.as_ref().is_some_and(|r| r.price_only);
            if !st.win.is_visible() || (st.active_tab != ActiveTab::Price && !is_price_only) {
                return;
            }
            if is_price_only {
                st.active_tab = ActiveTab::Price;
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
            let active_ctx = st.focus.current_focus();
            let next = {
                let mut ms = st.maps_state.borrow_mut();
                ms.open = !ms.open;
                ms.open
            };
            if next {
                Self::prepare_for_present(&mut st, active_ctx);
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
                let (has_cur, collapsed, on_craft) = {
                    let mut st = self.state.borrow_mut();
                    let c = Self::collapse_all_drawers_in_state(&mut st);
                    (
                        st.current_result.is_some(),
                        c,
                        st.active_tab == ActiveTab::Craft,
                    )
                };
                if has_cur {
                    if on_craft {
                        self.ensure_craft_report_requested();
                    }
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
                    let (tx, win) = {
                        let mut st = self.state.borrow_mut();
                        let active_ctx = st.focus.current_focus();
                        Self::prepare_for_present(&mut st, active_ctx);
                        (st.action_tx.clone(), st.win.clone())
                    };
                    let _ = tx.send(UiAction::RequestMapSession);
                    self.refresh_window_width_only();
                    self.render_maps_drawer_view();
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
                    let active_ctx = st.focus.current_focus();
                    let supported = st.current_result.as_ref().is_some_and(|r| {
                        result_supports_drawer(r, st.tablet_relic_for(r).is_some(), "craft")
                    });
                    if !supported {
                        None
                    } else {
                        Self::prepare_for_present(&mut st, active_ctx);
                        let _ = Self::collapse_all_drawers_in_state(&mut st);
                        st.active_tab = ActiveTab::Craft;
                        {
                            let mut cs = st.craft_state.borrow_mut();
                            cs.expanded = true;
                            if let Some(ref sub) = st_low {
                                match sub.as_str() {
                                    "compact" | "compact_build" => {
                                        cs.expanded = false;
                                        cs.move_goal = CraftMoveGoal::ForMyBuild;
                                    }
                                    "compact_profit" => {
                                        cs.expanded = false;
                                        cs.move_goal = CraftMoveGoal::ForProfit;
                                    }
                                    "plan" | "plan_solve" | "audit" => {
                                        cs.sub_tab = CraftSubTab::PlanAndRisk;
                                    }
                                    "plan_build" => {
                                        cs.sub_tab = CraftSubTab::PlanAndRisk;
                                        cs.move_goal = CraftMoveGoal::ForMyBuild;
                                    }
                                    "plan_profit" => {
                                        cs.sub_tab = CraftSubTab::PlanAndRisk;
                                        cs.move_goal = CraftMoveGoal::ForProfit;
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
                    let active_ctx = st.focus.current_focus();
                    let supported = st.current_result.as_ref().is_some_and(|r| {
                        result_supports_drawer(r, st.tablet_relic_for(r).is_some(), "doctor")
                    });
                    if !supported {
                        None
                    } else {
                        Self::prepare_for_present(&mut st, active_ctx);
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
                    let active_ctx = st.focus.current_focus();
                    let supported = st.current_result.as_ref().is_some_and(|r| {
                        result_supports_drawer(r, st.tablet_relic_for(r).is_some(), "queue")
                    });
                    if !supported {
                        None
                    } else {
                        Self::prepare_for_present(&mut st, active_ctx);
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

    pub(super) fn render_maps_drawer_view(&self) {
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
            let maps_scroll_h =
                compute_expanded_scroll_max_height(scroll_max_h, eff_scale, st.mon_metrics).max(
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
            st.slot_lbl.set_visible(false);
            st.vs_btn.set_visible(false);
            st.hist_prev_btn.set_visible(false);
            st.hist_lbl.set_visible(false);
            st.hist_next_btn.set_visible(false);

            if let Some(cur) = st.current_result.clone() {
                let tr_opt = st.tablet_relic_for(&cur);
                if !cur.price_only && cur.waystone.is_none() && cur.ok && !cur.slots.is_empty() {
                    Self::set_btn_label_if_changed(&st.nav_tab_btns[0], "Summary");
                    st.nav_row.set_visible(true);
                    for b in &st.nav_tab_btns {
                        b.set_visible(true);
                    }
                } else if tr_opt.is_some() && cur.slots.is_empty() {
                    if cur.price.is_some() {
                        Self::configure_nav_two_tab(&st, "Scanner", st.active_tab);
                    } else {
                        Self::configure_nav_single_tab(&st, "Scanner");
                    }
                } else if cur.waystone.is_some() {
                    if cur.price.is_some() {
                        Self::configure_nav_two_tab(&st, "Waystone", st.active_tab);
                    } else {
                        Self::configure_nav_single_tab(&st, "Waystone");
                    }
                } else if cur.price_only {
                    Self::configure_nav_price_only(&st, cur.price.is_some());
                } else {
                    let has_craft = error_has_craft_tab(&cur);
                    if cur.price.is_some() || has_craft {
                        Self::configure_nav_error(
                            &st,
                            cur.price.is_some(),
                            has_craft,
                            st.active_tab,
                        );
                    } else {
                        Self::configure_nav_single_tab(&st, "Error");
                    }
                }
                st.nav_equip_btn.set_visible(false);
                st.nav_spacer.set_visible(false);
                for b in &st.nav_tab_btns {
                    b.remove_css_class("active");
                }
            } else {
                st.nav_row.set_visible(false);
            }
            st.hint_lbl.set_text(if st.nav_row.is_visible() {
                "click any tab to return"
            } else if has_item {
                "Esc or ⤡ to return"
            } else {
                "endgame suite"
            });
            st.hint_lbl.set_visible(true);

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
        st.footer_lbl
            .add_css_class(if is_err { "err" } else { "ok" });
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
    pub(crate) fn request_adjust_wallet_stack_in_place(
        &self,
        name: String,
        delta: i32,
    ) -> (u32, usize) {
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
                        let mut cs = st.craft_state.borrow_mut();
                        if cs.expanded && cs.sub_tab == CraftSubTab::Wallet {
                            cs.wallet_dirty = true;
                            None
                        } else {
                            let generation = cs.start_background_refresh(&res.candidate_raw, &slot);
                            Some((
                                st.action_tx.clone(),
                                res.candidate_raw.clone(),
                                slot,
                                generation,
                            ))
                        }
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

    pub(crate) fn set_craft_move_goal(&self, goal: CraftMoveGoal) {
        let changed = {
            let st = self.state.borrow();
            let mut cs = st.craft_state.borrow_mut();
            if cs.move_goal != goal {
                cs.move_goal = goal;
                true
            } else {
                false
            }
        };
        if changed {
            self.rerender_craft_panel();
            if goal == CraftMoveGoal::ForProfit {
                self.maybe_request_profit_verification(false);
            }
        }
    }

    /// Triggers Layer-3 iterative live Trade2 grounding for `Craft → Profit` when viewing Profit
    /// mode and at least one candidate claims `+EV` / `NeedsVerify` (deduplicated per item unless
    /// `force = true` from an explicit `Verify` button click).
    pub(crate) fn maybe_request_profit_verification(&self, force: bool) {
        let req = {
            let st = self.state.borrow();
            if !force && st.active_tab != ActiveTab::Craft {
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
            if !force && cs.move_goal != CraftMoveGoal::ForProfit {
                return;
            }
            let Some(rep_rc) = cs.report_for(&res.candidate_raw, &slot) else {
                return;
            };
            let key = (res.candidate_raw.clone(), slot.clone());
            if !force && cs.profit_verified_for.as_ref() == Some(&key) {
                return;
            }
            let mut prep = rep_rc.profit_report.clone();
            // Do not auto-spend GGG Trade API tokens on < iLv 60 campaign leveling gear;
            // the player can still click Verify manually (`force = true`) anytime.
            if !force && prep.item_ilvl > 0 && prep.item_ilvl < 60 {
                return;
            }
            // Manual Verify click (`force = true`) resets previously RateLimited or
            // TradeInconclusive moves so retrying after a cooldown actually queries Trade2!
            if force {
                for mv in &mut prep.moves {
                    if matches!(
                        mv.verification,
                        crate::craft::ProfitVerificationState::RateLimited
                            | crate::craft::ProfitVerificationState::TradeInconclusive
                    ) {
                        mv.verification = crate::craft::ProfitVerificationState::SuspiciousOod;
                    }
                }
            }
            // Anchor to the latest live Price tab estimate if available on `res.price`.
            if let Some(ref p) = res.price
                && p.is_live_market_price()
            {
                let div = if p.divine_ex_rate > 1.0 {
                    p.divine_ex_rate
                } else {
                    st.last_divine_ex_rate
                };
                crate::craft::reanchor_profit_report_to_live_price(
                    &mut prep,
                    p.fair_ex,
                    p.quick_sell_ex,
                    p.patient_ex,
                    div,
                );
            }
            if !crate::craft::has_verifiable_profit_candidates(&prep) {
                return;
            }
            let generation = st.gens.profit_verify.next();
            cs.profit_verify_generation = generation;
            cs.profit_verified_for = Some(key);
            Some((
                st.action_tx.clone(),
                res.candidate_raw.clone(),
                slot,
                generation,
                prep,
            ))
        };
        if let Some((tx, candidate_raw, slot, generation, profit_report)) = req {
            let _ = tx.send(UiAction::VerifyCraftProfit {
                candidate_raw,
                slot,
                generation,
                profit_report: Box::new(profit_report),
                max_probes: if force { 3 } else { 2 },
            });
        }
    }

    pub(crate) fn show_profit_verification_update(
        &self,
        candidate_raw: String,
        slot: String,
        generation: Generation<ProfitVerifyTag>,
        profit_report: crate::craft::ProfitCraftReport,
    ) {
        let should_rerender = {
            let mut st = self.state.borrow_mut();
            let matches_current = st
                .current_result
                .as_ref()
                .is_some_and(|r| !candidate_raw.is_empty() && r.candidate_raw == candidate_raw);
            let active_slot = st.active_slot_name();
            let mut cs = st.craft_state.borrow_mut();
            let slot_matches = cs.report_slot.as_deref() == Some(slot.as_str());
            if generation != cs.profit_verify_generation || !matches_current || active_slot != slot
            {
                false
            } else if slot_matches
                && let Some((ref stored_raw, ref mut rep_rc)) = cs.report
                && *stored_raw == candidate_raw
            {
                Rc::make_mut(rep_rc).profit_report = profit_report.clone();
                let viewing_wallet = st.active_tab == ActiveTab::Craft
                    && cs.expanded
                    && cs.sub_tab == CraftSubTab::Wallet;
                drop(cs);
                // Keep Summary Profit Craft notification synchronized with live Trade2 verification.
                if let Some(cur_res) = st.current_result.as_ref().cloned() {
                    let min_profit_ex =
                        (0.20 * cur_res.sell_threshold_ex.unwrap_or(30.0)).clamp(3.0, 25.0);
                    let div = st.effective_divine_rate(&cur_res);
                    let next_sig = crate::craft::summary_profit_signal_from_report(
                        &profit_report,
                        min_profit_ex,
                        div,
                        false,
                    );
                    let changed = st.summary_profit_screen.as_ref()
                        != Some(&(candidate_raw.clone(), next_sig.clone()));
                    st.summary_profit_screen = Some((candidate_raw, next_sig));
                    if changed {
                        Self::invalidate_tab_panel(&mut st, 0);
                        Self::update_craft_tab_worthy_class(&st, &cur_res);
                    }
                }
                if viewing_wallet {
                    false
                } else {
                    Self::invalidate_tab_panel(&mut st, 5);
                    st.active_tab == ActiveTab::Craft
                }
            } else {
                false
            }
        };
        if should_rerender {
            self.render_body_only();
        }
    }

    pub(crate) fn ensure_craft_report_requested(&self) {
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
            let viewing_wallet = cs.expanded && cs.sub_tab == CraftSubTab::Wallet;
            if cs.wallet_dirty && !viewing_wallet {
                let generation = cs.start_background_refresh(&res.candidate_raw, &slot);
                Some((
                    st.action_tx.clone(),
                    res.candidate_raw.clone(),
                    slot,
                    generation,
                ))
            } else if cs.is_loading_for(&res.candidate_raw, &slot) {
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
                cs.wallet_dirty = false;
                let generation = st.gens.craft.next();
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
        } else {
            self.maybe_request_profit_verification(false);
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
        let (tx, generation, craft_state) = {
            let st = self.state.borrow();
            let generation = st.craft_state.borrow_mut().begin_plan_solve();
            (st.action_tx.clone(), generation, Rc::clone(&st.craft_state))
        };
        let updated_in_place = crate::ui::craft_tab::try_refresh_plan_left_in_place(
            &craft_state,
            Some(&candidate_raw),
            self.clone(),
        );
        let _ = tx.send(UiAction::SolveCraftPlan {
            candidate_raw,
            slot,
            targets,
            mode,
            budget_ex,
            generation,
        });
        if !updated_in_place {
            {
                let mut st = self.state.borrow_mut();
                Self::invalidate_tab_panel(&mut st, 5);
            }
            self.render_body_only();
        }
        self.reset_hide_timer();
    }

    pub(crate) fn request_eval_virtual_bench_pob(&self, virtual_raw: String, slot: String) {
        let (tx, generation, updated_in_place) = {
            let mut st = self.state.borrow_mut();
            let (generation, updated) = {
                let mut cs = st.craft_state.borrow_mut();
                let g = cs.begin_bench_pob_eval();
                let ok = cs.try_refresh_bench_pob_in_place();
                (g, ok)
            };
            if !updated {
                Self::invalidate_tab_panel(&mut st, 5);
            }
            (st.action_tx.clone(), generation, updated)
        };
        let _ = tx.send(UiAction::EvalVirtualBenchPob {
            virtual_raw,
            slot,
            generation,
        });
        if !updated_in_place {
            self.render_body_only();
        }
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

    pub(crate) fn show_craft_plan_ready(
        &self,
        candidate_raw: String,
        generation: Generation<CraftPlanTag>,
        plan: crate::craft::CraftPlanReport,
    ) {
        let (accepted_craft_state, raw_for_refresh) = {
            let st = self.state.borrow();
            let matches_current = st
                .current_result
                .as_ref()
                .is_some_and(|r| !candidate_raw.is_empty() && r.candidate_raw == candidate_raw);
            if !matches_current {
                (None, String::new())
            } else {
                let accepted = st.craft_state.borrow_mut().apply_plan_ready(
                    candidate_raw.clone(),
                    generation,
                    plan,
                );
                if accepted {
                    (Some(Rc::clone(&st.craft_state)), candidate_raw)
                } else {
                    (None, String::new())
                }
            }
        };
        if let Some(craft_state) = accepted_craft_state {
            let updated_in_place = crate::ui::craft_tab::try_refresh_plan_left_in_place(
                &craft_state,
                Some(&raw_for_refresh),
                self.clone(),
            );
            if !updated_in_place {
                let should_rerender = {
                    let mut st = self.state.borrow_mut();
                    Self::invalidate_tab_panel(&mut st, 5);
                    st.active_tab == ActiveTab::Craft && st.current_result.is_some()
                };
                if should_rerender {
                    self.render_body_only();
                }
            }
        }
    }

    pub(crate) fn show_craft_plan_error(
        &self,
        generation: Generation<CraftPlanTag>,
        message: String,
    ) {
        let accepted_craft_state = {
            let st = self.state.borrow();
            let accepted = st
                .craft_state
                .borrow_mut()
                .apply_plan_error(generation, message);
            accepted.then(|| Rc::clone(&st.craft_state))
        };
        if let Some(craft_state) = accepted_craft_state {
            let updated_in_place = crate::ui::craft_tab::try_refresh_plan_left_in_place(
                &craft_state,
                None,
                self.clone(),
            );
            if !updated_in_place {
                let should_rerender = {
                    let mut st = self.state.borrow_mut();
                    Self::invalidate_tab_panel(&mut st, 5);
                    st.active_tab == ActiveTab::Craft && st.current_result.is_some()
                };
                if should_rerender {
                    self.render_body_only();
                }
            }
        }
    }

    pub(crate) fn show_bench_pob_delta(
        &self,
        generation: Generation<BenchPobTag>,
        dps_pct: f64,
        ehp_pct: f64,
        max_hit_delta: f64,
        summary: String,
    ) {
        let should_rerender = {
            let mut st = self.state.borrow_mut();
            let (accepted, updated_in_place) = {
                let mut cs = st.craft_state.borrow_mut();
                let acc =
                    cs.apply_bench_pob_delta(generation, dps_pct, ehp_pct, max_hit_delta, summary);
                let upd = acc && cs.try_refresh_bench_pob_in_place();
                (acc, upd)
            };
            if accepted && !updated_in_place {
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
    pub(crate) fn show_craft_report(
        &self,
        candidate_raw: String,
        slot: String,
        generation: Generation<CraftTag>,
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
                    let mut report = report;
                    // Immediately anchor `For Profit` baseline to live Price tab estimate if it
                    // already arrived before `CraftReportReady`.
                    if let Some(ref cur_res) = st.current_result
                        && let Some(ref p) = cur_res.price
                        && p.is_live_market_price()
                    {
                        let div = if p.divine_ex_rate > 1.0 {
                            p.divine_ex_rate
                        } else {
                            st.last_divine_ex_rate
                        };
                        crate::craft::reanchor_profit_report_to_live_price(
                            &mut report.profit_report,
                            p.fair_ex,
                            p.quick_sell_ex,
                            p.patient_ex,
                            div,
                        );
                    }
                    cs.update_pinned_plan_diff(&candidate_raw, &report);
                    let profit_rep_clone = report.profit_report.clone();
                    cs.report = Some((candidate_raw.clone(), Rc::new(report)));
                    cs.report_slot = Some(slot);
                    cs.profit_verified_for = None;
                    let viewing_wallet = st.active_tab == ActiveTab::Craft
                        && cs.expanded
                        && cs.sub_tab == CraftSubTab::Wallet;
                    drop(cs);
                    if let Some(cur_res) = st.current_result.as_ref().cloned() {
                        let min_profit_ex =
                            (0.20 * cur_res.sell_threshold_ex.unwrap_or(30.0)).clamp(3.0, 25.0);
                        let div = st.effective_divine_rate(&cur_res);
                        let next_sig = crate::craft::summary_profit_signal_from_report(
                            &profit_rep_clone,
                            min_profit_ex,
                            div,
                            true,
                        );
                        let changed = st.summary_profit_screen.as_ref()
                            != Some(&(candidate_raw.clone(), next_sig.clone()));
                        st.summary_profit_screen = Some((candidate_raw, next_sig));
                        if changed {
                            Self::invalidate_tab_panel(&mut st, 0);
                            Self::update_craft_tab_worthy_class(&st, &cur_res);
                        }
                    }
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
        self.maybe_request_profit_verification(false);
    }

    /// Clears in-flight Craft loading state when `generation` matches (or is `0`) and re-renders
    /// if the Craft tab is currently active (worker panic / error recovery).
    pub(crate) fn clear_craft_loading(&self, generation: Generation<CraftTag>) {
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

    pub(super) fn clear_baseline_a(st: &mut UiState) -> bool {
        if st.baseline_a.take().is_some() {
            st.vs_btn.remove_css_class("vs-active");
            st.vs_lbl.set_text("VS");
            true
        } else {
            false
        }
    }

    pub(super) fn toggle_baseline_a(&self) {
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
                    format!("Baseline A locked: {name}. Ctrl+C another item to compare."),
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
            let Some((is_price_only, is_two_tab, is_error, has_price, has_err_craft)) =
                st.current_result.as_ref().map(|r| {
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
                let cur = ALL_TABS.iter().position(|&t| t == prev_tab).unwrap_or(0) as i32;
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
                    .clamp(0, (st.history.len() - 1) as isize)
                    as usize;
                if target != st.history_index
                    && let Some(rc) = st.history.get(target).cloned()
                {
                    let prev_price_only = st.current_result.as_ref().is_some_and(|r| r.price_only);
                    let next_price_only = rc.price_only;
                    if next_price_only {
                        st.active_tab = ActiveTab::Price;
                    } else if !st.pinned && prev_price_only {
                        st.active_tab = ActiveTab::Summary;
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
                        && (rc.price_only || rc.waystone.is_some() || has_tr || is_err_item)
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
                    if let Some(id) = st.summary_profit_timer.take() {
                        id.remove();
                    }
                    st.summary_profit_screen = None;
                    st.summary_profit_screened_key = None;
                    st.summary_profit_gen = st.gens.summary_profit.invalidate();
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
                    g.draft_text = Some(trimmed.clone());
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

    pub(crate) fn request_paste_and_load_guide(&self, slots: Vec<String>, candidate_raw: String) {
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
                g.draft_text = None;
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

    pub(crate) fn open_craft_tab_pinned(&self, goal: CraftMoveGoal) {
        let (should_rerender, collapsed, was_maps) = {
            let mut st = self.state.borrow_mut();
            let was_maps = st.maps_state.borrow().open;
            st.pinned = true;
            st.pin_btn.add_css_class("active");
            if let Some(id) = st.hide_timer.take() {
                id.remove();
            }
            let collapsed = Self::collapse_all_drawers_in_state(&mut st);
            st.active_tab = ActiveTab::Craft;
            st.craft_state.borrow_mut().move_goal = goal;
            Self::invalidate_tab_panel(&mut st, 5);
            (st.current_result.is_some(), collapsed, was_maps)
        };
        self.ensure_craft_report_requested();
        if goal == CraftMoveGoal::ForProfit {
            self.maybe_request_profit_verification(false);
        }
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

    /// Schedules an async background Profit Craft screen for the Summary tab (0 ms `Ctrl+C` impact).
    /// Skips low-iLv items (`ilvl < 65`), non-craftable items, waystones, and price-only lookups.
    pub(crate) fn maybe_schedule_summary_profit_screen(&self, delay_ms: u32) {
        if delay_ms == 0 {
            self.dispatch_summary_profit_screen_now();
            return;
        }
        let should_arm = {
            let mut st = self.state.borrow_mut();
            if let Some(id) = st.summary_profit_timer.take() {
                id.remove();
            }
            let Some(res) = st.current_result.as_ref() else {
                return;
            };
            if res.price_only
                || res.waystone.is_some()
                || res.candidate_raw.is_empty()
                || !res.ok
                || res.slots.is_empty()
            {
                return;
            }
            let eligible = res
                .base_craft_hint
                .as_ref()
                .is_some_and(|h| h.is_craftable && h.ilvl >= 65);
            // Wait for live PriceUpdate if price is currently loading; otherwise arm short timer.
            let price_loading = res.price.as_ref().is_some_and(|p| p.loading);
            eligible && !price_loading
        };
        if !should_arm {
            return;
        }
        let ui_c = self.clone();
        let id = gtk4::glib::timeout_add_local_once(
            std::time::Duration::from_millis(delay_ms as u64),
            move || {
                if let Ok(mut st) = ui_c.state.try_borrow_mut() {
                    st.summary_profit_timer = None;
                }
                ui_c.dispatch_summary_profit_screen_now();
            },
        );
        self.state.borrow_mut().summary_profit_timer = Some(id);
    }

    fn dispatch_summary_profit_screen_now(&self) {
        let req = {
            let mut st = self.state.borrow_mut();
            if let Some(id) = st.summary_profit_timer.take() {
                id.remove();
            }
            if !st.win.is_visible() {
                return;
            }
            let Some(res) = st.current_result.as_ref().cloned() else {
                return;
            };
            if res.price_only
                || res.waystone.is_some()
                || res.candidate_raw.is_empty()
                || !res.ok
                || res.slots.is_empty()
            {
                return;
            }
            let eligible = res
                .base_craft_hint
                .as_ref()
                .is_some_and(|h| h.is_craftable && h.ilvl >= 65);
            if !eligible {
                return;
            }
            let live_price = res
                .price
                .as_ref()
                .filter(|p| p.is_live_market_price())
                .map(|p| (p.fair_ex, p.quick_sell_ex, p.patient_ex));
            let price_sig = live_price
                .map(|(f, _, _)| (f * 10.0).round() as u64)
                .unwrap_or(0);
            let screen_key = (res.candidate_raw.clone(), price_sig);
            if st.summary_profit_screened_key.as_ref() == Some(&screen_key) {
                return;
            }
            st.summary_profit_screened_key = Some(screen_key);
            let generation = st.gens.summary_profit.next();
            st.summary_profit_gen = generation;
            Some((
                st.action_tx.clone(),
                res.candidate_raw.clone(),
                live_price,
                res.sell_threshold_ex.unwrap_or(30.0),
                generation,
            ))
        };
        if let Some((tx, candidate_raw, live_price, sell_threshold_ex, generation)) = req {
            let _ = tx.send(UiAction::ScreenCraftProfit {
                candidate_raw,
                live_price,
                sell_threshold_ex,
                generation,
            });
        }
    }

    pub(crate) fn show_summary_profit_screened(
        &self,
        candidate_raw: String,
        generation: Generation<SummaryProfitTag>,
        signal: Option<crate::types::SummaryProfitSignal>,
    ) {
        let should_rerender = {
            let mut st = self.state.borrow_mut();
            if generation != st.summary_profit_gen {
                return;
            }
            let Some(cur_res) = st.current_result.as_ref().cloned() else {
                return;
            };
            if cur_res.candidate_raw != candidate_raw {
                return;
            }
            let changed =
                st.summary_profit_screen.as_ref() != Some(&(candidate_raw.clone(), signal.clone()));
            st.summary_profit_screen = Some((candidate_raw, signal));
            if !changed {
                false
            } else {
                Self::update_craft_tab_worthy_class(&st, &cur_res);
                Self::invalidate_tab_panel(&mut st, 0);
                !st.maps_state.borrow().open && st.active_tab == ActiveTab::Summary
            }
        };
        if should_rerender {
            self.render_body_only();
        }
    }

    pub(crate) fn request_price_item(
        &self,
        candidate_raw: String,
        options: Option<PriceQueryOptions>,
        persist_prefs: bool,
    ) {
        let (tx, generation, rerender_full, rerender_body) = {
            let mut st = self.state.borrow_mut();
            let st = &mut *st;
            let generation = st.gens.price.next();
            record_price_generation(&mut st.price_generations, &candidate_raw, generation);
            prune_price_generations(&mut st.price_generations, &st.history, &st.current_result);
            let finalized_other =
                clear_other_history_loading(&mut st.history, Some(&candidate_raw));
            if !finalized_other.is_empty() {
                let mut qs = st.price_queue_state.borrow_mut();
                for (raw, est) in finalized_other {
                    qs.update_price(&raw, &est);
                }
            }
            let h_idx = st.history_index;
            let mut updated = false;
            let mut price_only = false;

            if let Some(res_rc) = st.current_result.as_mut()
                && res_rc.candidate_raw == candidate_raw
            {
                let res_mut = Rc::make_mut(res_rc);
                price_only = res_mut.price_only;
                let mut loading_est = res_mut.price.clone().unwrap_or_default();
                loading_est.loading = true;
                loading_est.error = None;
                // Do NOT overwrite `loading_est.options` or `loading_est.active_filters` before
                // the live re-price commits; otherwise cancelling leaves old comps paired with
                // unexecuted filter edits when stepping back in history.
                res_mut.price = Some(loading_est);
                if let Some(slot_h) = st.history.get_mut(h_idx) {
                    *slot_h = Rc::clone(res_rc);
                }
                updated = true;
            }

            let (full, body) = if !updated {
                (false, false)
            } else if price_only {
                (true, false)
            } else if let Some(res_rc) = st.current_result.clone() {
                let active_decision = if !res_rc.price_only
                    && res_rc.waystone.is_none()
                    && !res_rc.slots.is_empty()
                {
                    let idx = st.selected_slot.min(res_rc.slots.len() - 1);
                    sell_decision_of(&res_rc.slots[idx])
                } else {
                    None
                };
                Self::update_price_pill(st, &res_rc, active_decision);
                Self::update_price_tab_sell_class(st, &res_rc, active_decision);
                Self::invalidate_tab_panel(st, 4);
                let show_body = !st.maps_state.borrow().open && st.active_tab == ActiveTab::Price;
                (false, show_body)
            } else {
                (false, false)
            };

            (st.action_tx.clone(), generation, full, body)
        };
        let _ = tx.send(UiAction::PriceItem {
            candidate_raw,
            options,
            persist_prefs,
            generation,
        });
        if rerender_full {
            self.render_selected();
        } else if rerender_body {
            self.render_body_only();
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
    /// strictness cycling reflects instantaneously without tearing down the HUD chrome.
    pub fn update_sell_policy(&self, threshold_ex: f64, hint: String, strictness: String) {
        let should_rerender_body = {
            let mut st = self.state.borrow_mut();
            let st = &mut *st;
            for item in st.history.iter_mut() {
                if item.price_only {
                    continue;
                }
                let m = Rc::make_mut(item);
                m.sell_threshold_ex = Some(threshold_ex);
                m.sell_hint = Some(hint.clone());
                m.sell_strictness = Some(strictness.clone());
            }
            let h_idx = st.history_index;
            let updated_cur = if let Some(cur) = st.current_result.as_mut() {
                if cur.price_only {
                    false
                } else {
                    if let Some(h_rc) = st.history.get(h_idx)
                        && h_rc.candidate_raw == cur.candidate_raw
                    {
                        *cur = Rc::clone(h_rc);
                    } else {
                        let m = Rc::make_mut(cur);
                        m.sell_threshold_ex = Some(threshold_ex);
                        m.sell_hint = Some(hint);
                        m.sell_strictness = Some(strictness);
                    }
                    true
                }
            } else {
                false
            };
            if updated_cur && let Some(res) = st.current_result.clone() {
                let active_decision =
                    if !res.price_only && res.waystone.is_none() && !res.slots.is_empty() {
                        let idx = st.selected_slot.min(res.slots.len() - 1);
                        sell_decision_of(&res.slots[idx])
                    } else {
                        None
                    };
                Self::update_price_pill(st, &res, active_decision);
                Self::update_price_tab_sell_class(st, &res, active_decision);
                Self::invalidate_tab_panel(st, 0);
                Self::invalidate_tab_panel(st, 4);
                !st.maps_state.borrow().open
                    && matches!(st.active_tab, ActiveTab::Summary | ActiveTab::Price)
            } else {
                false
            }
        };
        if should_rerender_body {
            self.render_body_only();
        }
    }

    pub(crate) fn show_price_update(
        &self,
        candidate_raw: &str,
        estimate: PriceEstimate,
        generation: Generation<PriceTag>,
    ) {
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
                    if matches_hist_cur && let Some(h_rc) = st.history.get(h_idx) {
                        *cur_rc = Rc::clone(h_rc);
                    } else {
                        Rc::make_mut(cur_rc).price = Some(estimate);
                    }
                }

                let Some(res) = st.current_result.as_ref().cloned() else {
                    return;
                };

                // Re-anchor cached `Craft → Profit` report to live Trade2 price as soon as
                // `PriceUpdate` finishes, eliminating stale offline baseline drift!
                let mut craft_reanchored = false;
                if let Some(ref p) = res.price
                    && p.is_live_market_price()
                {
                    let div = if p.divine_ex_rate > 1.0 {
                        p.divine_ex_rate
                    } else {
                        st.last_divine_ex_rate
                    };
                    let mut cs = st.craft_state.borrow_mut();
                    if let Some((ref stored_raw, ref mut rep_rc)) = cs.report
                        && *stored_raw == res.candidate_raw
                    {
                        let rep = Rc::make_mut(rep_rc);
                        if crate::craft::reanchor_profit_report_to_live_price(
                            &mut rep.profit_report,
                            p.fair_ex,
                            p.quick_sell_ex,
                            p.patient_ex,
                            div,
                        ) {
                            craft_reanchored = true;
                        }
                    }
                }
                if craft_reanchored {
                    Self::invalidate_tab_panel(st, 5);
                }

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
                        || (craft_reanchored && st.active_tab == ActiveTab::Craft)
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
        self.maybe_request_profit_verification(false);
        self.maybe_schedule_summary_profit_screen(0);
    }

    pub(crate) fn cancel_price_loading(
        &self,
        candidate_raw: &str,
        generation: Generation<PriceTag>,
    ) {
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
            (
                will_rerender,
                on_craft && st.current_result.is_some(),
                doc_req,
            )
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
        enum EquipRerender {
            None,
            BodyOnly,
            Full,
        }
        let (request_craft, doctor_req, rerender) = {
            let mut st = self.state.borrow_mut();
            let st = &mut *st;
            st.in_flight_equips = st.in_flight_equips.saturating_sub(1);
            st.status_override = Some((msg.to_string(), !ok));
            st.footer_lbl.remove_css_class("ok");
            st.footer_lbl.remove_css_class("err");
            st.footer_lbl.add_css_class(if ok { "ok" } else { "err" });
            st.footer_lbl.set_text(msg);

            let (cleared_baseline, arch_primary_toggled, doc_req) = if ok {
                st.craft_state.borrow_mut().invalidate_report();
                Self::invalidate_tab_panel(st, 5);
                st.build_doctor_state.borrow_mut().invalidate();
                Self::invalidate_tab_panel(st, 3);
                let cleared_vs = Self::clear_baseline_a(st);
                let (_, toggled) = apply_archetype_update_to_history(
                    &mut st.history,
                    st.history_index,
                    &mut st.current_result,
                    archetype_report,
                );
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
                (cleared_vs, toggled, d_req)
            } else {
                (false, false, None)
            };

            let matches_current = st
                .current_result
                .as_ref()
                .is_some_and(|r| r.candidate_raw == item_raw);
            if ok && matches_current {
                st.equipped_slot = Some(slot.to_string());
            }

            // Update Equip button and Guide/Build tab label in-place without rebuilding HUD chrome.
            if let Some(res) = st.current_result.as_ref()
                && !res.price_only
                && res.waystone.is_none()
                && res.ok
                && !res.slots.is_empty()
            {
                let eval = &res.slots[st.selected_slot.min(res.slots.len() - 1)];
                let equipping = st.in_flight_equips > 0;
                let is_equipped_here = !eval.simulated_socket
                    && st.equipped_slot.as_deref() == Some(eval.slot.as_str());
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
                } else if canonical_decision(eval) == VisualDecision::Good {
                    Some("primary")
                } else {
                    None
                };
                Self::set_btn_label_if_changed(&st.nav_equip_btn, &eq_label);
                st.nav_equip_btn.set_sensitive(eq_sensitive);
                st.nav_equip_btn.remove_css_class("primary");
                st.nav_equip_btn.remove_css_class("done");
                if let Some(cls) = eq_class {
                    st.nav_equip_btn.add_css_class(cls);
                }

                if arch_primary_toggled {
                    let guide_lbl = if st.guide_state.borrow().error.is_some() {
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
                    Self::set_btn_label_if_changed(&st.nav_tab_btns[3], guide_lbl);
                }
            }

            let mode = if cleared_baseline && st.current_result.is_some() {
                EquipRerender::Full
            } else if ok
                && st.current_result.is_some()
                && !st.maps_state.borrow().open
                && matches!(st.active_tab, ActiveTab::Craft | ActiveTab::Guide)
            {
                EquipRerender::BodyOnly
            } else {
                EquipRerender::None
            };
            (
                ok && st.active_tab == ActiveTab::Craft && st.current_result.is_some(),
                doc_req,
                mode,
            )
        };
        if let Some((tx, generation)) = doctor_req {
            let _ = tx.send(UiAction::RequestBuildDoctor { generation });
        }
        if request_craft {
            self.ensure_craft_report_requested();
        }
        match rerender {
            EquipRerender::None => {}
            EquipRerender::BodyOnly => self.render_body_only(),
            EquipRerender::Full => self.render_selected(),
        }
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
                    g.draft_text = None;
                    // Auto-collapse source editor once a guide loads cleanly.
                    g.source_expanded = None;
                } else {
                    g.active_source = None;
                    g.draft_text = None;
                    g.source_expanded = None;
                    g.stage_manual = false;
                    g.notes_expanded = false;
                }
            }
            let cur_differs = st.current_result.as_ref().is_some_and(|cur| {
                guide_progress_differs(cur.guide_progress.as_ref(), gp.as_ref())
            });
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
                    if g.draft_text.is_none() {
                        g.draft_text = Some(src);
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
            let matches = st.current_result.as_ref().is_some_and(|cur| {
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
}
