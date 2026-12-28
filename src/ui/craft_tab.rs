//! Native in-game GTK4 `⚒ Craft` inspector & 4-tab in-place expandable Craft Bench.
//!
//! Operates in two modes inside the same Wayland `Layer::Overlay` HUD window:
//! 1. **Compact (`510px`, `KeyboardMode::None`)**: de-boxed quiet status bar, conditional safety
//!    warnings & pinned plan tracker, combined 2-column Whittling | Fracture hairline strip,
//!    deduplicated Top 3 Next Moves, clean fixed-column Mod Risk Ladder (`Safest → Costliest`),
//!    conditional full-item Pre-Vaal warning, and a quiet Craft Bench footer caption.
//! 2. **Expanded Craft Bench (`~840px × ~68%h`, auto-pinned, unified `.drawer-topbar`)**:
//!    4 cohesive workflow tabs with underline `.craft-subtab` navigation:
//!    - `1. Plan & Risk` (default 58/42 split, `KeyboardMode::None`): target mod selector,
//!      Min-EV / Max Budget % / SSF MDP solver, Craft-vs-Buy + Trade2 `Buy Similar ↗`,
//!      Cairo 10k concrete MC percentile bar, branching step recipe + full right-column audit.
//!    - `2. Virtual Bench` (46/54 split, `KeyboardMode::None`): interactive PoE 2 1.0 orb/omen
//!      sandbox, What-If roll/mod editor, 50-step Undo/Reset, live PoB 2 `% DPS / % EHP / Max Hit`
//!      diff, and newest-first Bench Log.
//!    - `3. Pool & Essences` (100% width, `KeyboardMode::OnDemand` for search `Entry`):
//!      fixed-width tabular mod pool + Essences view with 1-click `[+Plan]` and `[+Sim]`.
//!    - `4. Wallet` (38/62 split, `KeyboardMode::None`): Policy & Budget controls + stash stacks
//!      with `Need ~N` badges from the active craft plan.

mod bench;
mod bench_ops;
mod bench_refresh;
mod compact;
mod next_moves;
mod plan;
mod plan_mc;
mod pool_index;
mod pool_view;
mod risk_format;
mod state;
#[cfg(test)]
mod tests;
mod wallet;

pub(crate) use plan::try_refresh_plan_left_in_place;
pub(crate) use pool_index::seed_default_targets;
pub(crate) use state::{CraftMoveGoal, CraftPoolFilter, CraftSubTab, CraftUiState};

use bench::build_virtual_bench_subtab;
use compact::build_compact_craft_view;
use plan::build_plan_and_risk_subtab;
use pool_view::build_pool_and_essences_subtab;
use risk_format::format_compact_craft_status;
use state::CraftEvalContext;
use wallet::build_wallet_subtab;

use crate::craft::{DeterministicCraftReport, WalletState, WeightProvenance};
use crate::types::ComparisonResult;
use crate::ui::OverlayUi;
use crate::ui::format::rule;
use crate::ui::scaling::{MonitorMetrics, scale_px};
use crate::ui::tabs::{build_base_hint_strip, should_show_base_craft_hint};
use crate::ui::tooltip::TooltipManager;
use crate::ui::tooltip_content::{RichTooltip, explain_craft_expand_button};
use gtk4::glib;
use gtk4::prelude::*;
use gtk4::{Align, Box as GtkBox, Button, Label, Orientation, PolicyType, ScrolledWindow};
use std::cell::RefCell;
use std::rc::Rc;

/// Wraps Craft tab content in a vertical `ScrolledWindow` that never propagates horizontal
/// natural width, preventing compact Craft views from stretching the compact overlay card wider.
fn wrap_craft_scroll_scaled(body: &GtkBox, inner: &GtkBox, max_h: i32) {
    let sw = ScrolledWindow::new();
    sw.set_policy(PolicyType::External, PolicyType::Automatic);
    sw.set_max_content_height(max_h.max(160));
    sw.set_propagate_natural_height(true);
    sw.set_propagate_natural_width(false);
    sw.set_overlay_scrolling(false);
    sw.set_child(Some(inner));
    body.append(&sw);
}

