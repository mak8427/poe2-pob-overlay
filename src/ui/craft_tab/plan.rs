use super::compact::{
    build_fracture_strip, build_mod_risk_ladder, build_pre_lock_guard, build_safety_warnings,
    build_whittling_strip, build_whittling_unavailable_tooltip,
};
use super::next_moves::build_next_moves_section;
use super::plan_mc::{
    build_craft_vs_buy_strip, build_mc_distribution_section, build_recipe_step_row,
};
use super::pool_index::{
    pool_entry_to_target_spec, short_target_label, suggest_extra_targets_from_index,
};
use super::risk_format::{item_can_be_locked, slot_short_code};
use super::state::{
    CraftEvalContext, CraftPoolFilter, CraftSubTab, CraftUiState, PinnedCraftPlan, PlanLeftHandle,
};
use super::{
    craft_section_header, provenance_tip_summary, provenance_ui_meta, wrap_craft_scroll_scaled,
};
use crate::craft::{
    CraftPlanReport, CraftTargetSpec, CraftVsBuyVerdict, DeterministicCraftReport, ItemRarity,
    SolveMode, WalletState,
};
use crate::ui::OverlayUi;
use crate::ui::format::clear_box;
use crate::ui::tooltip::TooltipManager;
use crate::ui::tooltip_content::{
    RichTooltip, explain_base_craft_hint, explain_craft_solve_mode, explain_craft_target_chip,
};
use gtk4::glib;
use gtk4::pango::EllipsizeMode;
use gtk4::prelude::*;
use gtk4::{Align, Box as GtkBox, Button, Grid, Label, Orientation};
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Clone)]
struct PlanLeftCtx {
    candidate_raw: String,
    slot_name: String,
    report: Rc<DeterministicCraftReport>,
    eval_ctx: CraftEvalContext,
    wallet: WalletState,
    div_rate: f64,
    ui: OverlayUi,
    craft_state: Rc<RefCell<CraftUiState>>,
    tips: TooltipManager,
}

impl PlanLeftCtx {
    /// Returns a callback that refreshes ONLY the left Plan column while keeping the right
    /// risk-audit column mounted.
    fn make_refresh_left(&self, left_w: &glib::WeakRef<GtkBox>) -> impl Fn() + 'static {
        let lw = left_w.clone();
        let ctx_c = self.clone();
        move || {
            ctx_c.tips.hide_all();
            if let Some(lbox) = lw.upgrade() {
                populate_plan_left_column(&lbox, &ctx_c);
            }
        }
    }
}

/// Refreshes ONLY the mounted Plan & Risk left column in-place (P9-8), returning `true` when
/// the WeakRef is live and matches `expected_raw` (or `None` to match any mounted plan).
pub(crate) fn try_refresh_plan_left_in_place(
    craft_state: &Rc<RefCell<CraftUiState>>,
    expected_raw: Option<&str>,
    ui: OverlayUi,
) -> bool {
    let handle = {
        let st = craft_state.borrow();
        let Some(ref h) = st.plan_left_box else {
            return false;
        };
        if let Some(raw) = expected_raw
            && h.candidate_raw != raw
        {
            return false;
        }
        h.clone()
    };
    let Some(left_box) = handle.left_box.upgrade() else {
        return false;
    };
    handle.tips.hide_all();
    let ctx = PlanLeftCtx {
        candidate_raw: handle.candidate_raw,
        slot_name: handle.slot_name,
        report: handle.report,
        eval_ctx: handle.eval_ctx,
        wallet: handle.wallet,
        div_rate: handle.div_rate,
        ui,
        craft_state: Rc::clone(craft_state),
        tips: handle.tips,
    };
    populate_plan_left_column(&left_box, &ctx);
    true
}

