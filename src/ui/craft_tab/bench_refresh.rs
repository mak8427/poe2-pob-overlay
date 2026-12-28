use super::bench_ops::{
    BenchOrbButton, bench_orb_display_cost_ex, bench_orb_is_ineligible, format_bench_live_footer,
    resolve_bench_orb_action,
};
use super::pool_index::short_target_label;
use super::risk_format::slot_short_code;
use super::state::{BenchPobDelta, CraftUiState, VirtualBenchOmens};
use crate::craft::{
    AffixSlot, CraftItemState, CraftPool, DeterministicCraftReport, ItemRarity,
    VirtualBenchLogEntry,
};
use crate::price::economy::EconomySnapshot;
use crate::ui::format::{clear_box, fmt_diff, fmt_pct, format_price_ex, set_css_class};
use crate::ui::tooltip::TooltipManager;
use gtk4::glib;
use gtk4::pango::EllipsizeMode;
use gtk4::prelude::*;
use gtk4::{Box as GtkBox, Button, FlowBox, Label, Orientation, SelectionMode};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

const MAX_BENCH_LOG_ROWS: usize = 24;

#[derive(Clone)]
pub(crate) struct BenchOrbHandle {
    pub(super) orb: BenchOrbButton,
    pub(super) btn: glib::WeakRef<Button>,
    pub(super) name_l: glib::WeakRef<Label>,
    pub(super) price_l: glib::WeakRef<Label>,
}

#[derive(Clone)]
pub(crate) struct VirtualBenchHandles {
    pub(super) sim_hdr: glib::WeakRef<Label>,
    pub(super) undo_btn: glib::WeakRef<Button>,
    pub(super) reset_btn: glib::WeakRef<Button>,
    pub(super) pob_btn: glib::WeakRef<Button>,
    pub(super) kpi_container: glib::WeakRef<GtkBox>,
    pub(super) mods_hdr: glib::WeakRef<Label>,
    pub(super) sim_mods_box: glib::WeakRef<GtkBox>,
    pub(super) picker_container: glib::WeakRef<GtkBox>,
    pub(super) add_toggle: glib::WeakRef<Button>,
    pub(super) live_foot: glib::WeakRef<Label>,
    pub(super) status_box: glib::WeakRef<GtkBox>,
    pub(super) log_hdr: glib::WeakRef<Label>,
    pub(super) log_box: glib::WeakRef<GtkBox>,
    pub(super) log_rendered_len: Rc<Cell<usize>>,
    pub(super) orb_handles: Vec<BenchOrbHandle>,
    pub(super) tips: TooltipManager,
}

pub(super) fn refresh_bench_orb_buttons(
    orb_handles: &[BenchOrbHandle],
    omens: VirtualBenchOmens,
    item: &CraftItemState,
    pool_opt: Option<&CraftPool>,
    econ_opt: Option<&EconomySnapshot>,
    div_rate: f64,
) {
    for h in orb_handles {
        let (_, short_lbl, _) = resolve_bench_orb_action(h.orb, omens, item);
        let cost_ex = bench_orb_display_cost_ex(h.orb, omens, item, pool_opt, econ_opt);
        let price_txt = format_price_ex(cost_ex, div_rate);
        if let Some(nl) = h.name_l.upgrade()
            && nl.text().as_str() != short_lbl
        {
            nl.set_text(short_lbl);
        }
        if let Some(pl) = h.price_l.upgrade()
            && pl.text().as_str() != price_txt
        {
            pl.set_text(&price_txt);
        }
        if let Some(btn) = h.btn.upgrade() {
            set_css_class(&btn, "orb-ineligible", bench_orb_is_ineligible(h.orb, item));
        }
    }
}

