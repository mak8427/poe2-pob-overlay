use super::pool_index::{
    CachedPoolIndex, pool_entry_to_target_spec, pool_kind_label, short_target_label,
};
use super::risk_format::slot_short_code;
use super::state::{CraftPoolFilter, CraftSubTab, CraftUiState, MAX_POOL_ROWS, VirtualBenchOmens};
use super::{craft_section_header, wrap_craft_scroll_scaled};
use crate::craft::{
    AffixSlot, CraftPlanAction, DeterministicCraftReport, ItemRarity, ModPoolKind, WeightTable,
};
use crate::ui::OverlayUi;
use crate::ui::format::{set_css_class, sync_exclusive_css_class};
use crate::ui::tooltip::TooltipManager;
use crate::ui::tooltip_content::{RichTooltip, explain_essence_guarantee, explain_pool_entry};
use gtk4::glib;
use gtk4::pango::EllipsizeMode;
use gtk4::prelude::*;
use gtk4::{Align, Box as GtkBox, Button, Entry, EventControllerFocus, Label, Orientation};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// Synchronously create the first ~28 visible pool rows so initial paint is instant;
/// create & bind any remaining rows in 24-row `glib::idle_add_local` chunks.
const INITIAL_SYNC_POOL_ROWS: usize = 28;
const IDLE_CHUNK_POOL_ROWS: usize = 24;

struct PoolRowSlot {
    row: glib::WeakRef<GtkBox>,
    slot_l: glib::WeakRef<Label>,
    tier_l: glib::WeakRef<Label>,
    ilv_l: glib::WeakRef<Label>,
    stat_l: glib::WeakRef<Label>,
    blood_tag: glib::WeakRef<Label>,
    desec_tag: glib::WeakRef<Label>,
    plan_btn: glib::WeakRef<Button>,
    pool_index: Rc<CachedPoolIndex>,
    bound_index: Rc<Cell<Option<usize>>>,
    bound_in_plan: Cell<bool>,
    last_side_cls: Cell<Option<&'static str>>,
    last_blocked: Cell<bool>,
    last_visible: Cell<bool>,
    last_blood: Cell<bool>,
    last_desec: Cell<bool>,
}