fn build_target_mods_header(selected_len: usize, ctx: &PlanLeftCtx) -> GtkBox {
    let tgt_hdr_row = GtkBox::new(Orientation::Horizontal, 6);
    let tgt_hdr = craft_section_header(
        &format!(
            "TARGET MODS ({}/{})",
            selected_len,
            crate::craft::MAX_TARGETS
        ),
        RichTooltip::new(
            "Crafting Target Modifiers",
            "mechanic",
            "Pick 1 to 4 target mods for the [[craft_mdp_plan|Craft Planner]] to solve.",
        )
        .section(
            "Controls",
            "✦ Click a target's tier chip to cycle **T1 / T2+ / T3+** ([[mod_tier]])\n⚒ Add more mods from **Pool & Essences** at this base's [[ilvl_breakpoints|iLvl]]",
        )
        .keywords(&["craft_mdp_plan", "mod_tier", "ilvl_breakpoints"]),
        &ctx.tips,
    );
    tgt_hdr.set_hexpand(true);
    tgt_hdr_row.append(&tgt_hdr);

    let pick_btn = Button::with_label("+ Pick from Pool");
    pick_btn.add_css_class("craft-mini-btn");
    pick_btn.set_valign(Align::Center);
    ctx.tips.attach_lazy(&pick_btn, || {
        RichTooltip::new(
            "Pick Target Mods from Pool",
            "control",
            "Opens Pool & Essences to search legal mods and add them with [+Plan].",
        )
        .section(
            "Tip",
            "⚒ Select up to **4 targets** for the [[craft_mdp_plan|Craft Planner]] to optimize together.",
        )
        .keywords(&["craft_mdp_plan"])
    });
    {
        let st_c = Rc::clone(&ctx.craft_state);
        let ui_c = ctx.ui.clone();
        pick_btn.connect_clicked(move |_| {
            {
                let mut st = st_c.borrow_mut();
                st.sub_tab = CraftSubTab::PoolAndEssences;
                if st.pool_filter == CraftPoolFilter::Essences {
                    st.pool_filter = CraftPoolFilter::All;
                }
            }
            ui_c.rerender_craft_panel();
        });
    }
    tgt_hdr_row.append(&pick_btn);
    tgt_hdr_row
}

fn build_active_target_grid(
    selected_targets: &[CraftTargetSpec],
    left_w: &glib::WeakRef<GtkBox>,
    ctx: &PlanLeftCtx,
) -> Grid {
    let tgt_grid = Grid::new();
    tgt_grid.set_column_homogeneous(true);
    tgt_grid.set_column_spacing(4);
    tgt_grid.set_row_spacing(4);

    for (idx, spec) in selected_targets.iter().enumerate() {
        let chip_box = GtkBox::new(Orientation::Horizontal, 3);
        chip_box.add_css_class("craft-target-chip");
        chip_box.add_css_class("active");

        let (slot_code, side_cls) = slot_short_code(spec.affix_type);
        let sl = Label::new(Some(slot_code));
        sl.add_css_class("affix-kind");
        if let Some(c) = side_cls {
            sl.add_css_class(c);
        }
        chip_box.append(&sl);

        let name_l = Label::new(Some(&spec.label));
        name_l.set_xalign(0.0);
        name_l.set_hexpand(true);
        name_l.set_ellipsize(EllipsizeMode::End);
        name_l.set_max_width_chars(18);
        chip_box.append(&name_l);

        let tier_txt = match spec.min_tier {
            1 => "T1",
            2 => "T2+",
            3 => "T3+",
            _ => "Any",
        };
        let tier_btn = Button::with_label(tier_txt);
        tier_btn.add_css_class("craft-mini-btn");
        tier_btn.add_css_class("active");
        {
            let st_c = Rc::clone(&ctx.craft_state);
            let rep_c = Rc::clone(&ctx.report);
            let refresh = ctx.make_refresh_left(left_w);
            tier_btn.connect_clicked(move |_| {
                st_c.borrow_mut().cycle_plan_target_tier(idx, &rep_c);
                refresh();
            });
        }
        chip_box.append(&tier_btn);

        let rm_btn = Button::with_label("×");
        rm_btn.add_css_class("craft-mini-btn");
        {
            let st_c = Rc::clone(&ctx.craft_state);
            let refresh = ctx.make_refresh_left(left_w);
            rm_btn.connect_clicked(move |_| {
                st_c.borrow_mut().remove_plan_target(idx);
                refresh();
            });
        }
        chip_box.append(&rm_btn);

        let lbl_owned = spec.label.clone();
        let mt = spec.min_tier;
        let mi = spec.min_ilvl;
        ctx.tips.attach_dynamic(&chip_box, move || {
            Some(explain_craft_target_chip(
                &lbl_owned, slot_code, mt, mi, true,
            ))
        });
        tgt_grid.attach(&chip_box, (idx % 2) as i32, (idx / 2) as i32, 1, 1);
    }
    tgt_grid
}