fn populate_bench_kpi_container(
    kpi_container: &GtkBox,
    pob_loading: bool,
    pob_delta: Option<&BenchPobDelta>,
) {
    clear_box(kpi_container);
    if let Some(d) = pob_delta {
        let kpi_strip = GtkBox::new(Orientation::Horizontal, 0);
        kpi_strip.add_css_class("craft-bench-kpi");
        kpi_strip.set_homogeneous(true);
        let items = [
            (
                "COMBO DPS",
                fmt_pct(d.dps_pct),
                if d.dps_pct > 0.5 {
                    "pos"
                } else if d.dps_pct < -0.5 {
                    "neg"
                } else {
                    ""
                },
            ),
            (
                "EFF. HP",
                fmt_pct(d.ehp_pct),
                if d.ehp_pct > 0.5 {
                    "pos"
                } else if d.ehp_pct < -0.5 {
                    "neg"
                } else {
                    ""
                },
            ),
            (
                "MAX HIT",
                fmt_diff(d.max_hit_delta, "", None),
                if d.max_hit_delta > 10.0 {
                    "pos"
                } else if d.max_hit_delta < -10.0 {
                    "neg"
                } else {
                    ""
                },
            ),
        ];
        for (i, (lbl, val, cls)) in items.into_iter().enumerate() {
            let cell = GtkBox::new(Orientation::Vertical, 0);
            cell.add_css_class("craft-diag-cell");
            cell.add_css_class(if i == 0 { "first" } else { "sep" });
            let hl = Label::new(Some(lbl));
            hl.set_xalign(0.0);
            hl.add_css_class("craft-diag-hdr");
            cell.append(&hl);
            let vl = Label::new(Some(&val));
            vl.set_xalign(0.0);
            vl.add_css_class("craft-diag-val");
            match cls {
                "pos" => vl.add_css_class("good"),
                "neg" => vl.add_css_class("danger"),
                _ => {}
            }
            cell.append(&vl);
            kpi_strip.append(&cell);
        }
        kpi_container.append(&kpi_strip);

        if !d.summary.trim().is_empty() {
            let sl = Label::new(Some(d.summary.trim()));
            sl.set_xalign(0.0);
            sl.set_ellipsize(EllipsizeMode::End);
            sl.add_css_class("subtitle");
            kpi_container.append(&sl);
        }
    } else {
        let prompt_box = GtkBox::new(Orientation::Horizontal, 4);
        prompt_box.add_css_class("craft-bench-kpi");
        let msg = if pob_loading {
            "Simulating virtual item in PoB 2…"
        } else {
            "Click ⚡ PoB Diff to simulate live DPS / EHP / Max Hit delta"
        };
        let pl = Label::new(Some(msg));
        pl.set_xalign(0.0);
        pl.set_hexpand(true);
        pl.set_ellipsize(EllipsizeMode::End);
        pl.add_css_class("subtitle");
        prompt_box.append(&pl);
        kpi_container.append(&prompt_box);
    }
}

/// Updates ONLY the `⚡ PoB Diff` button and KPI strip in-place (P9-8), returning `true` when
/// the mounted Virtual Bench widgets were live and updated without rebuilding panel 5.
pub(crate) fn refresh_bench_pob_in_place(
    handles: &VirtualBenchHandles,
    pob_loading: bool,
    pob_delta: Option<&BenchPobDelta>,
) -> bool {
    let (Some(pb), Some(kc)) = (handles.pob_btn.upgrade(), handles.kpi_container.upgrade()) else {
        return false;
    };
    let lbl = if pob_loading {
        "Evaluating…"
    } else {
        "⚡ PoB Diff"
    };
    if pb.label().as_deref() != Some(lbl) {
        pb.set_label(lbl);
    }
    pb.set_sensitive(!pob_loading);
    populate_bench_kpi_container(&kc, pob_loading, pob_delta);
    true
}

fn build_bench_log_row(entry: &VirtualBenchLogEntry, div_rate: f64) -> GtkBox {
    let lr = GtkBox::new(Orientation::Vertical, 0);
    lr.add_css_class("craft-log-row");
    let top = GtkBox::new(Orientation::Horizontal, 5);
    let al = Label::new(Some(&format!("#{} {}", entry.step_num, entry.action_label)));
    al.set_xalign(0.0);
    al.set_hexpand(true);
    al.set_ellipsize(EllipsizeMode::End);
    al.add_css_class("tbl-new");
    top.append(&al);

    let cl = Label::new(Some(&format_price_ex(entry.cost_ex, div_rate)));
    cl.add_css_class("subtitle");
    top.append(&cl);
    lr.append(&top);

    let sum = Label::new(Some(&entry.summary));
    sum.set_xalign(0.0);
    sum.set_wrap(true);
    sum.set_max_width_chars(50);
    sum.add_css_class("subtitle");
    lr.append(&sum);
    lr
}