/// Scaled vertical chrome headroom reserved above/below expanded drawer scroll areas.
pub(crate) fn expanded_chrome_headroom(eff_scale: f64) -> i32 {
    scale_px(350, eff_scale, 260)
}

/// Computes the expanded Craft Bench logical width (`1.65×` compact width clamped to scaled
/// `760..=960` bounds, and never wider than `mon.width - 24` so it fits cleanly inside any monitor).
pub(crate) fn compute_expanded_card_width(
    compact_w: i32,
    eff_scale: f64,
    mon: MonitorMetrics,
) -> i32 {
    let base = compact_w.max(320);
    let desired = ((base as f64) * 1.65).round() as i32;
    let min_w = scale_px(760, eff_scale, 640);
    let max_w = scale_px(960, eff_scale, 760).max(min_w);
    let clamped = desired.clamp(min_w, max_w);
    if mon.width > 0 {
        let max_fit = (mon.width - 24).max(320);
        clamped.min(max_fit).max(base.min(max_fit))
    } else {
        clamped.max(base)
    }
}

/// Computes the expanded drawer scroll height (`~48%` of monitor height, capped at scaled `510px`
/// and reserving chrome headroom so Plan & Risk / Pool & Essences never bloat vertically).
pub(crate) fn compute_expanded_scroll_max_height(
    compact_scroll_h: i32,
    eff_scale: f64,
    mon: MonitorMetrics,
) -> i32 {
    let floor_h = compact_scroll_h.max(200);
    if mon.height > 0 {
        let chrome_h = expanded_chrome_headroom(eff_scale);
        let max_fit = (mon.height - chrome_h - 24).max(200);
        let pct_h = ((mon.height as f64) * 0.48).round() as i32;
        let abs_cap = scale_px(510, eff_scale, 340);
        let desired = pct_h.min(abs_cap).min(max_fit);
        desired.max(floor_h.min(max_fit))
    } else {
        floor_h.max(460)
    }
}

/// Strict gating for Wayland `KeyboardMode::OnDemand`: ONLY `true` when the Craft Bench is
/// expanded with a loaded report AND on the `PoolAndEssences` sub-tab (where the search `Entry` lives).
/// Compact mode (`!expanded`), `PlanAndRisk`, `VirtualBench`, and `Wallet` ALWAYS return `false`.
pub(crate) fn craft_has_editable_entries(
    expanded: bool,
    sub_tab: CraftSubTab,
    has_report: bool,
) -> bool {
    has_report && expanded && sub_tab == CraftSubTab::PoolAndEssences
}

fn craft_section_header(title: &str, tip: RichTooltip, tips: &TooltipManager) -> Label {
    let l = Label::new(Some(title));
    l.set_xalign(0.0);
    l.add_css_class("section-header");
    tips.attach(&l, tip);
    l
}

fn provenance_ui_meta(prov: WeightProvenance) -> (&'static str, &'static str, &'static str) {
    match prov {
        WeightProvenance::Deterministic => ("Det", "det", "det"),
        WeightProvenance::CalibratedEst => ("Cal Est.", "cal", "cal"),
        WeightProvenance::UnweightedRange => ("Range Est.", "est", "est"),
    }
}

fn provenance_tip_summary(prov: WeightProvenance) -> &'static str {
    match prov {
        WeightProvenance::Deterministic => {
            "Guaranteed by PoE 2 rules with no hidden spawn-weight uncertainty."
        }
        WeightProvenance::CalibratedEst => {
            "Estimated from PoE 2 rarity tiers (roughly ±15%), since GGG keeps exact weights server-side."
        }
        WeightProvenance::UnweightedRange => {
            "Shows a low-to-high odds range across rarity assumptions for this mod pool."
        }
    }
}