impl PoolRowSlot {
    #[allow(clippy::too_many_arguments)]
    fn create(
        parent: &GtkBox,
        candidate_raw: &Rc<str>,
        report: &Rc<DeterministicCraftReport>,
        pool_index: &Rc<CachedPoolIndex>,
        craft_state: &Rc<RefCell<CraftUiState>>,
        ui: &OverlayUi,
        tips: &TooltipManager,
    ) -> Self {
        let bound_index: Rc<Cell<Option<usize>>> = Rc::new(Cell::new(None));

        let row = GtkBox::new(Orientation::Horizontal, 6);
        row.add_css_class("craft-pool-row");

        let slot_l = Label::new(None);
        slot_l.add_css_class("affix-kind");
        slot_l.set_valign(Align::Center);
        row.append(&slot_l);

        let tier_l = Label::new(None);
        tier_l.add_css_class("craft-pool-tier");
        tier_l.set_xalign(0.0);
        tier_l.set_valign(Align::Center);
        row.append(&tier_l);

        let ilv_l = Label::new(None);
        ilv_l.add_css_class("craft-pool-ilvl");
        ilv_l.set_xalign(0.0);
        ilv_l.set_valign(Align::Center);
        row.append(&ilv_l);

        let stat_l = Label::new(None);
        stat_l.set_xalign(0.0);
        stat_l.set_hexpand(true);
        stat_l.set_wrap(true);
        stat_l.set_max_width_chars(68);
        stat_l.add_css_class("advice-text");
        row.append(&stat_l);

        let blood_tag = Label::new(Some("BLOOD"));
        blood_tag.add_css_class("craft-risk-tag");
        blood_tag.add_css_class("protect");
        blood_tag.set_margin_end(2);
        blood_tag.set_valign(Align::Center);
        blood_tag.set_visible(false);
        row.append(&blood_tag);

        let desec_tag = Label::new(Some("DESEC"));
        desec_tag.add_css_class("craft-risk-tag");
        desec_tag.add_css_class("locked");
        desec_tag.set_margin_end(2);
        desec_tag.set_valign(Align::Center);
        desec_tag.set_visible(false);
        row.append(&desec_tag);

        // 1-click [+Plan] button (lazily builds CraftTargetSpec ONLY on click; zero deep-clone!)
        let plan_btn = Button::with_label("+Plan");
        plan_btn.add_css_class("craft-mini-btn");
        plan_btn.set_valign(Align::Center);
        {
            let idx_c = Rc::clone(pool_index);
            let bound_c = Rc::clone(&bound_index);
            let rep_c = Rc::clone(report);
            let st_c = Rc::clone(craft_state);
            let ui_c = ui.clone();
            let pb_w = plan_btn.downgrade();
            plan_btn.connect_clicked(move |_| {
                let Some(entry_idx) = bound_c.get() else {
                    return;
                };
                let Some(indexed) = idx_c.all.get(entry_idx) else {
                    return;
                };
                let spec = pool_entry_to_target_spec(&indexed.entry, &rep_c, 2);
                let lbl = spec.label.clone();
                let res = st_c.borrow_mut().add_plan_target(spec);
                match res {
                    Ok(true) => {
                        if let Some(b) = pb_w.upgrade() {
                            b.set_label("✓ Plan");
                            set_css_class(&b, "active", true);
                        }
                        ui_c.show_status_toast(&format!("✓ Added {lbl} to Craft Plan"), false);
                    }
                    Ok(false) => {
                        ui_c.show_status_toast(&format!("{lbl} is already in Craft Plan"), false);
                    }
                    Err(e) => ui_c.show_status_toast(&e, true),
                }
            });
        }
        row.append(&plan_btn);

        // 1-click [+Sim] button (adds concrete mod to Virtual Bench)
        let sim_btn = Button::with_label("+Sim");
        sim_btn.add_css_class("craft-mini-btn");
        sim_btn.set_valign(Align::Center);
        {
            let idx_c = Rc::clone(pool_index);
            let bound_c = Rc::clone(&bound_index);
            let st_c = Rc::clone(craft_state);
            let rep_c = Rc::clone(report);
            let raw_c = Rc::clone(candidate_raw);
            let ui_c = ui.clone();
            sim_btn.connect_clicked(move |_| {
                let Some(entry_idx) = bound_c.get() else {
                    return;
                };
                let Some(indexed) = idx_c.all.get(entry_idx) else {
                    return;
                };
                let mid = indexed.entry.best_mod_id.clone();
                let lbl = short_target_label(&indexed.entry.stat_line, &indexed.entry.group);
                let res_msg = {
                    let mut st = st_c.borrow_mut();
                    st.ensure_bench_initialized(&raw_c, &rep_c);
                    let pool_c = st.pool.clone();
                    if let (Some(b), Some(p)) = (st.bench.as_mut(), pool_c.as_deref()) {
                        match b.add_what_if_mod(&mid, 0.75, p) {
                            Ok(()) => {
                                st.bench_status = Some((format!("Added {lbl} (75% roll)"), false));
                                st.cancel_bench_pob_eval();
                                st.sub_tab = CraftSubTab::VirtualBench;
                                Ok(format!("✓ Added {lbl} to Virtual Bench"))
                            }
                            Err(e) => Err(e.to_string()),
                        }
                    } else {
                        Err("Craft pool still loading.".to_string())
                    }
                };
                match res_msg {
                    Ok(m) => {
                        ui_c.show_status_toast(&m, false);
                        ui_c.rerender_craft_panel();
                    }
                    Err(e) => ui_c.show_status_toast(&e, true),
                }
            });
        }
        row.append(&sim_btn);

        {
            let idx_c = Rc::clone(pool_index);
            let bound_c = Rc::clone(&bound_index);
            tips.attach_dynamic(&row, move || {
                let entry_idx = bound_c.get()?;
                let item = idx_c.all.get(entry_idx)?;
                let e = &item.entry;
                Some(explain_pool_entry(
                    &item.clean_stat,
                    &e.group,
                    e.best_ilvl,
                    e.best_tier_rank,
                    e.total_tiers,
                    pool_kind_label(e.pool),
                    &e.mod_tags,
                    e.already_on_item_group,
                ))
            });
        }

        parent.append(&row);
        Self {
            row: row.downgrade(),
            slot_l: slot_l.downgrade(),
            tier_l: tier_l.downgrade(),
            ilv_l: ilv_l.downgrade(),
            stat_l: stat_l.downgrade(),
            blood_tag: blood_tag.downgrade(),
            desec_tag: desec_tag.downgrade(),
            plan_btn: plan_btn.downgrade(),
            pool_index: Rc::clone(pool_index),
            bound_index,
            bound_in_plan: Cell::new(false),
            last_side_cls: Cell::new(None),
            last_blocked: Cell::new(false),
            last_visible: Cell::new(true),
            last_blood: Cell::new(false),
            last_desec: Cell::new(false),
        }
    }