fn build_quick_add_row(
    selected_targets: &[CraftTargetSpec],
    left_w: &glib::WeakRef<GtkBox>,
    ctx: &PlanLeftCtx,
) -> Option<GtkBox> {
    let pool_index = ctx.craft_state.borrow_mut().pool_index_for(&ctx.report);
    let extras = suggest_extra_targets_from_index(&pool_index, selected_targets, 3);
    if extras.is_empty() {
        return None;
    }

    let qa_row = GtkBox::new(Orientation::Horizontal, 4);
    qa_row.set_halign(Align::Start);
    qa_row.set_margin_top(1);

    let qa_lbl = Label::new(Some("Quick add:"));
    qa_lbl.add_css_class("tbl-hdr");
    qa_lbl.set_valign(Align::Center);
    qa_row.append(&qa_lbl);

    for extra in extras {
        let short = short_target_label(&extra.stat_line, &extra.group);
        let (slot_code, _) = slot_short_code(extra.slot);
        let add_btn = Button::with_label(&format!("+ {short}"));
        add_btn.add_css_class("craft-mini-btn");
        add_btn.set_valign(Align::Center);
        let spec = pool_entry_to_target_spec(extra, &ctx.report, 2);
        let lbl_o = spec.label.clone();
        let mt = spec.min_tier;
        let mi = spec.min_ilvl;
        ctx.tips.attach_dynamic(&add_btn, move || {
            Some(explain_craft_target_chip(&lbl_o, slot_code, mt, mi, false))
        });
        {
            let st_c = Rc::clone(&ctx.craft_state);
            let refresh = ctx.make_refresh_left(left_w);
            add_btn.connect_clicked(move |_| {
                let _ = st_c.borrow_mut().add_plan_target(spec.clone());
                refresh();
            });
        }
        qa_row.append(&add_btn);
    }
    Some(qa_row)
}

fn build_provenance_pill(plan_report: Option<&Rc<CraftPlanReport>>, ctx: &PlanLeftCtx) -> Label {
    let active_prov = plan_report
        .map(|p| p.provenance)
        .unwrap_or(ctx.report.weight_provenance);
    let (prov_lbl, prov_cls, _) = provenance_ui_meta(active_prov);
    let prov_pill = Label::new(Some(prov_lbl));
    prov_pill.add_css_class("prov-pill");
    prov_pill.add_css_class(prov_cls);
    prov_pill.set_valign(Align::Center);
    ctx.tips.attach(
        &prov_pill,
        RichTooltip::new(
            format!("Odds Source: {}", active_prov.badge_label()),
            "mechanic",
            provenance_tip_summary(active_prov),
        )
        .section(
            "Reading The Badge",
            "✦ **Det**: guaranteed step or exact rule\n◈ **Cal Est. / Range Est.**: weighted pool odds ([[craft_weights_provenance|mod weight data]])",
        )
        .keywords(&["craft_weights_provenance"]),
    );
    prov_pill
}