/// Renders the `⚒ Craft` tab body (Loading state, De-Boxed Compact Mode 1, or 4-Tab Expanded
/// Craft Bench Mode 2).
///
/// Returns `has_editable_entries` — strictly `true` ONLY when a report is loaded AND
/// `expanded && sub_tab == CraftSubTab::PoolAndEssences`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_craft_body(
    body: &GtkBox,
    res: &ComparisonResult,
    slot_name: &str,
    ui: OverlayUi,
    craft_state: Rc<RefCell<CraftUiState>>,
    wallet_state: Rc<RefCell<WalletState>>,
    divine_ex_rate: f64,
    tips: &TooltipManager,
    scroll_max_h: i32,
) -> bool {
    let (
        expanded,
        sub_tab,
        move_goal,
        pool_filter,
        search_query,
        is_loading,
        report_opt,
        pinned_opt,
        flush_dirty_wallet,
    ) = {
        let mut st = craft_state.borrow_mut();
        st.sync_bench_slot(slot_name);
        let flush_dirty_wallet =
            st.wallet_dirty && !(st.expanded && st.sub_tab == CraftSubTab::Wallet);
        (
            st.expanded,
            st.sub_tab,
            st.move_goal,
            st.pool_filter,
            st.search_query.clone(),
            st.is_loading_for(&res.candidate_raw, slot_name),
            st.report_for(&res.candidate_raw, slot_name),
            st.last_pinned_plan.clone(),
            flush_dirty_wallet,
        )
    };
    if flush_dirty_wallet {
        let ui_flush = ui.clone();
        glib::idle_add_local_once(move || ui_flush.ensure_craft_report_requested());
    }
    let eval_ctx = CraftEvalContext::from_result(res, slot_name);
    let wallet_snap = wallet_state.borrow().clone();

    // ── Loading / Standby State ──
    let Some(report) = report_opt else {
        if expanded {
            let top_bar = GtkBox::new(Orientation::Horizontal, 6);
            top_bar.add_css_class("drawer-topbar");

            let hdr_lbl = Label::new(Some(if is_loading {
                "CRAFT BENCH · LOADING"
            } else {
                "CRAFT BENCH"
            }));
            hdr_lbl.add_css_class("drawer-title");
            hdr_lbl.set_xalign(0.0);
            hdr_lbl.set_hexpand(true);
            hdr_lbl.set_valign(Align::Center);
            tips.attach(&hdr_lbl, explain_craft_expand_button(true));
            top_bar.append(&hdr_lbl);

            let collapse_btn = Button::with_label("⤡ Compact");
            collapse_btn.add_css_class("drawer-collapse-btn");
            collapse_btn.set_valign(Align::Center);
            tips.attach(&collapse_btn, explain_craft_expand_button(true));
            {
                let ui_c = ui;
                collapse_btn.connect_clicked(move |_| ui_c.toggle_craft_expand());
            }
            top_bar.append(&collapse_btn);
            body.append(&top_bar);
            body.append(&rule());
        }

        let strip = GtkBox::new(Orientation::Horizontal, 6);
        strip.add_css_class("craft-strip");
        strip.add_css_class("gold");
        let msg = if is_loading {
            "Inspecting PoE 2 1.0 mod pool & exact PoB mod risk…"
        } else {
            "Craft inspection did not finish. Switch tabs or press Ctrl+C on this item to retry."
        };
        let lbl = Label::new(Some(msg));
        lbl.set_xalign(0.0);
        lbl.set_hexpand(true);
        lbl.set_wrap(true);
        lbl.set_max_width_chars(if expanded { 76 } else { 38 });
        lbl.add_css_class("advice-text");
        strip.append(&lbl);
        tips.attach(
            &strip,
            RichTooltip::new(
                if is_loading {
                    "Loading Craft Inspector"
                } else {
                    "Craft Inspector Standby"
                },
                "mechanic",
                "Prepares PoE 2 1.0 mod pools and exact PoB 2 removal risk for this item.",
            )
            .section(
                "What Loads",
                "⚒ Legal [[prefix|Prefixes]], [[suffix|Suffixes]], and Essences at this [[ilvl_breakpoints|iLvl]]\n🛡 PoB 2 mod removal risk, [[whittling]] targets, and [[fracturing_orb]] odds",
            )
            .keywords(&["whittling", "fracturing_orb", "ilvl_breakpoints"]),
        );
        body.append(&strip);

        if let Some(hint) = res
            .base_craft_hint
            .as_ref()
            .filter(|h| should_show_base_craft_hint(h))
        {
            build_base_hint_strip(body, hint, tips);
        }
        return false;
    };

    // Ensure targets & bench are lazily seeded for this item.
    {
        let mut st = craft_state.borrow_mut();
        st.ensure_targets_seeded(&res.candidate_raw, &report);
        if expanded && sub_tab == CraftSubTab::VirtualBench {
            st.ensure_bench_initialized(&res.candidate_raw, &report);
        }
    }

    if !expanded {
        build_compact_craft_view(
            body,
            &report,
            move_goal,
            eval_ctx,
            pinned_opt.as_ref(),
            divine_ex_rate,
            ui,
            tips,
            scroll_max_h,
        );
        return false;
    }

    build_expanded_craft_bench(
        body,
        &res.candidate_raw,
        slot_name,
        report,
        sub_tab,
        eval_ctx,
        pool_filter,
        &search_query,
        &wallet_snap,
        divine_ex_rate,
        ui,
        craft_state,
        tips,
        scroll_max_h,
    );
    craft_has_editable_entries(true, sub_tab, true)
}