    fn bind(&self, entry_idx: usize, in_plan: bool) {
        let same_entry = self.bound_index.get() == Some(entry_idx);
        let same_plan = self.bound_in_plan.get() == in_plan;
        if same_entry && same_plan && self.last_visible.get() {
            return;
        }
        self.bound_index.set(Some(entry_idx));
        self.bound_in_plan.set(in_plan);
        let item = &self.pool_index.all[entry_idx];
        let entry = &item.entry;
        if let Some(row) = self.row.upgrade() {
            if self.last_blocked.get() != entry.already_on_item_group {
                set_css_class(&row, "blocked", entry.already_on_item_group);
                self.last_blocked.set(entry.already_on_item_group);
            }
            if !self.last_visible.get() {
                row.set_visible(true);
                self.last_visible.set(true);
            }
        }
        if !same_entry {
            if let Some(slot_l) = self.slot_l.upgrade() {
                let (slot_code, side_cls) = slot_short_code(entry.slot);
                if slot_l.text().as_str() != slot_code {
                    slot_l.set_text(slot_code);
                }
                if self.last_side_cls.get() != side_cls {
                    sync_exclusive_css_class(&slot_l, &["affix-pre", "affix-suf"], side_cls);
                    self.last_side_cls.set(side_cls);
                }
            }
            if let Some(tier_l) = self.tier_l.upgrade()
                && tier_l.text().as_str() != item.tier_label
            {
                tier_l.set_text(&item.tier_label);
            }
            if let Some(ilv_l) = self.ilv_l.upgrade()
                && ilv_l.text().as_str() != item.ilvl_label
            {
                ilv_l.set_text(&item.ilvl_label);
            }
            if let Some(stat_l) = self.stat_l.upgrade()
                && stat_l.text().as_str() != item.clean_stat
            {
                stat_l.set_text(&item.clean_stat);
            }
            let is_blood = entry.pool == ModPoolKind::Bloodmarked;
            if self.last_blood.get() != is_blood {
                if let Some(bt) = self.blood_tag.upgrade() {
                    bt.set_visible(is_blood);
                }
                self.last_blood.set(is_blood);
            }
            let is_desec = entry.pool == ModPoolKind::Veiled;
            if self.last_desec.get() != is_desec {
                if let Some(dt) = self.desec_tag.upgrade() {
                    dt.set_visible(is_desec);
                }
                self.last_desec.set(is_desec);
            }
        }
        if let Some(pb) = self.plan_btn.upgrade() {
            let is_bloodmarked = entry.pool == ModPoolKind::Bloodmarked;
            let lbl = if is_bloodmarked {
                "Blood"
            } else if in_plan {
                "✓ Plan"
            } else {
                "+Plan"
            };
            if pb.label().as_deref() != Some(lbl) {
                pb.set_label(lbl);
            }
            let want_sens = !is_bloodmarked;
            if pb.is_sensitive() != want_sens {
                pb.set_sensitive(want_sens);
            }
            set_css_class(&pb, "active", in_plan && !is_bloodmarked);
        }
    }

    fn hide(&self) {
        self.bound_index.set(None);
        if self.last_visible.get() {
            if let Some(row) = self.row.upgrade() {
                row.set_visible(false);
            }
            self.last_visible.set(false);
        }
    }
}

/// Persistent handles for Essence rows inside `essences_box` so filtering toggles row
/// visibility in-place instead of `clear_box` + rebuilding every Essence widget per keystroke.
struct EssencesViewCache {
    usable_hdr: Option<glib::WeakRef<Label>>,
    other_hdr: Option<glib::WeakRef<Label>>,
    empty_lbl: glib::WeakRef<Label>,
    rows: Vec<(usize, glib::WeakRef<GtkBox>)>,
}

fn entry_in_plan(selected: &[(String, AffixSlot)], group: &str, slot: AffixSlot) -> bool {
    selected
        .iter()
        .any(|(g, s)| *s == slot && g.eq_ignore_ascii_case(group))
}