/// Updates ONLY the `[+ Add Mod]` toggle label and picker container in-place (P9-8),
/// leaving simulated mods, KPIs, orb buttons, and bench log completely untouched.
pub(super) fn refresh_bench_picker_in_place(
    handles: &VirtualBenchHandles,
    craft_state: &Rc<RefCell<CraftUiState>>,
    report: &Rc<DeterministicCraftReport>,
    div_rate: f64,
) {
    let (picker_open, bench_item_opt) = {
        let st = craft_state.borrow();
        (
            st.bench_picker_open,
            st.bench.as_ref().map(|b| b.item.clone()),
        )
    };
    if let Some(at) = handles.add_toggle.upgrade() {
        let lbl = if picker_open {
            "Hide Picker"
        } else {
            "+ Add Mod"
        };
        if at.label().as_deref() != Some(lbl) {
            at.set_label(lbl);
        }
    }
    let Some(picker_box) = handles.picker_container.upgrade() else {
        return;
    };
    clear_box(&picker_box);
    if !picker_open {
        picker_box.set_visible(false);
        return;
    }
    let Some(bench_item) = bench_item_opt else {
        picker_box.set_visible(false);
        return;
    };

    let pick_box = GtkBox::new(Orientation::Vertical, 2);
    pick_box.add_css_class("craft-strip");
    pick_box.add_css_class("gold");
    let existing_groups: HashSet<String> = bench_item
        .explicit_mods
        .iter()
        .map(|m| m.group.to_ascii_lowercase())
        .collect();
    let pool_index = craft_state.borrow_mut().pool_index_for(report);

    let flow = FlowBox::new();
    flow.add_css_class("stage-flow");
    flow.set_selection_mode(SelectionMode::None);
    flow.set_row_spacing(3);
    flow.set_column_spacing(3);
    flow.set_min_children_per_line(1);
    flow.set_max_children_per_line(3);

    let mut added_cands = 0usize;
    for &idx in &pool_index.item_priority_indices {
        let cand = &pool_index.all[idx].entry;
        if existing_groups.contains(&cand.group.to_ascii_lowercase()) {
            continue;
        }
        let short = short_target_label(&cand.stat_line, &cand.group);
        let (sc, _) = slot_short_code(cand.slot);
        let btn = Button::with_label(&format!("+ {sc} {short}"));
        btn.add_css_class("craft-mini-btn");
        let mid = cand.best_mod_id.clone();
        let st_c = Rc::clone(craft_state);
        let rep_c = Rc::clone(report);
        let h_c = handles.clone();
        btn.connect_clicked(move |_| {
            {
                let mut st = st_c.borrow_mut();
                let pool_c = st.pool.clone();
                if let (Some(b), Some(p)) = (st.bench.as_mut(), pool_c.as_deref()) {
                    match b.add_what_if_mod(&mid, 0.75, p) {
                        Ok(()) => {
                            st.bench_status = Some((format!("Added {short} (75% roll)"), false));
                            st.cancel_bench_pob_eval();
                        }
                        Err(e) => st.bench_status = Some((e.to_string(), true)),
                    }
                }
            }
            refresh_virtual_bench_in_place(&h_c, &st_c, &rep_c, div_rate);
        });
        flow.insert(&btn, -1);
        if let Some(fc) = btn.parent() {
            fc.set_focusable(false);
        }
        added_cands += 1;
        if added_cands >= 9 {
            break;
        }
    }
    pick_box.append(&flow);
    picker_box.append(&pick_box);
    picker_box.set_visible(true);
}