fn build_solve_controls_row(
    selected_targets: &[CraftTargetSpec],
    solve_mode: SolveMode,
    plan_loading: bool,
    plan_report: Option<&Rc<CraftPlanReport>>,
    left_w: &glib::WeakRef<GtkBox>,
    ctx: &PlanLeftCtx,
) -> GtkBox {
    let mode_row = GtkBox::new(Orientation::Horizontal, 5);
    mode_row.set_margin_top(2);
    let mut mode_btns: Vec<(SolveMode, Button)> = Vec::with_capacity(3);
    for (mode_id, lbl) in [
        (SolveMode::MinExpectedCost, "Min EV"),
        (SolveMode::MaxBudgetSurvival, "Max Budget %"),
        (SolveMode::SsfOwnedOnly, "SSF"),
    ] {
        let btn = Button::with_label(lbl);
        btn.add_css_class("wallet-pill");
        if solve_mode == mode_id {
            btn.add_css_class("active");
        }
        ctx.tips.attach(&btn, explain_craft_solve_mode(mode_id));
        mode_row.append(&btn);
        mode_btns.push((mode_id, btn));
    }
    let weak_mode_btns: Vec<(SolveMode, glib::WeakRef<Button>)> =
        mode_btns.iter().map(|(m, b)| (*m, b.downgrade())).collect();
    for (mode_id, btn) in mode_btns {
        let st_c = Rc::clone(&ctx.craft_state);
        let btns_w = weak_mode_btns.clone();
        let refresh = ctx.make_refresh_left(left_w);
        btn.connect_clicked(move |_| {
            let (changed, cancelled_loading) = st_c.borrow_mut().set_solve_mode(mode_id);
            if changed {
                if cancelled_loading {
                    refresh();
                } else {
                    for (other_m, bw) in &btns_w {
                        if let Some(b) = bw.upgrade() {
                            if *other_m == mode_id {
                                b.add_css_class("active");
                            } else {
                                b.remove_css_class("active");
                            }
                        }
                    }
                }
            }
        });
    }

    let solve_spacer = GtkBox::new(Orientation::Horizontal, 0);
    solve_spacer.set_hexpand(true);
    mode_row.append(&solve_spacer);

    let solve_btn = Button::with_label(if plan_loading {
        "Solving…"
    } else {
        "Solve Plan"
    });
    solve_btn.add_css_class("craft-expand-btn");
    solve_btn.set_sensitive(!plan_loading && !selected_targets.is_empty() && ctx.report.craftable);
    ctx.tips.attach_lazy(&solve_btn, || {
        RichTooltip::new(
            "Solve Multi-Step Craft Plan",
            "control",
            "Finds the best crafting path and verifies real cost odds across 10,000 simulated crafts.",
        )
        .section(
            "What You Get",
            "⚒ Optimal [[craft_mdp_plan|branching recipe]] with Hit and Miss recovery steps\n◈ 10,000-trial [[mc_percentiles|cost percentiles]] (p10 / p50 / p90) and [[budget_survival_dp|budget odds]]",
        )
        .keywords(&["craft_mdp_plan", "mc_percentiles", "budget_survival_dp"])
    });
    {
        let ui_c = ctx.ui.clone();
        let st_c = Rc::clone(&ctx.craft_state);
        let raw_c = ctx.candidate_raw.clone();
        let slot_c = ctx.slot_name.clone();
        let tgts_c = selected_targets.to_vec();
        let budget_c = ctx.wallet.budget_ex;
        solve_btn.connect_clicked(move |_| {
            let live_mode = st_c.borrow().solve_mode;
            ui_c.request_solve_craft_plan(
                raw_c.clone(),
                slot_c.clone(),
                tgts_c.clone(),
                live_mode,
                budget_c,
            );
        });
    }
    mode_row.append(&solve_btn);
    mode_row.append(&build_provenance_pill(plan_report, ctx));
    mode_row
}