fn cancel_idle_batch(idle_id: &Rc<RefCell<Option<glib::SourceId>>>) {
    if let Some(id) = idle_id.borrow_mut().take() {
        id.remove();
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_pool_and_essences_subtab(
    body: &GtkBox,
    candidate_raw: &str,
    report: Rc<DeterministicCraftReport>,
    pool_index: Rc<CachedPoolIndex>,
    initial_filter: CraftPoolFilter,
    initial_query: &str,
    ui: OverlayUi,
    craft_state: Rc<RefCell<CraftUiState>>,
    tips: &TooltipManager,
    scroll_max_h: i32,
) {
    let counts = pool_index.counts;
    let controls = GtkBox::new(Orientation::Horizontal, 4);
    controls.set_margin_top(2);
    controls.set_margin_bottom(2);

    let filter_specs = [
        (
            CraftPoolFilter::All,
            format!("All ({})", counts.all),
            counts.all,
        ),
        (
            CraftPoolFilter::Prefix,
            format!("Prefix ({})", counts.prefix),
            counts.prefix,
        ),
        (
            CraftPoolFilter::Suffix,
            format!("Suffix ({})", counts.suffix),
            counts.suffix,
        ),
        (
            CraftPoolFilter::Bloodmarked,
            format!("Blood ({})", counts.bloodmarked),
            counts.bloodmarked,
        ),
        (
            CraftPoolFilter::Desecrated,
            format!("Desec ({})", counts.desecrated),
            counts.desecrated,
        ),
        (
            CraftPoolFilter::Essences,
            format!("Essences ({})", counts.essences),
            counts.essences,
        ),
    ];

    let mut filter_btns: Vec<(CraftPoolFilter, usize, Button)> =
        Vec::with_capacity(filter_specs.len());
    for (fid, flbl, cnt) in filter_specs {
        let btn = Button::with_label(&flbl);
        btn.add_css_class("craft-filter-pill");
        if initial_filter == fid {
            btn.add_css_class("active");
        } else if cnt == 0 {
            btn.add_css_class("empty");
        }
        let tip_summary = match fid {
            CraftPoolFilter::All => {
                "Shows all legal [[prefix|Prefix]], [[suffix|Suffix]], [[desecrated_mods|Desecrated]], and [[bloodmarked|Bloodmarked]] mod groups."
            }
            CraftPoolFilter::Prefix => {
                "Filters the mod pool to rollable [[prefix|Prefix]] groups on this base."
            }
            CraftPoolFilter::Suffix => {
                "Filters the mod pool to rollable [[suffix|Suffix]] groups on this base."
            }
            CraftPoolFilter::Bloodmarked => {
                "Filters to PoE 2 1.0 [[bloodmarked|Bloodmarked]] suffix modifiers."
            }
            CraftPoolFilter::Desecrated => {
                "Filters to [[desecrated_mods|Desecrated]] Well of Souls unveil modifiers."
            }
            CraftPoolFilter::Essences => {
                "Lists guaranteed Essences for this base split by usable rarity."
            }
        };
        let flbl_tip = flbl;
        tips.attach_dynamic(&btn, move || {
            Some(
                RichTooltip::new(flbl_tip.clone(), "control", tip_summary)
                    .section(
                        "Pool Actions",
                        "⚒ Click **[+Plan]** to target a mod, or **[+Sim]** to add it to the [[virtual_craft_bench|Virtual Bench]].",
                    )
                    .keywords(&[
                        "ilvl_breakpoints",
                        "bloodmarked",
                        "desecrated_mods",
                        "crystallisation",
                    ]),
            )
        });
        controls.append(&btn);
        filter_btns.push((fid, cnt, btn));
    }

    let search_entry = Entry::new();
    search_entry.add_css_class("filter-min-entry");
    search_entry.set_hexpand(true);
    search_entry.set_width_chars(16);
    gtk4::prelude::EntryExt::set_alignment(&search_entry, 0.0);
    search_entry.set_placeholder_text(Some("Filter mod, essence, or tag…"));
    if !initial_query.is_empty() {
        search_entry.set_text(initial_query);
    }
    tips.attach_lazy(&search_entry, || {
        RichTooltip::new(
            "Filter Legal Mod Pool & Essences",
            "control",
            "Type space-separated keywords to filter legal modifier groups and guaranteed Essences live.",
        )
        .section(
            "Examples",
            "• **life**, **fire res**, **speed**, **chaos**, **prefix**, **suffix**\n✦ Checks [[ilvl_breakpoints|iLvl unlocks]] and [[mod_tier|tier ranges]] for this exact base",
        )
        .keywords(&["ilvl_breakpoints", "mod_tier"])
    });
    {
        let focus_ctrl = EventControllerFocus::new();
        let ui_f = ui.clone();
        focus_ctrl.connect_enter(move |_| {
            ui_f.ensure_keyboard_on_demand();
        });
        search_entry.add_controller(focus_ctrl);
    }
    controls.append(&search_entry);
    body.append(&controls);

    let count_lbl = Label::new(None);
    count_lbl.set_xalign(0.0);
    count_lbl.add_css_class("subtitle");
    body.append(&count_lbl);

    let list_box = GtkBox::new(Orientation::Vertical, 1);
    let pool_rows_box = GtkBox::new(Orientation::Vertical, 1);
    let empty_lbl = Label::new(Some(
        "No legal modifiers match the active filter and search query at this item's iLvl.",
    ));
    empty_lbl.set_xalign(0.0);
    empty_lbl.set_wrap(true);
    empty_lbl.add_css_class("subtitle");
    empty_lbl.set_visible(false);
    let essences_box = GtkBox::new(Orientation::Vertical, 1);
    essences_box.set_visible(false);

    list_box.append(&pool_rows_box);
    list_box.append(&empty_lbl);
    list_box.append(&essences_box);

    let pool_slots: Rc<RefCell<Vec<PoolRowSlot>>> = Rc::new(RefCell::new(Vec::new()));
    let essences_cache: Rc<RefCell<Option<EssencesViewCache>>> = Rc::new(RefCell::new(None));
    let raw_shared: Rc<str> = Rc::from(candidate_raw);
    // Shared debounce + idle-chunk handles cancelled on filter click, search edit, AND unmap!
    let debounce_id: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
    let idle_batch_id: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));

    // R10-5: Cancel pending debounce & idle row-chunk timers immediately when search_entry unmaps.
    {
        let deb_u = Rc::clone(&debounce_id);
        let idle_u = Rc::clone(&idle_batch_id);
        search_entry.connect_unmap(move |_| {
            if let Some(id) = deb_u.borrow_mut().take() {
                id.remove();
            }
            if let Some(id) = idle_u.borrow_mut().take() {
                id.remove();
            }
        });
    }

    update_pool_or_essences_view(
        &pool_rows_box,
        &empty_lbl,
        &essences_box,
        &count_lbl,
        &pool_slots,
        &essences_cache,
        &idle_batch_id,
        &raw_shared,
        &report,
        &pool_index,
        initial_filter,
        initial_query,
        &craft_state,
        &ui,
        tips,
    );

    // Filter pills update ONLY reusable rows / essences in place (keeps Entry focus!)
    let weak_btns: Vec<(CraftPoolFilter, usize, glib::WeakRef<Button>)> = filter_btns
        .iter()
        .map(|(fid, cnt, b)| (*fid, *cnt, b.downgrade()))
        .collect();
    for (fid, _, btn) in filter_btns {
        let st_c = Rc::clone(&craft_state);
        let rep_c = Rc::clone(&report);
        let idx_c = Rc::clone(&pool_index);
        let slots_c = Rc::clone(&pool_slots);
        let ess_cache_c = Rc::clone(&essences_cache);
        let idle_c = Rc::clone(&idle_batch_id);
        let tips_c = tips.clone();
        let ui_c = ui.clone();
        let raw_c = Rc::clone(&raw_shared);
        let pool_w = pool_rows_box.downgrade();
        let empty_w = empty_lbl.downgrade();
        let ess_w = essences_box.downgrade();
        let cnt_w = count_lbl.downgrade();
        let btns_w = weak_btns.clone();
        let deb_c = Rc::clone(&debounce_id);
        btn.connect_clicked(move |_| {
            if let Some(prev) = deb_c.borrow_mut().take() {
                prev.remove();
            }
            let query = {
                let mut st = st_c.borrow_mut();
                st.pool_filter = fid;
                st.search_query.clone()
            };
            for (other_id, other_cnt, bw) in &btns_w {
                if let Some(b) = bw.upgrade() {
                    let is_act = *other_id == fid;
                    set_css_class(&b, "active", is_act);
                    set_css_class(&b, "empty", !is_act && *other_cnt == 0);
                }
            }
            if let (Some(pb), Some(el), Some(eb), Some(cl)) = (
                pool_w.upgrade(),
                empty_w.upgrade(),
                ess_w.upgrade(),
                cnt_w.upgrade(),
            ) {
                update_pool_or_essences_view(
                    &pb,
                    &el,
                    &eb,
                    &cl,
                    &slots_c,
                    &ess_cache_c,
                    &idle_c,
                    &raw_c,
                    &rep_c,
                    &idx_c,
                    fid,
                    &query,
                    &st_c,
                    &ui_c,
                    &tips_c,
                );
            }
        });
    }

    // 120ms debounced live search reading LIVE `(pool_filter, search_query)` on fire!
    {
        let st_c = Rc::clone(&craft_state);
        let rep_c = Rc::clone(&report);
        let idx_c = Rc::clone(&pool_index);
        let slots_c = Rc::clone(&pool_slots);
        let ess_cache_c = Rc::clone(&essences_cache);
        let idle_c = Rc::clone(&idle_batch_id);
        let tips_c = tips.clone();
        let ui_c = ui;
        let raw_c = raw_shared;
        let pool_w = pool_rows_box.downgrade();
        let empty_w = empty_lbl.downgrade();
        let ess_w = essences_box.downgrade();
        let cnt_w = count_lbl.downgrade();
        let deb_c = Rc::clone(&debounce_id);
        search_entry.connect_changed(move |entry| {
            let q = entry.text().to_string();
            {
                st_c.borrow_mut().search_query = q;
            }
            if let Some(prev) = deb_c.borrow_mut().take() {
                prev.remove();
            }
            let rep_t = Rc::clone(&rep_c);
            let idx_t = Rc::clone(&idx_c);
            let slots_t = Rc::clone(&slots_c);
            let ess_cache_t = Rc::clone(&ess_cache_c);
            let idle_t = Rc::clone(&idle_c);
            let st_t = Rc::clone(&st_c);
            let tips_t = tips_c.clone();
            let ui_t = ui_c.clone();
            let raw_t = Rc::clone(&raw_c);
            let pool_t = pool_w.clone();
            let empty_t = empty_w.clone();
            let ess_t = ess_w.clone();
            let cnt_t = cnt_w.clone();
            let deb_clear = Rc::clone(&deb_c);
            let id =
                glib::timeout_add_local_once(std::time::Duration::from_millis(120), move || {
                    *deb_clear.borrow_mut() = None;
                    let (live_filter, live_query) = {
                        let st = st_t.borrow();
                        (st.pool_filter, st.search_query.clone())
                    };
                    if let (Some(pb), Some(el), Some(eb), Some(cl)) = (
                        pool_t.upgrade(),
                        empty_t.upgrade(),
                        ess_t.upgrade(),
                        cnt_t.upgrade(),
                    ) {
                        update_pool_or_essences_view(
                            &pb,
                            &el,
                            &eb,
                            &cl,
                            &slots_t,
                            &ess_cache_t,
                            &idle_t,
                            &raw_t,
                            &rep_t,
                            &idx_t,
                            live_filter,
                            &live_query,
                            &st_t,
                            &ui_t,
                            &tips_t,
                        );
                    }
                });
            *deb_c.borrow_mut() = Some(id);
        });
    }

    wrap_craft_scroll_scaled(body, &list_box, (scroll_max_h - 86).max(200));
}