pub(super) fn refresh_virtual_bench_in_place(
    handles: &VirtualBenchHandles,
    craft_state: &Rc<RefCell<CraftUiState>>,
    report: &Rc<DeterministicCraftReport>,
    div_rate: f64,
) {
    let (
        bench_item,
        undo_count,
        total_spent_ex,
        step_log_len,
        recent_log,
        omens,
        picker_open,
        bench_status,
        pob_loading,
        pob_delta,
        pool_opt,
        econ_opt,
    ) = {
        let st = craft_state.borrow();
        let Some(b) = st.bench.as_ref() else {
            return;
        };
        let recent_log: Vec<VirtualBenchLogEntry> = b
            .step_log
            .iter()
            .rev()
            .take(MAX_BENCH_LOG_ROWS)
            .cloned()
            .collect();
        (
            b.item.clone(),
            b.undo_stack.len(),
            b.total_spent_ex,
            b.step_log.len(),
            recent_log,
            st.bench_omens,
            st.bench_picker_open,
            st.bench_status.clone(),
            st.bench_pob_loading,
            st.bench_pob_delta.clone(),
            st.pool.clone(),
            st.economy.clone(),
        )
    };

    let used_p = bench_item
        .explicit_mods
        .iter()
        .filter(|m| m.slot == AffixSlot::Prefix)
        .count();
    let used_s = bench_item
        .explicit_mods
        .iter()
        .filter(|m| m.slot == AffixSlot::Suffix)
        .count();

    if let Some(sh) = handles.sim_hdr.upgrade() {
        sh.set_text(&format!(
            "{} · {} · {}/{}P {}/{}S · Spent {}",
            bench_item.base_name,
            bench_item.rarity.as_str(),
            used_p,
            bench_item.max_prefixes,
            used_s,
            bench_item.max_suffixes,
            format_price_ex(total_spent_ex, div_rate),
        ));
    }
    if let Some(ub) = handles.undo_btn.upgrade() {
        ub.set_label(&format!("Undo ({undo_count})"));
        ub.set_sensitive(undo_count > 0);
    }
    if let Some(rb) = handles.reset_btn.upgrade() {
        rb.set_sensitive(undo_count > 0 || step_log_len > 0);
    }
    if let Some(pb) = handles.pob_btn.upgrade() {
        let lbl = if pob_loading {
            "Evaluating…"
        } else {
            "⚡ PoB Diff"
        };
        if pb.label().as_deref() != Some(lbl) {
            pb.set_label(lbl);
        }
        pb.set_sensitive(!pob_loading);
    }
    if let Some(kc) = handles.kpi_container.upgrade() {
        populate_bench_kpi_container(&kc, pob_loading, pob_delta.as_ref());
    }
    if let Some(mh) = handles.mods_hdr.upgrade() {
        mh.set_text(&format!(
            "SIMULATED MODS ({})",
            bench_item.explicit_mods.len()
        ));
    }
    if let Some(at) = handles.add_toggle.upgrade() {
        at.set_label(if picker_open {
            "Hide Picker"
        } else {
            "+ Add Mod"
        });
    }

    let sim_whittle = bench_item.whittling_target();
    let can_whittle = bench_item.is_craftable() && bench_item.rarity == ItemRarity::Rare;
    if let Some(sim_mods_box) = handles.sim_mods_box.upgrade() {
        handles.tips.hide_all();
        clear_box(&sim_mods_box);
        if bench_item.explicit_mods.is_empty() {
            let empty = Label::new(Some("Normal base: click Transmute, Alchemy, or + Add Mod."));
            empty.set_xalign(0.0);
            empty.add_css_class("subtitle");
            sim_mods_box.append(&empty);
        } else {
            for (idx, m) in bench_item.explicit_mods.iter().enumerate() {
                let row = GtkBox::new(Orientation::Horizontal, 4);
                row.add_css_class("craft-risk-row");
                let is_wh = can_whittle
                    && !sim_whittle.blocked_by_unrevealed_desecrated
                    && sim_whittle.target_indices.contains(&m.index);
                if m.is_fractured {
                    row.add_css_class("risk-locked");
                } else if is_wh {
                    row.add_css_class("risk-whittle");
                } else {
                    row.add_css_class("risk-safe");
                }

                let (slot_code, side_cls) = slot_short_code(m.slot);
                let sl = Label::new(Some(slot_code));
                sl.add_css_class("affix-kind");
                if let Some(c) = side_cls {
                    sl.add_css_class(c);
                }
                row.append(&sl);

                let ilv_txt = m
                    .tier_ilvl
                    .map(|l| format!("i{l}"))
                    .unwrap_or_else(|| "–".to_string());
                let il = Label::new(Some(&ilv_txt));
                il.add_css_class("craft-risk-ilv");
                if is_wh {
                    il.add_css_class("whittle-min");
                }
                row.append(&il);

                let line_l = Label::new(Some(&m.line));
                line_l.set_xalign(0.0);
                line_l.set_hexpand(true);
                line_l.set_ellipsize(EllipsizeMode::End);
                line_l.set_max_width_chars(24);
                line_l.add_css_class("advice-text");
                row.append(&line_l);

                if m.mod_id.is_some() && pool_opt.is_some() {
                    for (lbl, pct) in [("50%", 0.5), ("100%", 1.0)] {
                        let rb = Button::with_label(lbl);
                        rb.add_css_class("craft-mini-btn");
                        let st_c = Rc::clone(craft_state);
                        let rep_c = Rc::clone(report);
                        let h_c = handles.clone();
                        rb.connect_clicked(move |_| {
                            {
                                let mut st = st_c.borrow_mut();
                                let pool_c = st.pool.clone();
                                if let (Some(b), Some(p)) = (st.bench.as_mut(), pool_c.as_deref()) {
                                    match b.edit_what_if_roll(idx, pct, p) {
                                        Ok(()) => {
                                            st.bench_status =
                                                Some((format!("Set mod roll to {lbl}"), false));
                                            st.cancel_bench_pob_eval();
                                        }
                                        Err(e) => st.bench_status = Some((e.to_string(), true)),
                                    }
                                }
                            }
                            refresh_virtual_bench_in_place(&h_c, &st_c, &rep_c, div_rate);
                        });
                        row.append(&rb);
                    }
                }

                let rm = Button::with_label("×");
                rm.add_css_class("craft-mini-btn");
                {
                    let st_c = Rc::clone(craft_state);
                    let rep_c = Rc::clone(report);
                    let h_c = handles.clone();
                    rm.connect_clicked(move |_| {
                        {
                            let mut st = st_c.borrow_mut();
                            let pool_c = st.pool.clone();
                            if let Some(ref mut b) = st.bench {
                                let _ = b.remove_what_if_mod_with_db(idx, pool_c.as_deref());
                            }
                            st.cancel_bench_pob_eval();
                        }
                        refresh_virtual_bench_in_place(&h_c, &st_c, &rep_c, div_rate);
                    });
                }
                row.append(&rm);
                sim_mods_box.append(&row);
            }
        }
    }

    refresh_bench_picker_in_place(handles, craft_state, report, div_rate);

    if let Some(lf) = handles.live_foot.upgrade() {
        lf.set_text(&format_bench_live_footer(&bench_item, &sim_whittle));
    }

    if let Some(sb) = handles.status_box.upgrade() {
        clear_box(&sb);
        if let Some((ref msg, is_err)) = bench_status {
            let sl = Label::new(Some(msg));
            sl.set_xalign(0.0);
            sl.set_wrap(true);
            sl.add_css_class(if is_err { "diff-warn" } else { "diff-pos" });
            sb.append(&sl);
            sb.set_visible(true);
        } else {
            sb.set_visible(false);
        }
    }

    if let Some(lh) = handles.log_hdr.upgrade() {
        lh.set_text(&format!("BENCH LOG ({step_log_len} STEPS)"));
    }
    if let Some(log_box) = handles.log_box.upgrade() {
        let prev_len = handles.log_rendered_len.get();
        if step_log_len == prev_len + 1
            && prev_len > 0
            && let Some(newest) = recent_log.first()
        {
            // Fast-path for orb clicks (P9-8): prepend 1 log row & trim past MAX_BENCH_LOG_ROWS.
            log_box.prepend(&build_bench_log_row(newest, div_rate));
            if prev_len >= MAX_BENCH_LOG_ROWS
                && let Some(tail) = log_box.last_child()
            {
                log_box.remove(&tail);
            }
        } else {
            clear_box(&log_box);
            if recent_log.is_empty() {
                let empty = Label::new(Some("Click any currency orb above to start simulating."));
                empty.set_xalign(0.0);
                empty.add_css_class("subtitle");
                log_box.append(&empty);
            } else {
                for entry in &recent_log {
                    log_box.append(&build_bench_log_row(entry, div_rate));
                }
            }
        }
        handles.log_rendered_len.set(step_log_len);
    }

    refresh_bench_orb_buttons(
        &handles.orb_handles,
        omens,
        &bench_item,
        pool_opt.as_deref(),
        econ_opt.as_deref(),
        div_rate,
    );
}