fn build_solved_plan_actions(
    plan: &Rc<CraftPlanReport>,
    selected_targets: &[CraftTargetSpec],
    is_pinned: bool,
    ctx: &PlanLeftCtx,
) -> GtkBox {
    let act_row = GtkBox::new(Orientation::Horizontal, 6);
    act_row.set_margin_top(3);

    let bench_btn = Button::with_label("Test in Virtual Bench");
    bench_btn.add_css_class("drawer-act-btn");
    ctx.tips.attach_lazy(&bench_btn, || {
        RichTooltip::new(
            "Test Plan in Virtual Bench",
            "control",
            "Loads this item into the risk-free [[virtual_craft_bench|Virtual Bench]] to practice these orbs.",
        )
        .section(
            "Why Test First",
            "⚒ Roll real PoE 2 mod pools with **50-step Undo** and zero currency spent\n⚔ Run **PoB Diff** to check live [[combo_dps|DPS]] and [[ehp|EHP]] changes",
        )
        .keywords(&["virtual_craft_bench", "combo_dps", "ehp"])
    });
    {
        let st_c = Rc::clone(&ctx.craft_state);
        let rep_c = Rc::clone(&ctx.report);
        let raw_c = ctx.candidate_raw.clone();
        let ui_c = ctx.ui.clone();
        bench_btn.connect_clicked(move |_| {
            {
                let mut st = st_c.borrow_mut();
                st.ensure_bench_initialized(&raw_c, &rep_c);
                st.sub_tab = CraftSubTab::VirtualBench;
            }
            ui_c.rerender_craft_panel();
        });
    }
    act_row.append(&bench_btn);

    let pin_btn = Button::with_label(if is_pinned {
        "✓ Pinned to Compact"
    } else {
        "Pin Plan to Compact"
    });
    pin_btn.add_css_class("craft-expand-btn");
    ctx.tips.attach_lazy(&pin_btn, || {
        RichTooltip::new(
            "Pin Plan to Compact Craft",
            "control",
            "Pins a 1-line tracker in Compact Craft that auto-checks your progress on Ctrl+C.",
        )
        .section(
            "Mid-Craft Tracking",
            "✓ Detects added or removed mods each time you copy this item\n⚒ Shows **Hit**, **Miss**, or **Bricked** and your next [[craft_mdp_plan|plan step]]",
        )
        .keywords(&["craft_mdp_plan"])
    });
    {
        let st_c = Rc::clone(&ctx.craft_state);
        let plan_c = Rc::clone(plan);
        let rep_c = Rc::clone(&ctx.report);
        let raw_c = ctx.candidate_raw.clone();
        let tgts_c = selected_targets.to_vec();
        let ui_c = ctx.ui.clone();
        pin_btn.connect_clicked(move |btn| {
            {
                let mut st = st_c.borrow_mut();
                st.last_pinned_plan = Some(PinnedCraftPlan {
                    base_name: rep_c.item.base_name.clone(),
                    item_type: rep_c.item.item_type.clone(),
                    item_raw: raw_c.clone(),
                    item_state: rep_c.item.clone(),
                    targets: tgts_c.clone(),
                    plan: Rc::clone(&plan_c),
                    last_diff: None,
                });
            }
            btn.set_label("✓ Pinned to Compact");
            ui_c.show_status_toast("✓ Plan pinned to Compact Craft tracker", false);
        });
    }
    act_row.append(&pin_btn);
    act_row
}