#[allow(clippy::too_many_arguments)]
fn update_pool_or_essences_view(
    pool_rows_box: &GtkBox,
    empty_lbl: &Label,
    essences_box: &GtkBox,
    count_lbl: &Label,
    pool_slots: &Rc<RefCell<Vec<PoolRowSlot>>>,
    essences_cache: &Rc<RefCell<Option<EssencesViewCache>>>,
    idle_batch_id: &Rc<RefCell<Option<glib::SourceId>>>,
    candidate_raw: &Rc<str>,
    report: &Rc<DeterministicCraftReport>,
    pool_index: &Rc<CachedPoolIndex>,
    filter: CraftPoolFilter,
    query: &str,
    craft_state: &Rc<RefCell<CraftUiState>>,
    ui: &OverlayUi,
    tips: &TooltipManager,
) {
    // Cancel any in-flight idle chunker before rebinding or switching views.
    cancel_idle_batch(idle_batch_id);
    // R14-15: Dismiss any open tooltip before rebinding/hiding pool rows or toggling Essences.
    tips.hide_all();

    if filter == CraftPoolFilter::Essences {
        pool_rows_box.set_visible(false);
        empty_lbl.set_visible(false);
        update_essences_view(
            essences_box,
            count_lbl,
            essences_cache,
            candidate_raw,
            report,
            pool_index,
            query,
            craft_state,
            ui,
            tips,
        );
        essences_box.set_visible(true);
        return;
    }

    essences_box.set_visible(false);
    let matched_indices = pool_index.filter_indices(filter, query);
    let total = matched_indices.len();
    let shown = total.min(MAX_POOL_ROWS);

    if total == 0 {
        count_lbl.set_text("0 matching mod groups");
        pool_rows_box.set_visible(false);
        empty_lbl.set_visible(true);
        for slot in pool_slots.borrow().iter() {
            slot.hide();
        }
        return;
    }

    empty_lbl.set_visible(false);
    pool_rows_box.set_visible(true);

    if total > MAX_POOL_ROWS {
        count_lbl.set_text(&format!(
            "Showing {shown} of {total} legal mod groups at iLv {} (dimmed = already on item)",
            report.item.ilvl
        ));
    } else {
        count_lbl.set_text(&format!(
            "Showing {total} legal mod groups at iLv {} (dimmed = already on item)",
            report.item.ilvl
        ));
    }

    // MAX_TARGETS == 4: tiny linear scan replaces HashSet allocation & lowercasing!
    let selected_targets: Vec<(String, AffixSlot)> = craft_state
        .borrow()
        .selected_targets
        .iter()
        .map(|t| (t.group.clone(), t.affix_type))
        .collect();

    // Synchronously bind all already-created slots + create up to `INITIAL_SYNC_POOL_ROWS`
    // immediately so the first visible screen paints with zero delay.
    let sync_limit = {
        let mut slots = pool_slots.borrow_mut();
        let target_sync = shown.min(slots.len().max(INITIAL_SYNC_POOL_ROWS));
        while slots.len() < target_sync {
            slots.push(PoolRowSlot::create(
                pool_rows_box,
                candidate_raw,
                report,
                pool_index,
                craft_state,
                ui,
                tips,
            ));
        }
        for (i, &entry_idx) in matched_indices.iter().take(target_sync).enumerate() {
            let item = &pool_index.all[entry_idx];
            let in_plan = entry_in_plan(&selected_targets, &item.entry.group, item.entry.slot);
            slots[i].bind(entry_idx, in_plan);
        }
        for slot in slots.iter().skip(shown) {
            slot.hide();
        }
        target_sync
    };

    if sync_limit < shown {
        let pool_w = pool_rows_box.downgrade();
        let slots_c = Rc::clone(pool_slots);
        let raw_c = Rc::clone(candidate_raw);
        let rep_c = Rc::clone(report);
        let idx_c = Rc::clone(pool_index);
        let st_c = Rc::clone(craft_state);
        let ui_c = ui.clone();
        let tips_c = tips.clone();
        let idle_clear = Rc::clone(idle_batch_id);
        let mut cursor = sync_limit;
        let id = glib::idle_add_local(move || {
            let Some(pb) = pool_w.upgrade() else {
                *idle_clear.borrow_mut() = None;
                return glib::ControlFlow::Break;
            };
            let end = (cursor + IDLE_CHUNK_POOL_ROWS).min(shown);
            {
                let mut slots = slots_c.borrow_mut();
                while slots.len() < end {
                    slots.push(PoolRowSlot::create(
                        &pb, &raw_c, &rep_c, &idx_c, &st_c, &ui_c, &tips_c,
                    ));
                }
                for (i, &entry_idx) in matched_indices[cursor..end].iter().enumerate() {
                    let item = &idx_c.all[entry_idx];
                    let in_plan =
                        entry_in_plan(&selected_targets, &item.entry.group, item.entry.slot);
                    slots[cursor + i].bind(entry_idx, in_plan);
                }
            }
            cursor = end;
            if cursor >= shown {
                *idle_clear.borrow_mut() = None;
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        });
        *idle_batch_id.borrow_mut() = Some(id);
    }
}

/// Resolves the Crystallisation removal side (`Some(Prefix)` = Sinistral, `Some(Suffix)` = Dextral)
/// from the Virtual Bench's active Omen toggles for a Perfect Essence click.
pub(super) fn resolve_essence_crystallisation_side(
    omens: VirtualBenchOmens,
    essence_slot: AffixSlot,
) -> Option<AffixSlot> {
    if !omens.crystallisation {
        return None;
    }
    if omens.sinistral {
        Some(AffixSlot::Prefix)
    } else if omens.dextral {
        Some(AffixSlot::Suffix)
    } else {
        match essence_slot {
            AffixSlot::Prefix => Some(AffixSlot::Prefix),
            AffixSlot::Suffix => Some(AffixSlot::Suffix),
            AffixSlot::Unknown | AffixSlot::Corrupted => None,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn build_essences_cache(
    list_box: &GtkBox,
    candidate_raw: &Rc<str>,
    report: &Rc<DeterministicCraftReport>,
    pool_index: &Rc<CachedPoolIndex>,
    craft_state: &Rc<RefCell<CraftUiState>>,
    ui: &OverlayUi,
    tips: &TooltipManager,
) -> EssencesViewCache {
    let empty_lbl = Label::new(Some("No Essences match this base and filter."));
    empty_lbl.set_xalign(0.0);
    empty_lbl.add_css_class("subtitle");
    empty_lbl.set_visible(false);
    list_box.append(&empty_lbl);

    let mut usable_hdr: Option<glib::WeakRef<Label>> = None;
    let mut other_hdr: Option<glib::WeakRef<Label>> = None;
    let mut rows: Vec<(usize, glib::WeakRef<GtkBox>)> =
        Vec::with_capacity(pool_index.essences.len());

    let make_ess_hdr = |heading: &'static str, count: usize| {
        let lbl = craft_section_header(
            &format!("{heading} ({count})"),
            RichTooltip::new(
                heading,
                "mechanic",
                "Guaranteed Essence outcomes for this exact base from PoE 2 1.0 tables.",
            )
            .section(
                "Rarity Rules",
                "⚒ **Lesser / Normal / Greater**: upgrade [[magic_item|Magic]] to Rare (+1 guaranteed mod)\n⚠ **Perfect / Corrupted**: swap 1 mod on [[rare_item|Rare]] (pair with [[crystallisation|Crystallisation]])",
            )
            .keywords(&["crystallisation", "magic_item", "rare_item"]),
            tips,
        );
        list_box.append(&lbl);
        lbl
    };

    let usable_total = pool_index
        .essences
        .iter()
        .filter(|e| e.applies_to_current_rarity)
        .count();
    let other_total = pool_index.essences.len() - usable_total;

    let mut emitted_usable_hdr = false;
    let mut emitted_other_hdr = false;

    for (idx_pos, indexed) in pool_index.essences.iter().enumerate() {
        if indexed.applies_to_current_rarity && !emitted_usable_hdr {
            emitted_usable_hdr = true;
            usable_hdr =
                Some(make_ess_hdr("USABLE NOW (CURRENT RARITY)", usable_total).downgrade());
        } else if !indexed.applies_to_current_rarity && !emitted_other_hdr {
            emitted_other_hdr = true;
            other_hdr = Some(make_ess_hdr("OTHER RARITY", other_total).downgrade());
        }

        let ess = &report.available_essences[indexed.essence_idx];
        let row = GtkBox::new(Orientation::Horizontal, 6);
        row.add_css_class("craft-ess-row");
        if !ess.applies_to_current_rarity {
            row.add_css_class("dim");
        }

        let (slot_code, side_cls) = slot_short_code(ess.mod_slot);
        let slot_l = Label::new(Some(slot_code));
        slot_l.add_css_class("affix-kind");
        if let Some(c) = side_cls {
            slot_l.add_css_class(c);
        }
        slot_l.set_valign(Align::Center);
        row.append(&slot_l);

        let name_l = Label::new(Some(&ess.essence_name));
        name_l.set_xalign(0.0);
        name_l.set_width_chars(24);
        name_l.set_ellipsize(EllipsizeMode::End);
        name_l.add_css_class("tbl-new");
        row.append(&name_l);

        let stat_l = Label::new(Some(&indexed.clean_stat));
        stat_l.set_xalign(0.0);
        stat_l.set_hexpand(true);
        stat_l.set_ellipsize(EllipsizeMode::End);
        stat_l.set_max_width_chars(38);
        stat_l.add_css_class("advice-text");
        row.append(&stat_l);

        let tier_lbl = indexed.tier_label;
        let tag_l = Label::new(Some(tier_lbl));
        tag_l.add_css_class("subtitle");
        tag_l.set_valign(Align::Center);
        row.append(&tag_l);

        if let Some(first_mid) = ess.mod_ids.first() {
            let sim_btn = Button::with_label("+Sim");
            sim_btn.add_css_class("craft-mini-btn");
            sim_btn.set_valign(Align::Center);
            let mid = first_mid.clone();
            let ename = ess.essence_name.clone();
            let etier = ess.tier;
            let eslot = ess.mod_slot;
            let st_c = Rc::clone(craft_state);
            let rep_c = Rc::clone(report);
            let raw_c = Rc::clone(candidate_raw);
            let ui_c = ui.clone();
            sim_btn.connect_clicked(move |_| {
                let res_msg = {
                    let mut st = st_c.borrow_mut();
                    st.ensure_bench_initialized(&raw_c, &rep_c);
                    let omens = st.bench_omens;
                    let pool_c = st.pool.clone();
                    let wt_c = st.weights.clone();
                    let econ_c = st.economy.clone();
                    if let (Some(b), Some(p)) = (st.bench.as_mut(), pool_c.as_deref()) {
                        let matched_action =
                            if etier.is_rare_only() && b.item.rarity == ItemRarity::Rare {
                                let crystallisation =
                                    resolve_essence_crystallisation_side(omens, eslot);
                                Some(CraftPlanAction::PerfectEssence {
                                    essence_id: ename.clone(),
                                    target_idx: 0,
                                    crystallisation,
                                })
                            } else if etier.is_magic_only() && b.item.rarity == ItemRarity::Magic {
                                Some(CraftPlanAction::EssenceMagic {
                                    essence_id: ename.clone(),
                                    target_idx: 0,
                                })
                            } else {
                                None
                            };

                        if let Some(action) = matched_action {
                            let fallback_wt;
                            let wt_ref = match wt_c.as_deref() {
                                Some(w) => w,
                                None => {
                                    fallback_wt = WeightTable::builtin_clean_room();
                                    &fallback_wt
                                }
                            };
                            match b.apply_action(&action, p, wt_ref, econ_c.as_deref()) {
                                Ok(res) => {
                                    let msg = format!("✓ {}", res.summary);
                                    st.bench_status = Some((res.summary, false));
                                    st.cancel_bench_pob_eval();
                                    st.sub_tab = CraftSubTab::VirtualBench;
                                    Ok(msg)
                                }
                                Err(e) => Err(e.to_string()),
                            }
                        } else {
                            match b.add_what_if_mod(&mid, 0.75, p) {
                                Ok(()) => {
                                    st.bench_status = Some((format!("Simulated {ename}"), false));
                                    st.cancel_bench_pob_eval();
                                    st.sub_tab = CraftSubTab::VirtualBench;
                                    Ok(format!("✓ Added {ename} mod to Virtual Bench"))
                                }
                                Err(e) => Err(e.to_string()),
                            }
                        }
                    } else {
                        Err("Craft pool still loading.".to_string())
                    }
                };
                match res_msg {
                    Ok(m) => {
                        ui_c.show_status_toast(&m, false);
                        ui_c.rerender_craft_panel();
                    }
                    Err(e) => ui_c.show_status_toast(&e, true),
                }
            });
            row.append(&sim_btn);
        }

        let rep_t = Rc::clone(report);
        let idx_t = Rc::clone(pool_index);
        tips.attach_dynamic(&row, move || {
            let ind = idx_t.essences.get(idx_pos)?;
            let e = rep_t.available_essences.get(ind.essence_idx)?;
            Some(explain_essence_guarantee(
                &e.essence_name,
                ind.tier_label,
                &ind.clean_stat,
                e.applies_to_current_rarity,
                &e.note,
            ))
        });
        rows.push((idx_pos, row.downgrade()));
        list_box.append(&row);
    }

    EssencesViewCache {
        usable_hdr,
        other_hdr,
        empty_lbl: empty_lbl.downgrade(),
        rows,
    }
}

#[allow(clippy::too_many_arguments)]
fn update_essences_view(
    list_box: &GtkBox,
    count_lbl: &Label,
    essences_cache: &Rc<RefCell<Option<EssencesViewCache>>>,
    candidate_raw: &Rc<str>,
    report: &Rc<DeterministicCraftReport>,
    pool_index: &Rc<CachedPoolIndex>,
    query: &str,
    craft_state: &Rc<RefCell<CraftUiState>>,
    ui: &OverlayUi,
    tips: &TooltipManager,
) {
    // Quiet 1-line `.subtitle` explainer (NO heavy gold box!)
    count_lbl.set_text(
        "Magic to Rare (Lesser/Normal/Greater): +1 guaranteed mod, 0 random. Rare Only (Perfect/Corrupted): swaps 1 mod (pair with Crystallisation).",
    );

    let mut cache_ref = essences_cache.borrow_mut();
    let cache = cache_ref.get_or_insert_with(|| {
        build_essences_cache(
            list_box,
            candidate_raw,
            report,
            pool_index,
            craft_state,
            ui,
            tips,
        )
    });

    let tokens: Vec<String> = query
        .split_whitespace()
        .map(|t| t.to_ascii_lowercase())
        .filter(|t| !t.is_empty())
        .collect();

    let mut usable_shown = 0usize;
    let mut other_shown = 0usize;
    for (idx_pos, row_w) in &cache.rows {
        let ind = &pool_index.essences[*idx_pos];
        let matched = tokens.is_empty()
            || tokens
                .iter()
                .all(|tok| ind.search_haystack.contains(tok.as_str()));
        if matched {
            if ind.applies_to_current_rarity {
                usable_shown += 1;
            } else {
                other_shown += 1;
            }
        }
        if let Some(row) = row_w.upgrade()
            && row.is_visible() != matched
        {
            row.set_visible(matched);
        }
    }

    if let Some(uh) = cache.usable_hdr.as_ref().and_then(|w| w.upgrade()) {
        let show = usable_shown > 0;
        if uh.is_visible() != show {
            uh.set_visible(show);
        }
        if show {
            let txt = format!("USABLE NOW (CURRENT RARITY) ({usable_shown})");
            if uh.text().as_str() != txt {
                uh.set_text(&txt);
            }
        }
    }
    if let Some(oh) = cache.other_hdr.as_ref().and_then(|w| w.upgrade()) {
        let show = other_shown > 0;
        if oh.is_visible() != show {
            oh.set_visible(show);
        }
        if show {
            let txt = format!("OTHER RARITY ({other_shown})");
            if oh.text().as_str() != txt {
                oh.set_text(&txt);
            }
        }
    }
    if let Some(el) = cache.empty_lbl.upgrade() {
        let empty = usable_shown == 0 && other_shown == 0;
        if el.is_visible() != empty {
            el.set_visible(empty);
        }
    }
}
