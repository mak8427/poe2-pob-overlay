use super::bench_ops::{
    BenchOrbButton, apply_bench_orb_with_omens, bench_orb_display_cost_ex, bench_orb_family_class,
    bench_orb_is_ineligible, resolve_bench_orb_action,
};
use super::bench_refresh::{
    BenchOrbHandle, VirtualBenchHandles, refresh_bench_orb_buttons, refresh_bench_picker_in_place,
    refresh_virtual_bench_in_place,
};
use super::state::{CraftUiState, VirtualBenchOmens};
use super::{craft_section_header, wrap_craft_scroll_scaled};
use crate::craft::{CraftItemState, CraftPool, DeterministicCraftReport, WeightTable};
use crate::price::economy::EconomySnapshot;
use crate::ui::OverlayUi;
use crate::ui::format::{format_price_ex, set_css_class};
use crate::ui::tooltip::TooltipManager;
use crate::ui::tooltip_content::{
    RichTooltip, explain_virtual_bench_omen, explain_virtual_bench_orb,
};
use gtk4::glib;
use gtk4::pango::EllipsizeMode;
use gtk4::prelude::*;
use gtk4::{Align, Box as GtkBox, Button, FlowBox, Grid, Label, Orientation, SelectionMode};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

type OmenCheckFn = fn(VirtualBenchOmens) -> bool;
type BenchOmenSpec = (
    &'static str,
    &'static str,
    OmenCheckFn,
    &'static str,
    fn(&mut VirtualBenchOmens),
);

const BENCH_OMEN_SPECS: [BenchOmenSpec; 6] = [
    (
        "Whittling",
        "Whittling",
        |o| o.whittling,
        "Forces Chaos Orb to remove the lowest required mod iLvl.",
        |o| o.whittling = !o.whittling,
    ),
    (
        "Sinistral",
        "Sinistral",
        |o| o.sinistral,
        "Restricts Exalt, Whittling Erasure, Annul, or Bone Necromancy to Prefixes.",
        |o| {
            o.sinistral = !o.sinistral;
            if o.sinistral {
                o.dextral = false;
            }
        },
    ),
    (
        "Dextral",
        "Dextral",
        |o| o.dextral,
        "Restricts Exalt, Whittling Erasure, Annul, or Bone Necromancy to Suffixes.",
        |o| {
            o.dextral = !o.dextral;
            if o.dextral {
                o.sinistral = false;
            }
        },
    ),
    (
        "2× Exalt",
        "Omen of Greater Exaltation",
        |o| o.greater_ex,
        "Makes your next Exalt, Greater Exalt, or Perfect Exalt add TWO modifiers instead of one (combines with Sinistral/Dextral).",
        |o| o.greater_ex = !o.greater_ex,
    ),
    (
        "Crystallise",
        "Crystallisation",
        |o| o.crystallisation,
        "Protects the opposite side when applying Perfect Essences from Pool & Essences.",
        |o| o.crystallisation = !o.crystallisation,
    ),
    (
        "Echoes",
        "Abyssal Echoes",
        |o| o.abyssal_echoes,
        "Enables 1-time Well of Souls reroll on Abyssal Bone unveils.",
        |o| o.abyssal_echoes = !o.abyssal_echoes,
    ),
];

const BENCH_ORB_LIST: [BenchOrbButton; 12] = [
    BenchOrbButton::Exalt,
    BenchOrbButton::GreaterExalt,
    BenchOrbButton::PerfectExalt,
    BenchOrbButton::Chaos,
    BenchOrbButton::GreaterChaos,
    BenchOrbButton::Annul,
    BenchOrbButton::Fracture,
    BenchOrbButton::Alchemy,
    BenchOrbButton::Regal,
    BenchOrbButton::Transmute,
    BenchOrbButton::Augment,
    BenchOrbButton::AbyssalBone,
];

struct BenchInitSnapshot {
    item: CraftItemState,
    omens: VirtualBenchOmens,
    pob_loading: bool,
    pool: Option<Arc<CraftPool>>,
    economy: Option<Arc<EconomySnapshot>>,
}