fn build_solved_plan_section(
    left: &GtkBox,
    plan: &Rc<CraftPlanReport>,
    selected_targets: &[CraftTargetSpec],
    is_pinned: bool,
    ctx: &PlanLeftCtx,
) {
    if let Some(ref mc) = plan.mc_summary {
        build_mc_distribution_section(left, mc, plan.budget_ex, ctx.div_rate, &ctx.tips);
    }
    if let Some(ref w) = plan.warning {
        let ws = GtkBox::new(Orientation::Horizontal, 5);
        ws.add_css_class("craft-strip");
        ws.add_css_class("warn");
        let wl = Label::new(Some(&format!("⚠ {w}")));
        wl.set_xalign(0.0);
        wl.set_wrap(true);
        wl.add_css_class("advice-text");
        ws.append(&wl);
        left.append(&ws);
    }

    left.append(&craft_section_header(
        &format!("BRANCHING CRAFT RECIPE ({} STEPS)", plan.steps.len()),
        RichTooltip::new(
            "Optimal Branching Recipe",
            "mechanic",
            "Step-by-step legal PoE 2 crafting path with Hit and Miss branches and live costs.",
        )
        .section(
            "How To Follow",
            "⚒ Follow **Step 1** first; hover any row for full odds and [[mc_percentiles|cost math]]\n✓ Green checks mark orbs already owned in your [[craft_wallet|Crafting Wallet]]",
        )
        .keywords(&["craft_mdp_plan", "mc_percentiles", "craft_wallet"]),
        &ctx.tips,
    ));

    let step_list = GtkBox::new(Orientation::Vertical, 1);
    for (i, step) in plan.steps.iter().enumerate() {
        build_recipe_step_row(&step_list, step, i == 0, ctx.div_rate, &ctx.tips);
    }
    if plan.steps.is_empty() {
        let done_l = Label::new(Some(&plan.compact_tracker_line));
        done_l.set_xalign(0.0);
        done_l.add_css_class("diff-pos");
        step_list.append(&done_l);
    }
    left.append(&step_list);
    left.append(&build_solved_plan_actions(
        plan,
        selected_targets,
        is_pinned,
        ctx,
    ));
}

fn populate_plan_left_column(left: &GtkBox, ctx: &PlanLeftCtx) {
    clear_box(left);

    let (selected_targets, solve_mode, move_goal, plan_loading, plan_report, plan_error, is_pinned) = {
        let st = ctx.craft_state.borrow();
        let cur_plan = st.plan_report_for(&ctx.candidate_raw);
        let pinned_same = st
            .last_pinned_plan
            .as_ref()
            .zip(cur_plan.as_ref())
            .is_some_and(|(p, cur)| Rc::ptr_eq(&p.plan, cur));
        (
            st.selected_targets.clone(),
            st.solve_mode,
            st.move_goal,
            st.plan_loading,
            cur_plan,
            st.plan_error.clone(),
            pinned_same,
        )
    };

    left.append(&build_target_mods_header(selected_targets.len(), ctx));

    let left_w = left.downgrade();
    if !selected_targets.is_empty() {
        left.append(&build_active_target_grid(&selected_targets, &left_w, ctx));
    }
    if selected_targets.len() < crate::craft::MAX_TARGETS
        && let Some(qa_row) = build_quick_add_row(&selected_targets, &left_w, ctx)
    {
        left.append(&qa_row);
    }

    left.append(&build_solve_controls_row(
        &selected_targets,
        solve_mode,
        plan_loading,
        plan_report.as_ref(),
        &left_w,
        ctx,
    ));

    if let Some(ref err) = plan_error {
        let es = GtkBox::new(Orientation::Horizontal, 5);
        es.add_css_class("craft-strip");
        es.add_css_class("danger");
        let el = Label::new(Some(&format!("✕ {err}")));
        el.set_xalign(0.0);
        el.set_wrap(true);
        el.add_css_class("advice-text");
        es.append(&el);
        left.append(&es);
    }

    let verdict_for_strip = plan_report
        .as_ref()
        .map(|p| p.craft_vs_buy_verdict.clone())
        .unwrap_or_else(|| CraftVsBuyVerdict::UnpricedCheckTrade2 {
            expected_craft_ex: 0.0,
            reason: "Compare live Trade2 instant buyouts for these target mods before slamming."
                .to_string(),
        });
    build_craft_vs_buy_strip(
        left,
        &verdict_for_strip,
        &ctx.report.item,
        &selected_targets,
        ctx.div_rate,
        ctx.ui.clone(),
        &ctx.tips,
    );

    if let Some(ref plan) = plan_report {
        build_solved_plan_section(left, plan, &selected_targets, is_pinned, ctx);
    } else {
        build_next_moves_section(
            left,
            &ctx.report,
            move_goal,
            ctx.eval_ctx,
            ctx.div_rate,
            5,
            true,
            false,
            ctx.ui.clone(),
            &ctx.tips,
        );
        let hint_l = Label::new(Some(
            "Adjust target mods above and click Solve Plan for 10,000-trial cost odds and branching recipe.",
        ));
        hint_l.set_xalign(0.0);
        hint_l.set_wrap(true);
        hint_l.add_css_class("subtitle");
        hint_l.set_margin_top(2);
        left.append(&hint_l);
    }
}