/// **Mode 2 — Clean 4-Tab Expanded Craft Bench** (`~840px × ~68%h`, auto-pinned, unified `.drawer-topbar`).
#[allow(clippy::too_many_arguments)]
fn build_expanded_craft_bench(
    body: &GtkBox,
    candidate_raw: &str,
    slot_name: &str,
    report: Rc<DeterministicCraftReport>,
    sub_tab: CraftSubTab,
    eval_ctx: CraftEvalContext,
    pool_filter: CraftPoolFilter,
    search_query: &str,
    wallet: &WalletState,
    divine_ex_rate: f64,
    ui: OverlayUi,
    craft_state: Rc<RefCell<CraftUiState>>,
    tips: &TooltipManager,
    scroll_max_h: i32,
) {
    let pool_index = craft_state.borrow_mut().pool_index_for(&report);
    let counts = pool_index.counts;

    // Unified `.drawer-topbar`: CRAFT BENCH + 4 underline `.craft-subtab`s + status + [⤡ Compact]
    let top_bar = GtkBox::new(Orientation::Horizontal, 5);
    top_bar.add_css_class("drawer-topbar");

    let title_l = Label::new(Some("CRAFT BENCH"));
    title_l.add_css_class("drawer-title");
    title_l.set_valign(Align::Center);
    title_l.set_margin_end(4);
    tips.attach(&title_l, explain_craft_expand_button(true));
    top_bar.append(&title_l);

    let owned_count = wallet.owned.values().filter(|&&q| q > 0).count();
    type SubTabSpec = (
        CraftSubTab,
        String,
        &'static str,
        &'static str,
        &'static str,
        &'static [&'static str],
    );
    let subtab_specs: [SubTabSpec; 4] = [
        (
            CraftSubTab::PlanAndRisk,
            "Plan & Risk".to_string(),
            "Plans multi-step crafting paths with cost spreads, Craft-vs-Buy checks, and PoB 2 risk audits.",
            "Included",
            "⚒ Optimal [[craft_mdp_plan|branching recipe]] and 10,000-trial [[mc_percentiles|cost spread]]\n🛡 Full PoB 2 risk ladder, [[whittling]] targets, and [[fracturing_orb]] odds",
            &[
                "craft_mdp_plan",
                "mc_percentiles",
                "whittling",
                "fracturing_orb",
            ],
        ),
        (
            CraftSubTab::VirtualBench,
            "Virtual Bench".to_string(),
            "Risk-free PoE 2 crafting simulator with 50-step Undo and live PoB 2 DPS/EHP diffs.",
            "Included",
            "⚒ Test orbs, Omens, and roll edits in the [[virtual_craft_bench|Virtual Bench]]\n⚔ Check live [[combo_dps|DPS]], [[ehp|EHP]], and [[max_hit|Max Hit]] before spending currency",
            &["virtual_craft_bench", "combo_dps", "ehp", "max_hit"],
        ),
        (
            CraftSubTab::PoolAndEssences,
            format!("Pool & Essences ({})", counts.all),
            "Browse every legal modifier group and guaranteed Essence for this base and iLvl.",
            "Quick Actions",
            "⚒ Click **[+Plan]** to add targets to the [[craft_mdp_plan|Craft Planner]]\n✦ Click **[+Sim]** to test any mod in the [[virtual_craft_bench|Virtual Bench]]",
            &[
                "ilvl_breakpoints",
                "mod_tier",
                "craft_mdp_plan",
                "virtual_craft_bench",
            ],
        ),
        (
            CraftSubTab::Wallet,
            format!("Wallet ({owned_count})"),
            "Set Trade budget or SSF stock limits and track your stash currency stacks.",
            "Modes",
            "◈ Switch between Trade budget, [[craft_wallet|SSF Owned-Only]], and Owned=Free valuation\n✓ Press **Ctrl+C** on stash stacks to sync quantities automatically",
            &["craft_wallet", "budget_survival_dp"],
        ),
    ];

    let mut wallet_tab_btn_weak: Option<glib::WeakRef<Button>> = None;
    for (tab_id, lbl, tip_body, sec_hdr, sec_body, kws) in subtab_specs {
        let btn = Button::with_label(&lbl);
        btn.add_css_class("craft-subtab");
        if sub_tab == tab_id {
            btn.add_css_class("active");
        }
        if tab_id == CraftSubTab::Wallet {
            wallet_tab_btn_weak = Some(btn.downgrade());
        }
        tips.attach(
            &btn,
            RichTooltip::new(lbl.clone(), "control", tip_body)
                .section(sec_hdr, sec_body)
                .keywords(kws),
        );
        let st_c = Rc::clone(&craft_state);
        let ui_c = ui.clone();
        btn.connect_clicked(move |_| {
            let (changed, flush_wallet) = {
                let mut st = st_c.borrow_mut();
                if st.sub_tab == tab_id {
                    (false, false)
                } else {
                    st.sub_tab = tab_id;
                    let flush = st.wallet_dirty && tab_id != CraftSubTab::Wallet;
                    (true, flush)
                }
            };
            if flush_wallet {
                ui_c.ensure_craft_report_requested();
            }
            if changed {
                ui_c.rerender_craft_panel();
            }
        });
        top_bar.append(&btn);
    }

    let spacer = GtkBox::new(Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    top_bar.append(&spacer);

    let (status_short, _) = format_compact_craft_status(&report);
    let status_lbl = Label::new(Some(&format!("{status_short} · iLv {}", report.item.ilvl)));
    status_lbl.add_css_class("subtitle");
    status_lbl.set_valign(Align::Center);
    top_bar.append(&status_lbl);

    let collapse_btn = Button::with_label("⤡ Compact");
    collapse_btn.add_css_class("drawer-collapse-btn");
    collapse_btn.set_valign(Align::Center);
    tips.attach(&collapse_btn, explain_craft_expand_button(true));
    {
        let ui_c = ui.clone();
        collapse_btn.connect_clicked(move |_| ui_c.toggle_craft_expand());
    }
    top_bar.append(&collapse_btn);
    body.append(&top_bar);
    body.append(&rule());

    match sub_tab {
        CraftSubTab::PlanAndRisk => build_plan_and_risk_subtab(
            body,
            candidate_raw,
            slot_name,
            report,
            eval_ctx,
            wallet,
            divine_ex_rate,
            ui,
            craft_state,
            tips,
            scroll_max_h,
        ),
        CraftSubTab::VirtualBench => build_virtual_bench_subtab(
            body,
            candidate_raw,
            slot_name,
            report,
            divine_ex_rate,
            ui,
            craft_state,
            tips,
            scroll_max_h,
        ),
        CraftSubTab::PoolAndEssences => build_pool_and_essences_subtab(
            body,
            candidate_raw,
            report,
            pool_index,
            pool_filter,
            search_query,
            ui,
            craft_state,
            tips,
            scroll_max_h,
        ),
        CraftSubTab::Wallet => build_wallet_subtab(
            body,
            candidate_raw,
            wallet,
            divine_ex_rate,
            craft_state,
            wallet_tab_btn_weak,
            ui,
            tips,
            scroll_max_h,
        ),
    }
}