struct BenchLeftParts {
    column: GtkBox,
    sim_hdr: Label,
    undo_btn: Button,
    reset_btn: Button,
    pob_btn: Button,
    kpi_container: GtkBox,
    mods_hdr: Label,
    sim_mods_box: GtkBox,
    picker_container: GtkBox,
    add_toggle: Button,
    live_foot: Label,
}

fn build_bench_toolbar(
    slot_name: &str,
    pob_loading: bool,
    ui: &OverlayUi,
    craft_state: &Rc<RefCell<CraftUiState>>,
    tips: &TooltipManager,
) -> (GtkBox, Button, Button, Button) {
    let toolbar = GtkBox::new(Orientation::Horizontal, 5);
    let undo_btn = Button::with_label("Undo (0)");
    undo_btn.add_css_class("drawer-act-btn");
    toolbar.append(&undo_btn);

    let reset_btn = Button::with_label("Reset");
    reset_btn.add_css_class("drawer-act-btn");
    toolbar.append(&reset_btn);

    let spacer = GtkBox::new(Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    toolbar.append(&spacer);

    let pob_btn = Button::with_label(if pob_loading {
        "Evaluating…"
    } else {
        "⚡ PoB Diff"
    });
    pob_btn.add_css_class("craft-expand-btn");
    pob_btn.set_sensitive(!pob_loading);
    tips.attach_lazy(&pob_btn, || {
        RichTooltip::new(
            "Evaluate Virtual Item in PoB 2",
            "control",
            "Simulates live [[combo_dps|DPS]], [[ehp|EHP]], and [[max_hit|Max Hit]] deltas against your loaded PoB 2 build.",
        )
        .section(
            "Safe Preview",
            "✓ Runs on your [[virtual_craft_bench|Virtual Bench]] item without replacing your real HUD item\n⚔ Shows exact stat gain or loss before you spend real currency",
        )
        .keywords(&["virtual_craft_bench", "combo_dps", "ehp", "max_hit"])
    });
    {
        let st_c = Rc::clone(craft_state);
        let ui_c = ui.clone();
        let slot_c = slot_name.to_string();
        pob_btn.connect_clicked(move |_| {
            let virt_raw = {
                let mut st = st_c.borrow_mut();
                let raw = st.bench.as_ref().map(|b| b.to_pob_clipboard_text());
                if raw.is_some() {
                    st.bench_pob_slot = Some(slot_c.clone());
                }
                raw
            };
            if let Some(raw) = virt_raw {
                ui_c.request_eval_virtual_bench_pob(raw, slot_c.clone());
            }
        });
    }
    toolbar.append(&pob_btn);
    (toolbar, undo_btn, reset_btn, pob_btn)
}

fn build_bench_left_column(
    slot_name: &str,
    pob_loading: bool,
    ui: &OverlayUi,
    craft_state: &Rc<RefCell<CraftUiState>>,
    tips: &TooltipManager,
) -> BenchLeftParts {
    let left = GtkBox::new(Orientation::Vertical, 4);
    left.set_size_request(355, -1);

    let sim_hdr = Label::new(None);
    sim_hdr.set_xalign(0.0);
    sim_hdr.set_ellipsize(EllipsizeMode::End);
    sim_hdr.add_css_class("tbl-new");
    left.append(&sim_hdr);

    let (toolbar, undo_btn, reset_btn, pob_btn) =
        build_bench_toolbar(slot_name, pob_loading, ui, craft_state, tips);
    left.append(&toolbar);

    let kpi_container = GtkBox::new(Orientation::Vertical, 1);
    left.append(&kpi_container);

    let mod_hdr_row = GtkBox::new(Orientation::Horizontal, 6);
    let mods_hdr = craft_section_header(
        "SIMULATED MODS (0)",
        RichTooltip::new(
            "Virtual Item Modifiers",
            "mechanic",
            "Edit simulated rolls, remove stats, or add any legal mod from this base's pool.",
        )
        .section(
            "Controls",
            "✦ **50%** / **100%**: set numeric roll within the mod's tier range\n⚒ **×**: strip a mod · **+ Add Mod**: inject any legal mod on the [[virtual_craft_bench|Virtual Bench]]",
        )
        .keywords(&["virtual_craft_bench", "mod_tier"]),
        tips,
    );
    mods_hdr.set_hexpand(true);
    mod_hdr_row.append(&mods_hdr);

    let add_toggle = Button::with_label("+ Add Mod");
    add_toggle.add_css_class("craft-mini-btn");
    add_toggle.set_valign(Align::Center);
    mod_hdr_row.append(&add_toggle);
    left.append(&mod_hdr_row);

    let sim_mods_box = GtkBox::new(Orientation::Vertical, 1);
    left.append(&sim_mods_box);

    let picker_container = GtkBox::new(Orientation::Vertical, 0);
    picker_container.set_visible(false);
    left.append(&picker_container);

    let live_foot = Label::new(None);
    live_foot.set_xalign(0.0);
    live_foot.add_css_class("subtitle");
    live_foot.set_margin_top(2);
    left.append(&live_foot);

    BenchLeftParts {
        column: left,
        sim_hdr,
        undo_btn,
        reset_btn,
        pob_btn,
        kpi_container,
        mods_hdr,
        sim_mods_box,
        picker_container,
        add_toggle,
        live_foot,
    }
}

fn build_bench_omen_flow(
    omens: VirtualBenchOmens,
    craft_state: &Rc<RefCell<CraftUiState>>,
    tips: &TooltipManager,
) -> (FlowBox, Vec<(OmenCheckFn, Button)>) {
    let omen_flow = FlowBox::new();
    omen_flow.add_css_class("stage-flow");
    omen_flow.set_selection_mode(SelectionMode::None);
    omen_flow.set_row_spacing(4);
    omen_flow.set_column_spacing(4);
    omen_flow.set_min_children_per_line(1);
    omen_flow.set_max_children_per_line(6);

    let mut omen_btns: Vec<(OmenCheckFn, Button)> = Vec::with_capacity(BENCH_OMEN_SPECS.len());
    for (btn_lbl, full_name, is_active_fn, detail, _) in BENCH_OMEN_SPECS {
        let btn = Button::with_label(btn_lbl);
        btn.add_css_class("craft-omen-toggle");
        if is_active_fn(omens) {
            btn.add_css_class("active");
        }
        {
            let st_c = Rc::clone(craft_state);
            tips.attach_dynamic(&btn, move || {
                let cur = is_active_fn(st_c.try_borrow().ok()?.bench_omens);
                Some(explain_virtual_bench_omen(full_name, cur, detail))
            });
        }
        omen_flow.insert(&btn, -1);
        if let Some(fc) = btn.parent() {
            fc.set_focusable(false);
        }
        omen_btns.push((is_active_fn, btn));
    }
    (omen_flow, omen_btns)
}

fn build_bench_orb_grid(
    snap: &BenchInitSnapshot,
    div_rate: f64,
    craft_state: &Rc<RefCell<CraftUiState>>,
    tips: &TooltipManager,
) -> (Grid, Vec<BenchOrbHandle>, Vec<(BenchOrbButton, Button)>) {
    let grid = Grid::new();
    grid.set_column_homogeneous(true);
    grid.set_column_spacing(4);
    grid.set_row_spacing(4);

    let mut orb_handles: Vec<BenchOrbHandle> = Vec::with_capacity(BENCH_ORB_LIST.len());
    let mut orb_buttons: Vec<(BenchOrbButton, Button)> = Vec::with_capacity(BENCH_ORB_LIST.len());

    for (i, orb) in BENCH_ORB_LIST.into_iter().enumerate() {
        let (_, short_lbl, _) = resolve_bench_orb_action(orb, snap.omens, &snap.item);
        let cost_ex = bench_orb_display_cost_ex(
            orb,
            snap.omens,
            &snap.item,
            snap.pool.as_deref(),
            snap.economy.as_deref(),
        );
        let btn = Button::new();
        let inner_box = GtkBox::new(Orientation::Vertical, 0);
        inner_box.set_halign(Align::Center);
        inner_box.set_valign(Align::Center);

        let name_l = Label::new(Some(short_lbl));
        name_l.add_css_class("craft-orb-name");
        name_l.set_halign(Align::Center);
        inner_box.append(&name_l);

        let price_l = Label::new(Some(&format_price_ex(cost_ex, div_rate)));
        price_l.add_css_class("craft-orb-price");
        price_l.set_halign(Align::Center);
        inner_box.append(&price_l);

        btn.set_child(Some(&inner_box));
        btn.add_css_class("craft-bench-orb");
        if let Some(fam) = bench_orb_family_class(orb) {
            btn.add_css_class(fam);
        }
        if bench_orb_is_ineligible(orb, &snap.item) {
            btn.add_css_class("orb-ineligible");
        }
        btn.set_sensitive(snap.pool.is_some());
        {
            let st_c = Rc::clone(craft_state);
            tips.attach_dynamic(&btn, move || {
                let st = st_c.try_borrow().ok()?;
                let item = &st.bench.as_ref()?.item;
                let (_, lbl, det) = resolve_bench_orb_action(orb, st.bench_omens, item);
                let c_ex = bench_orb_display_cost_ex(
                    orb,
                    st.bench_omens,
                    item,
                    st.pool.as_deref(),
                    st.economy.as_deref(),
                );
                Some(explain_virtual_bench_orb(lbl, c_ex, det, div_rate))
            });
        }
        orb_handles.push(BenchOrbHandle {
            orb,
            btn: btn.downgrade(),
            name_l: name_l.downgrade(),
            price_l: price_l.downgrade(),
        });
        grid.attach(&btn, (i % 3) as i32, (i / 3) as i32, 1, 1);
        orb_buttons.push((orb, btn));
    }
    (grid, orb_handles, orb_buttons)
}

fn wire_bench_omen_toggles(
    omen_btns: Vec<(OmenCheckFn, Button)>,
    orb_handles: &[BenchOrbHandle],
    craft_state: &Rc<RefCell<CraftUiState>>,
    div_rate: f64,
) {
    let weak_omens: Vec<(OmenCheckFn, glib::WeakRef<Button>)> =
        omen_btns.iter().map(|(f, b)| (*f, b.downgrade())).collect();
    for ((_, btn), (_, _, _, _, toggle_fn)) in omen_btns.into_iter().zip(BENCH_OMEN_SPECS) {
        let st_c = Rc::clone(craft_state);
        let om_w = weak_omens.clone();
        let orbs_c = orb_handles.to_vec();
        btn.connect_clicked(move |_| {
            let (new_omens, item_opt, pool_c, econ_c) = {
                let mut st = st_c.borrow_mut();
                toggle_fn(&mut st.bench_omens);
                (
                    st.bench_omens,
                    st.bench.as_ref().map(|b| b.item.clone()),
                    st.pool.clone(),
                    st.economy.clone(),
                )
            };
            for (chk_fn, bw) in &om_w {
                if let Some(b) = bw.upgrade() {
                    set_css_class(&b, "active", chk_fn(new_omens));
                }
            }
            if let Some(item) = item_opt.as_ref() {
                refresh_bench_orb_buttons(
                    &orbs_c,
                    new_omens,
                    item,
                    pool_c.as_deref(),
                    econ_c.as_deref(),
                    div_rate,
                );
            }
        });
    }
}

fn wire_bench_control_buttons(
    undo_btn: &Button,
    reset_btn: &Button,
    add_toggle: &Button,
    handles: &VirtualBenchHandles,
    craft_state: &Rc<RefCell<CraftUiState>>,
    report: &Rc<DeterministicCraftReport>,
    div_rate: f64,
) {
    {
        let st_c = Rc::clone(craft_state);
        let rep_c = Rc::clone(report);
        let h_c = handles.clone();
        undo_btn.connect_clicked(move |_| {
            {
                let mut st = st_c.borrow_mut();
                if let Some(ref mut b) = st.bench {
                    b.undo();
                }
                st.bench_status = None;
                st.cancel_bench_pob_eval();
            }
            refresh_virtual_bench_in_place(&h_c, &st_c, &rep_c, div_rate);
        });
    }
    {
        let st_c = Rc::clone(craft_state);
        let rep_c = Rc::clone(report);
        let h_c = handles.clone();
        reset_btn.connect_clicked(move |_| {
            {
                let mut st = st_c.borrow_mut();
                if let Some(ref mut b) = st.bench {
                    b.reset();
                }
                st.bench_status = None;
                st.cancel_bench_pob_eval();
            }
            refresh_virtual_bench_in_place(&h_c, &st_c, &rep_c, div_rate);
        });
    }
    {
        let st_c = Rc::clone(craft_state);
        let rep_c = Rc::clone(report);
        let h_c = handles.clone();
        add_toggle.connect_clicked(move |_| {
            {
                let mut st = st_c.borrow_mut();
                st.bench_picker_open = !st.bench_picker_open;
            }
            refresh_bench_picker_in_place(&h_c, &st_c, &rep_c, div_rate);
        });
    }
}

fn wire_bench_orb_clicks(
    orb_buttons: Vec<(BenchOrbButton, Button)>,
    handles: &VirtualBenchHandles,
    craft_state: &Rc<RefCell<CraftUiState>>,
    report: &Rc<DeterministicCraftReport>,
    div_rate: f64,
) {
    for (orb, btn) in orb_buttons {
        let st_c = Rc::clone(craft_state);
        let rep_c = Rc::clone(report);
        let h_c = handles.clone();
        btn.connect_clicked(move |_| {
            {
                let mut st = st_c.borrow_mut();
                let omens_now = st.bench_omens;
                let pool_c = st.pool.clone();
                let wt_c = st.weights.clone();
                let econ_c = st.economy.clone();
                if let (Some(b), Some(p)) = (st.bench.as_mut(), pool_c.as_deref()) {
                    let fallback_wt;
                    let wt_ref = match wt_c.as_deref() {
                        Some(w) => w,
                        None => {
                            fallback_wt = WeightTable::builtin_clean_room();
                            &fallback_wt
                        }
                    };
                    match apply_bench_orb_with_omens(
                        b,
                        orb,
                        omens_now,
                        p,
                        wt_ref,
                        econ_c.as_deref(),
                    ) {
                        Ok(summary) => {
                            st.bench_status = Some((summary, false));
                            st.cancel_bench_pob_eval();
                        }
                        Err(err) => {
                            st.bench_status = Some((err.to_string(), true));
                        }
                    }
                }
            }
            refresh_virtual_bench_in_place(&h_c, &st_c, &rep_c, div_rate);
        });
    }
}

struct BenchRightParts {
    column: GtkBox,
    omen_btns: Vec<(OmenCheckFn, Button)>,
    orb_handles: Vec<BenchOrbHandle>,
    orb_buttons: Vec<(BenchOrbButton, Button)>,
    status_box: GtkBox,
    log_hdr: Label,
    log_box: GtkBox,
}

fn build_bench_right_column(
    snap: &BenchInitSnapshot,
    div_rate: f64,
    craft_state: &Rc<RefCell<CraftUiState>>,
    tips: &TooltipManager,
) -> BenchRightParts {
    let right = GtkBox::new(Orientation::Vertical, 4);
    right.add_css_class("craft-col-right");
    right.set_hexpand(true);

    right.append(&craft_section_header(
        "ACTIVE OMENS",
        RichTooltip::new(
            "Virtual Bench Active Omens",
            "control",
            "Toggle active Omens before clicking Exalt, Chaos, Annul, or Abyssal Bone below.",
        )
        .section(
            "Omen Pairing",
            "⚒ **Whittling / Sinistral / Dextral**: steer [[whittling|Whittling]], Exalt, Annul, or Bone targets\n✦ **Crystallise / Echoes**: protect sides on [[crystallisation|Perfect Essences]] or reroll [[abyssal_echoes|Unveils]]",
        )
        .keywords(&[
            "virtual_craft_bench",
            "whittling",
            "crystallisation",
            "abyssal_echoes",
        ]),
        tips,
    ));
    let (omen_flow, omen_btns) = build_bench_omen_flow(snap.omens, craft_state, tips);
    right.append(&omen_flow);

    right.append(&craft_section_header(
        "CURRENCY BENCH",
        RichTooltip::new(
            "Simulated Currency Orbs",
            "control",
            "Click any orb to simulate it against the real PoE 2 1.0 modifier pool.",
        )
        .section(
            "Live Tracking",
            "◈ Tracks simulated currency spent\n✓ Every click supports **50-step Undo** and Reset on the [[virtual_craft_bench|Virtual Bench]]",
        )
        .keywords(&["virtual_craft_bench"]),
        tips,
    ));
    let (grid, orb_handles, orb_buttons) = build_bench_orb_grid(snap, div_rate, craft_state, tips);
    right.append(&grid);

    let status_box = GtkBox::new(Orientation::Vertical, 0);
    status_box.set_visible(false);
    right.append(&status_box);

    let log_hdr = craft_section_header(
        "BENCH LOG (0 STEPS)",
        RichTooltip::new(
            "Virtual Craft Step Log",
            "mechanic",
            "Newest-first log of every simulated orb, Omen, and mod change in this session.",
        )
        .section(
            "How To Use",
            "⚒ Review exact roll history and currency spent across your [[virtual_craft_bench|Virtual Bench]] session.",
        )
        .keywords(&["virtual_craft_bench"]),
        tips,
    );
    right.append(&log_hdr);

    let log_box = GtkBox::new(Orientation::Vertical, 2);
    right.append(&log_box);

    BenchRightParts {
        column: right,
        omen_btns,
        orb_handles,
        orb_buttons,
        status_box,
        log_hdr,
        log_box,
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_virtual_bench_subtab(
    body: &GtkBox,
    candidate_raw: &str,
    slot_name: &str,
    report: Rc<DeterministicCraftReport>,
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

    let snap = {
        let mut st = craft_state.borrow_mut();
        st.ensure_bench_initialized(candidate_raw, &report);
        let b = st.bench.as_ref().expect("bench initialized");
        BenchInitSnapshot {
            item: b.item.clone(),
            omens: st.bench_omens,
            pob_loading: st.bench_pob_loading,
            pool: st.pool.clone(),
            economy: st.economy.clone(),
        }
    };

    let cols = GtkBox::new(Orientation::Horizontal, 10);
    cols.add_css_class("craft-cols");
    cols.set_homogeneous(false);

    let left = build_bench_left_column(slot_name, snap.pob_loading, &ui, &craft_state, tips);
    let right = build_bench_right_column(&snap, div_rate, &craft_state, tips);

    let handles = VirtualBenchHandles {
        sim_hdr: left.sim_hdr.downgrade(),
        undo_btn: left.undo_btn.downgrade(),
        reset_btn: left.reset_btn.downgrade(),
        pob_btn: left.pob_btn.downgrade(),
        kpi_container: left.kpi_container.downgrade(),
        mods_hdr: left.mods_hdr.downgrade(),
        sim_mods_box: left.sim_mods_box.downgrade(),
        picker_container: left.picker_container.downgrade(),
        add_toggle: left.add_toggle.downgrade(),
        live_foot: left.live_foot.downgrade(),
        status_box: right.status_box.downgrade(),
        log_hdr: right.log_hdr.downgrade(),
        log_box: right.log_box.downgrade(),
        log_rendered_len: Rc::new(Cell::new(0)),
        orb_handles: right.orb_handles.clone(),
        tips: tips.clone(),
    };
    craft_state.borrow_mut().bench_handles = Some(handles.clone());

    wire_bench_omen_toggles(right.omen_btns, &right.orb_handles, &craft_state, div_rate);
    wire_bench_control_buttons(
        &left.undo_btn,
        &left.reset_btn,
        &left.add_toggle,
        &handles,
        &craft_state,
        &report,
        div_rate,
    );
    wire_bench_orb_clicks(right.orb_buttons, &handles, &craft_state, &report, div_rate);

    refresh_virtual_bench_in_place(&handles, &craft_state, &report, div_rate);

    cols.append(&left.column);
    cols.append(&right.column);
    wrap_craft_scroll_scaled(body, &cols, (scroll_max_h - 50).max(200));
}