fn build_deterministic_mechanics_section(
    right: &GtkBox,
    report: &DeterministicCraftReport,
    tips: &TooltipManager,
) {
    right.append(&craft_section_header(
        "DETERMINISTIC MECHANICS",
        RichTooltip::new(
            "Whittling & Fracturing Mechanics",
            "mechanic",
            "Exact PoE 2 1.0 targeting rules for [[whittling|Omen of Whittling]] and [[fracturing_orb|Fracturing Orb]].",
        )
        .section(
            "Rules Checked",
            "⚒ **Whittling**: removes the lowest non-fractured mod level (**All**, **Sinistral**, **Dextral**)\n✦ **Fracture**: exact lock odds, including the **1-in-3** unrevealed [[desecrated_mods|Desecrated]] trick",
        )
        .keywords(&["whittling", "fracturing_orb", "desecrated_mods"]),
        tips,
    ));
    if !report.craftable || report.item.rarity != ItemRarity::Rare {
        let strip = GtkBox::new(Orientation::Vertical, 1);
        strip.add_css_class("craft-strip");
        let hdr = Label::new(Some("WHITTLING (ALL)"));
        hdr.set_xalign(0.0);
        hdr.add_css_class("tbl-hdr");
        strip.append(&hdr);
        let msg = if !report.craftable && report.item.rarity == ItemRarity::Rare {
            format!(
                "Item is locked ({}): Omen of Whittling cannot be applied.",
                report.status_label
            )
        } else {
            "Requires a Rare item: Chaos Orbs cannot be used on Magic or Normal items.".to_string()
        };
        let body_l = Label::new(Some(&msg));
        body_l.set_xalign(0.0);
        body_l.set_wrap(true);
        body_l.set_max_width_chars(44);
        body_l.add_css_class("subtitle");
        strip.append(&body_l);
        tips.attach(&strip, build_whittling_unavailable_tooltip(report));
        right.append(&strip);
    } else {
        build_whittling_strip(right, "WHITTLING (ALL)", &report.whittling, tips);
        if let Some(ref sin) = report.whittling_sinistral {
            build_whittling_strip(right, "SINISTRAL ERASURE (PREFIX)", sin, tips);
        }
        if let Some(ref dex) = report.whittling_dextral {
            build_whittling_strip(right, "DEXTRAL ERASURE (SUFFIX)", dex, tips);
        }
    }
    build_fracture_strip(right, report, tips);
}

fn build_base_ilvl_breakpoints_section(
    right: &GtkBox,
    report: &DeterministicCraftReport,
    tips: &TooltipManager,
) {
    right.append(&craft_section_header(
        "BASE & ILVL BREAKPOINTS",
        explain_base_craft_hint(&report.base_hint),
        tips,
    ));
    let base_box = GtkBox::new(Orientation::Vertical, 2);
    base_box.add_css_class("craft-strip");
    if report.base_hint.worth_crafting {
        base_box.add_css_class("good");
    } else if !report.base_hint.missed_breakpoints.is_empty() {
        base_box.add_css_class("warn");
    }
    let base_hdr = Label::new(Some(&format!(
        "{} · iLv {} · {}P/{}S ({}P/{}S open)",
        report.item.base_name,
        report.item.ilvl,
        report.item.max_prefixes,
        report.item.max_suffixes,
        report.item.open_prefixes,
        report.item.open_suffixes,
    )));
    base_hdr.set_xalign(0.0);
    base_hdr.set_wrap(true);
    base_hdr.add_css_class("tbl-new");
    base_box.append(&base_hdr);

    if !report.base_hint.headline.trim().is_empty() {
        let hl = Label::new(Some(report.base_hint.headline.trim()));
        hl.set_xalign(0.0);
        hl.set_wrap(true);
        hl.add_css_class("advice-text");
        base_box.append(&hl);
    }
    for u in &report.base_hint.unlocked_highlights {
        let l = Label::new(Some(&format!("✓ {u}")));
        l.set_xalign(0.0);
        l.set_wrap(true);
        l.add_css_class("diff-pos");
        base_box.append(&l);
    }
    for m in &report.base_hint.missed_breakpoints {
        let l = Label::new(Some(&format!("✕ {m}")));
        l.set_xalign(0.0);
        l.set_wrap(true);
        l.add_css_class("diff-warn");
        base_box.append(&l);
    }
    tips.attach(&base_box, explain_base_craft_hint(&report.base_hint));
    right.append(&base_box);
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_plan_and_risk_subtab(
    body: &GtkBox,
    candidate_raw: &str,
    slot_name: &str,
    report: Rc<DeterministicCraftReport>,
    eval_ctx: CraftEvalContext,
    wallet: &WalletState,
    divine_ex_rate: f64,
    ui: OverlayUi,
    craft_state: Rc<RefCell<CraftUiState>>,
    tips: &TooltipManager,
    scroll_max_h: i32,
) {
    let div_rate = if divine_ex_rate.is_finite() && divine_ex_rate > 1.0 {
        divine_ex_rate
    } else {
        100.0
    };

    let cols = GtkBox::new(Orientation::Horizontal, 10);
    cols.add_css_class("craft-cols");
    cols.set_homogeneous(false);

    let left = GtkBox::new(Orientation::Vertical, 4);
    left.set_hexpand(true);
    craft_state.borrow_mut().plan_left_box = Some(PlanLeftHandle {
        left_box: left.downgrade(),
        candidate_raw: candidate_raw.to_string(),
        slot_name: slot_name.to_string(),
        report: Rc::clone(&report),
        eval_ctx,
        wallet: wallet.clone(),
        div_rate,
        tips: tips.clone(),
    });
    let left_ctx = PlanLeftCtx {
        candidate_raw: candidate_raw.to_string(),
        slot_name: slot_name.to_string(),
        report: Rc::clone(&report),
        eval_ctx,
        wallet: wallet.clone(),
        div_rate,
        ui,
        craft_state,
        tips: tips.clone(),
    };
    populate_plan_left_column(&left, &left_ctx);

    let right = GtkBox::new(Orientation::Vertical, 4);
    right.add_css_class("craft-col-right");
    right.set_size_request(340, -1);

    if !report.safety_warnings.is_empty() {
        build_safety_warnings(&right, &report.safety_warnings, tips);
    }
    build_mod_risk_ladder(&right, &report, true, tips);
    build_deterministic_mechanics_section(&right, &report, tips);
    if item_can_be_locked(&report.item) {
        build_pre_lock_guard(&right, &report.pre_lock_checklist, true, tips);
    }
    build_base_ilvl_breakpoints_section(&right, &report, tips);

    cols.append(&left);
    cols.append(&right);
    wrap_craft_scroll_scaled(body, &cols, (scroll_max_h - 50).max(200));
}
