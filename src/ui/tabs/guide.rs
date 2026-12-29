use super::breakdown::build_archetype_section;
use crate::types::{ComparisonResult, GuideProgress, SlotEvaluation};
use crate::ui::OverlayUi;
use crate::ui::build_drawer::{
    BuildDoctorUiState, build_doctor_drawer, explain_build_doctor_toggle,
};
use crate::ui::format::{rule, section_header_with_tip, wrap_scroll_scaled};
use crate::ui::tooltip::TooltipManager;
use crate::ui::tooltip_content::{
    RichTooltip, explain_control, explain_guide_match, explain_guide_node,
    explain_guide_skill_group, glossary_tooltip,
};
use gtk4::prelude::*;
use gtk4::{
    Align, Box as GtkBox, Button, Entry, EventControllerFocus, FlowBox, Label, Orientation,
    SelectionMode,
};
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Debug, Clone, Default)]
pub(crate) struct GuideUiState {
    /// `None` = auto (expanded when no guide is linked or when a fetch error is displayed).
    pub source_expanded: Option<bool>,
    /// `None` = unedited (falls back to linked `guide_progress.source_url` / `active_source`);
    /// `Some(s)` = explicit user draft (including `Some("")` when cleared).
    pub draft_text: Option<String>,
    pub loading: bool,
    pub status: Option<String>,
    pub error: Option<String>,
    pub active_source: Option<String>,
    pub stage_manual: bool,
    pub notes_expanded: bool,
}

pub(crate) fn guide_source_is_expanded(has_guide: bool, state: &GuideUiState) -> bool {
    state
        .source_expanded
        .unwrap_or(!has_guide || state.error.is_some())
}

pub(crate) fn guide_body_has_editable_entries(has_guide: bool, state: &GuideUiState) -> bool {
    guide_source_is_expanded(has_guide, state)
}

pub(crate) fn format_preset_display_name(preset: &str) -> &'static str {
    match crate::config::AppConfig::normalize_preset_name(preset) {
        "tank" => "Tank",
        "dps" => "DPS",
        "speed" => "Speed",
        _ => "Balanced",
    }
}

pub(crate) fn format_preset_pill_label(preset: &str) -> String {
    format!("Preset: {}", format_preset_display_name(preset))
}

struct GuidePanelCtx<'a> {
    res: &'a ComparisonResult,
    ui: &'a OverlayUi,
    guide_state: &'a Rc<RefCell<GuideUiState>>,
    state_snap: &'a GuideUiState,
    slots_vec: &'a [String],
    raw_item: &'a str,
    has_guide: bool,
    tips: &'a TooltipManager,
}

fn append_guide_controls_bar(inner: &GtkBox, ctx: &GuidePanelCtx<'_>, source_expanded: bool) {
    let ctrl_row = GtkBox::new(Orientation::Horizontal, 6);
    let preset_display = format_preset_display_name(&ctx.res.preset_name);
    let preset_btn = Button::with_label(&format_preset_pill_label(&ctx.res.preset_name));
    preset_btn.add_css_class("sell-strict-btn");
    preset_btn.set_valign(Align::Center);
    ctx.tips.attach(
        &preset_btn,
        explain_control("guide_preset", Some(preset_display)),
    );
    {
        let ui_c = ctx.ui.clone();
        let raw_c = ctx.raw_item.to_string();
        preset_btn.connect_clicked(move |_| {
            ui_c.request_cycle_preset(raw_c.clone());
        });
    }
    ctrl_row.append(&preset_btn);

    let doctor_btn = Button::with_label("⤢ Build Doctor");
    doctor_btn.add_css_class("craft-expand-btn");
    doctor_btn.set_valign(Align::Center);
    ctx.tips
        .attach(&doctor_btn, explain_build_doctor_toggle(false));
    {
        let ui_c = ctx.ui.clone();
        doctor_btn.connect_clicked(move |_| ui_c.toggle_build_doctor_expand());
    }
    ctrl_row.append(&doctor_btn);

    let spacer = GtkBox::new(Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    ctrl_row.append(&spacer);

    let toggle_lbl = if source_expanded {
        "Guide Source ▴"
    } else if ctx.has_guide {
        "Change Guide ▾"
    } else {
        "Link Guide ▾"
    };
    let toggle_src_btn = Button::with_label(toggle_lbl);
    toggle_src_btn.add_css_class("hdr-btn");
    if source_expanded {
        toggle_src_btn.add_css_class("active");
    }
    toggle_src_btn.set_valign(Align::Center);
    ctx.tips.attach(
        &toggle_src_btn,
        explain_control("guide_toggle_source", None),
    );
    {
        let gs_c = Rc::clone(ctx.guide_state);
        let ui_c = ctx.ui.clone();
        let has_guide = ctx.has_guide;
        toggle_src_btn.connect_clicked(move |_| {
            {
                let mut g = gs_c.borrow_mut();
                let currently_open = guide_source_is_expanded(has_guide, &g);
                g.source_expanded = Some(!currently_open);
            }
            ui_c.rerender_guide_panel();
        });
    }
    ctrl_row.append(&toggle_src_btn);
    inner.append(&ctrl_row);
}

fn append_guide_status_banners(inner: &GtkBox, state_snap: &GuideUiState) {
    if state_snap.loading
        && let Some(status_txt) = state_snap
            .status
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or(Some("⏳ Loading guide…"))
    {
        let sbox = GtkBox::new(Orientation::Horizontal, 6);
        sbox.add_css_class("price-warn-banner");
        let sl = Label::new(Some(status_txt));
        sl.add_css_class("price-warn-text");
        sl.set_xalign(0.0);
        sl.set_wrap(true);
        sl.set_max_width_chars(60);
        sbox.append(&sl);
        inner.append(&sbox);
    }
    if let Some(err_txt) = state_snap
        .error
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let ebox = GtkBox::new(Orientation::Horizontal, 6);
        ebox.add_css_class("price-err-banner");
        let el = Label::new(Some(err_txt));
        el.add_css_class("price-err-text");
        el.set_xalign(0.0);
        el.set_wrap(true);
        el.set_max_width_chars(60);
        ebox.append(&el);
        inner.append(&ebox);
    }
}

fn build_guide_source_actions_row(ctx: &GuidePanelCtx<'_>) -> GtkBox {
    let act_row = GtkBox::new(Orientation::Horizontal, 5);
    let paste_btn = Button::with_label("Paste & Load");
    paste_btn.add_css_class("hdr-btn");
    paste_btn.add_css_class("price-action-btn");
    paste_btn.set_sensitive(!ctx.state_snap.loading);
    ctx.tips
        .attach_lazy_key(&paste_btn, |k| explain_control(k, None), "guide_paste_load");
    {
        let ui_c = ctx.ui.clone();
        let slots_c = ctx.slots_vec.to_vec();
        let raw_c = ctx.raw_item.to_string();
        paste_btn.connect_clicked(move |_| {
            ui_c.request_paste_and_load_guide(slots_c.clone(), raw_c.clone());
        });
    }
    act_row.append(&paste_btn);

    let has_any_source = ctx.has_guide
        || ctx
            .state_snap
            .active_source
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());

    let refresh_btn = Button::with_label("↻ Refresh");
    refresh_btn.add_css_class("hdr-btn");
    refresh_btn.set_sensitive(has_any_source && !ctx.state_snap.loading);
    ctx.tips
        .attach_lazy_key(&refresh_btn, |k| explain_control(k, None), "guide_refresh");
    {
        let ui_c = ctx.ui.clone();
        let slots_c = ctx.slots_vec.to_vec();
        let raw_c = ctx.raw_item.to_string();
        refresh_btn.connect_clicked(move |_| {
            ui_c.request_refresh_guide(slots_c.clone(), raw_c.clone());
        });
    }
    act_row.append(&refresh_btn);

    let clear_btn = Button::with_label("✕ Clear");
    clear_btn.add_css_class("hdr-btn");
    clear_btn.set_sensitive(
        (has_any_source || ctx.state_snap.error.is_some()) && !ctx.state_snap.loading,
    );
    ctx.tips
        .attach_lazy_key(&clear_btn, |k| explain_control(k, None), "guide_clear");
    {
        let ui_c = ctx.ui.clone();
        clear_btn.connect_clicked(move |_| {
            ui_c.request_clear_guide();
        });
    }
    act_row.append(&clear_btn);
    act_row
}

fn append_guide_source_editor(inner: &GtkBox, ctx: &GuidePanelCtx<'_>) {
    let sbox = GtkBox::new(Orientation::Vertical, 5);
    sbox.add_css_class("table-box");

    let entry_row = GtkBox::new(Orientation::Horizontal, 5);
    let src_entry = Entry::new();
    src_entry.add_css_class("filter-min-entry");
    src_entry.set_hexpand(true);
    src_entry.set_valign(Align::Center);
    src_entry.set_placeholder_text(Some(
        "Maxroll, pobb.in, poe.ninja, PoB code, or .xml/.build path…",
    ));
    let initial_txt = if let Some(ref draft) = ctx.state_snap.draft_text {
        draft.clone()
    } else if let Some(gp) = &ctx.res.guide_progress {
        gp.source_url.clone()
    } else {
        ctx.state_snap.active_source.clone().unwrap_or_default()
    };
    if !initial_txt.is_empty() {
        src_entry.set_text(&initial_txt);
    }
    src_entry.set_sensitive(!ctx.state_snap.loading);
    ctx.tips.attach_lazy_key(
        &src_entry,
        |k| explain_control(k, None),
        "guide_source_entry",
    );

    // Grant Wayland layer-shell keyboard input on Entry focus (same proven pattern as Price tab).
    {
        let focus_ctrl = EventControllerFocus::new();
        let ui_focus = ctx.ui.clone();
        focus_ctrl.connect_enter(move |_| {
            ui_focus.ensure_keyboard_on_demand();
        });
        src_entry.add_controller(focus_ctrl);
    }
    {
        let gs_c = Rc::clone(ctx.guide_state);
        src_entry.connect_changed(move |e| {
            gs_c.borrow_mut().draft_text = Some(e.text().to_string());
        });
    }
    {
        let gs_c = Rc::clone(ctx.guide_state);
        let ui_c = ctx.ui.clone();
        let slots_c = ctx.slots_vec.to_vec();
        let raw_c = ctx.raw_item.to_string();
        src_entry.connect_activate(move |e| {
            if gs_c.borrow().loading {
                return;
            }
            let txt = e.text().trim().to_string();
            if !txt.is_empty() {
                ui_c.request_set_guide_source(txt, slots_c.clone(), raw_c.clone());
            }
        });
    }
    entry_row.append(&src_entry);

    let load_btn = Button::with_label("Load");
    load_btn.add_css_class("hdr-btn");
    load_btn.add_css_class("price-action-btn");
    load_btn.set_valign(Align::Center);
    load_btn.set_sensitive(!ctx.state_snap.loading);
    ctx.tips
        .attach_lazy_key(&load_btn, |k| explain_control(k, None), "guide_load");
    {
        let entry_w = src_entry.downgrade();
        let gs_c = Rc::clone(ctx.guide_state);
        let ui_c = ctx.ui.clone();
        let slots_c = ctx.slots_vec.to_vec();
        let raw_c = ctx.raw_item.to_string();
        load_btn.connect_clicked(move |_| {
            let txt = entry_w
                .upgrade()
                .map(|e| e.text().trim().to_string())
                .unwrap_or_else(|| {
                    gs_c.borrow()
                        .draft_text
                        .as_deref()
                        .unwrap_or("")
                        .trim()
                        .to_string()
                });
            ui_c.request_set_guide_source(txt, slots_c.clone(), raw_c.clone());
        });
    }
    entry_row.append(&load_btn);
    sbox.append(&entry_row);

    sbox.append(&build_guide_source_actions_row(ctx));
    inner.append(&sbox);
}

fn append_guide_stage_selector(inner: &GtkBox, gp: &GuideProgress, ctx: &GuidePanelCtx<'_>) {
    let ghdr = Label::new(Some(&format!(
        "{} ({})  ·  Passives {}/{}",
        gp.guide_title, gp.provider, gp.allocated_in_stage, gp.total_in_stage
    )));
    ghdr.set_xalign(0.0);
    ghdr.set_wrap(true);
    ghdr.set_max_width_chars(62);
    ghdr.add_css_class("subtitle");
    if let Some(t) = glossary_tooltip("build_guide") {
        ctx.tips.attach(&ghdr, t);
    }
    inner.append(&ghdr);

    if gp.stage_names.len() <= 1 {
        return;
    }

    let flow = FlowBox::new();
    flow.add_css_class("stage-flow");
    flow.set_selection_mode(SelectionMode::None);
    flow.set_homogeneous(false);
    flow.set_row_spacing(4);
    flow.set_column_spacing(5);
    flow.set_min_children_per_line(1);
    flow.set_max_children_per_line(6);

    // Auto stage pill unlocks manual pinning back to character-level auto-advance.
    let auto_lbl = if !ctx.state_snap.stage_manual && ctx.res.character.level > 0 {
        format!("Auto (Lv {})", ctx.res.character.level)
    } else {
        "Auto".to_string()
    };
    let auto_btn = Button::with_label(&auto_lbl);
    auto_btn.add_css_class("slot-tab");
    if !ctx.state_snap.stage_manual {
        auto_btn.add_css_class("active");
    }
    auto_btn.set_sensitive(!ctx.state_snap.loading);
    ctx.tips
        .attach_lazy_key(&auto_btn, |k| explain_control(k, None), "guide_stage_auto");
    {
        let ui_c = ctx.ui.clone();
        let slots_c = ctx.slots_vec.to_vec();
        let raw_c = ctx.raw_item.to_string();
        auto_btn.connect_clicked(move |_| {
            ui_c.request_guide_stage(None, slots_c.clone(), raw_c.clone());
        });
    }
    flow.insert(&auto_btn, -1);

    for (i, sname) in gp.stage_names.iter().enumerate() {
        let is_active = i == gp.active_stage_index;
        let pill_txt = if is_active && !ctx.state_snap.stage_manual {
            format!("• {sname}")
        } else {
            sname.clone()
        };
        let b = Button::with_label(&pill_txt);
        b.add_css_class("slot-tab");
        if is_active {
            b.add_css_class("active");
        }
        b.set_sensitive(!ctx.state_snap.loading);
        ctx.tips.attach(
            &b,
            RichTooltip::new(
                format!("Guide Stage: {sname}"),
                "build",
                "Pins your [[build_guide]] target affixes, next passives, and gem checklist to this stage.",
            )
            .section(
                "Behavior",
                "✓ Saved across restarts until changed.\n• Click **Auto** to follow your character level automatically.",
            )
            .keywords(&["build_guide"]),
        );
        let ui_c = ctx.ui.clone();
        let slots_c = ctx.slots_vec.to_vec();
        let raw_c = ctx.raw_item.to_string();
        b.connect_clicked(move |_| {
            ui_c.request_guide_stage(Some(i), slots_c.clone(), raw_c.clone());
        });
        flow.insert(&b, -1);
    }
    inner.append(&flow);
}

fn append_guide_notes_section(inner: &GtkBox, gp: &GuideProgress, ctx: &GuidePanelCtx<'_>) {
    if gp.notes.is_empty() {
        return;
    }
    let nhdr = GtkBox::new(Orientation::Horizontal, 6);
    let nsh = section_header_with_tip(&format!("GUIDE NOTES ({})", gp.notes.len()), ctx.tips);
    nsh.set_hexpand(true);
    nhdr.append(&nsh);
    if gp.notes.len() > 3 {
        let expanded = ctx.state_snap.notes_expanded;
        let nbtn = Button::with_label(if expanded {
            "Show less ▴"
        } else {
            "Show all ▾"
        });
        nbtn.add_css_class("hdr-btn");
        if expanded {
            nbtn.add_css_class("active");
        }
        nbtn.set_valign(Align::Center);
        ctx.tips
            .attach_lazy_key(&nbtn, |k| explain_control(k, None), "guide_notes_toggle");
        {
            let gs_c = Rc::clone(ctx.guide_state);
            let ui_c = ctx.ui.clone();
            nbtn.connect_clicked(move |_| {
                {
                    let mut g = gs_c.borrow_mut();
                    g.notes_expanded = !g.notes_expanded;
                }
                ui_c.rerender_guide_panel();
            });
        }
        nhdr.append(&nbtn);
    }
    inner.append(&nhdr);

    let notes_box = GtkBox::new(Orientation::Vertical, 2);
    notes_box.add_css_class("table-box");
    let show_limit = if ctx.state_snap.notes_expanded {
        gp.notes.len()
    } else {
        3
    };
    for note in gp.notes.iter().take(show_limit) {
        let nl = Label::new(Some(&format!("• {note}")));
        nl.set_xalign(0.0);
        nl.set_wrap(true);
        nl.set_max_width_chars(62);
        nl.add_css_class("advice-text");
        notes_box.append(&nl);
    }
    inner.append(&notes_box);
}

fn append_guide_target_affixes(inner: &GtkBox, eval: &SlotEvaluation, tips: &TooltipManager) {
    let Some(gm) = &eval.guide_match else {
        return;
    };
    inner.append(&section_header_with_tip(
        &format!(
            "TARGET AFFIXES FOR {} ({}% MATCH)",
            eval.slot.to_uppercase(),
            gm.match_pct
        ),
        tips,
    ));

    let abox = GtkBox::new(Orientation::Vertical, 3);
    abox.add_css_class("table-box");
    let matched_s = if gm.matched_affixes.is_empty() {
        "None yet".to_string()
    } else {
        gm.matched_affixes
            .iter()
            .map(|m| format!("✓ {m}"))
            .collect::<Vec<_>>()
            .join("   ")
    };
    let ml = Label::new(Some(&matched_s));
    ml.set_xalign(0.0);
    ml.set_wrap(true);
    ml.add_css_class("diff-pos");
    abox.append(&ml);

    if !gm.missing_affixes.is_empty() {
        let miss_s = gm
            .missing_affixes
            .iter()
            .map(|m| format!("○ {m}"))
            .collect::<Vec<_>>()
            .join("   ");
        let msl = Label::new(Some(&miss_s));
        msl.set_xalign(0.0);
        msl.set_wrap(true);
        msl.add_css_class("subtitle");
        abox.append(&msl);
    }
    tips.attach(&abox, explain_guide_match(gm, &eval.slot));
    inner.append(&abox);
}

fn append_guide_passive_nodes(inner: &GtkBox, gp: &GuideProgress, tips: &TooltipManager) {
    inner.append(&section_header_with_tip(
        "NEXT PASSIVE NODES TO ALLOCATE",
        tips,
    ));

    let nbox = GtkBox::new(Orientation::Vertical, 4);
    nbox.add_css_class("table-box");
    if gp.next_nodes.is_empty() {
        let done = Label::new(Some("✓ All passive nodes for this stage are allocated!"));
        done.set_xalign(0.0);
        done.set_wrap(true);
        done.add_css_class("diff-pos");
        nbox.append(&done);
    } else {
        for (i, node) in gp.next_nodes.iter().enumerate() {
            let nrow = GtkBox::new(Orientation::Vertical, 1);
            let (icon, cls) = match node.node_type.as_str() {
                "Keystone" => ("★", "node-keystone"),
                "Notable" | "Ascendancy" => ("◆", "node-notable"),
                _ => ("•", "node-small"),
            };
            let title = Label::new(Some(&format!("{}. {icon} {}", i + 1, node.name)));
            title.set_xalign(0.0);
            title.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            title.add_css_class(cls);
            nrow.append(&title);
            if !node.stats.is_empty() {
                let st = Label::new(Some(&format!("    {}", node.stats.join(" · "))));
                st.set_xalign(0.0);
                st.set_wrap(true);
                st.set_max_width_chars(60);
                st.add_css_class("node-stat");
                nrow.append(&st);
            }
            let node_owned = node.clone();
            tips.attach_dynamic(&nrow, move || Some(explain_guide_node(&node_owned)));
            nbox.append(&nrow);
        }
    }
    inner.append(&nbox);
}

fn append_guide_skill_checklist(inner: &GtkBox, gp: &GuideProgress, tips: &TooltipManager) {
    if gp.skill_groups.is_empty() {
        return;
    }
    inner.append(&section_header_with_tip("SKILL & SUPPORT CHECKLIST", tips));

    let skbox = GtkBox::new(Orientation::Vertical, 4);
    skbox.add_css_class("table-box");
    for grp in gp.skill_groups.iter().take(10) {
        let mark = if grp.active_equipped { "✓" } else { "○" };
        let sup_str = grp
            .supports
            .iter()
            .map(|s| format!("{} {}", if s.equipped { "✓" } else { "○" }, s.name))
            .collect::<Vec<_>>()
            .join(" · ");
        let line = if sup_str.is_empty() {
            format!("{mark} {}", grp.active_name)
        } else {
            format!("{mark} {}: {sup_str}", grp.active_name)
        };
        let l = Label::new(Some(&line));
        l.set_xalign(0.0);
        l.set_wrap(true);
        l.set_max_width_chars(62);
        if grp.active_equipped && grp.supports.iter().all(|s| s.equipped) {
            l.add_css_class("diff-pos");
        } else if grp.active_equipped {
            l.add_css_class("tbl-name");
        } else {
            l.add_css_class("subtitle");
        }
        let grp_owned = grp.clone();
        tips.attach_dynamic(&l, move || Some(explain_guide_skill_group(&grp_owned)));
        skbox.append(&l);
    }
    inner.append(&skbox);
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_guide_body(
    body: &GtkBox,
    res: &ComparisonResult,
    eval: &SlotEvaluation,
    ui: OverlayUi,
    guide_state: Rc<RefCell<GuideUiState>>,
    doctor_state: Rc<RefCell<BuildDoctorUiState>>,
    tips: &TooltipManager,
    scroll_max_h: i32,
) -> bool {
    let (doctor_expanded, doctor_loading, doctor_report) = {
        let ds = doctor_state.borrow();
        (ds.expanded, ds.loading, ds.report.clone())
    };
    if doctor_expanded {
        build_doctor_drawer(body, doctor_report, doctor_loading, ui, tips, scroll_max_h);
        return false;
    }

    let inner = GtkBox::new(Orientation::Vertical, 6);
    let has_guide = res.guide_progress.is_some();
    let slots_vec: Vec<String> = res.slots.iter().map(|s| s.slot.clone()).collect();
    let state_snap = guide_state.borrow().clone();
    let source_expanded = guide_source_is_expanded(has_guide, &state_snap);

    let ctx = GuidePanelCtx {
        res,
        ui: &ui,
        guide_state: &guide_state,
        state_snap: &state_snap,
        slots_vec: &slots_vec,
        raw_item: &res.candidate_raw,
        has_guide,
        tips,
    };

    // 1. Compact Top Controls Bar: Preset Cycler + In-HUD Build Doctor + Collapsible Guide Source Toggle
    append_guide_controls_bar(&inner, &ctx, source_expanded);

    // 2. Live Guide Fetch Status / Actionable Error Banner (never hides fetch failures!)
    append_guide_status_banners(&inner, &state_snap);

    // 3. Collapsible "Guide Source" Bar (URL / PoB share code / .xml / .build path + 1-click actions)
    let built_editable_entries = if source_expanded {
        append_guide_source_editor(&inner, &ctx);
        true
    } else {
        false
    };

    // 4. Auto-detected Build Archetype, Skill Combos & Optimization Tips
    let showed_arch = res
        .archetype_report
        .as_ref()
        .is_some_and(|rep| build_archetype_section(&inner, rep, tips));

    let Some(gp) = &res.guide_progress else {
        if !state_snap.loading && state_snap.error.is_none() {
            let hint = Label::new(Some(
                "Paste a guide URL or PoB code above to track passives, gems, and slot affixes.",
            ));
            hint.set_xalign(0.0);
            hint.set_wrap(true);
            hint.set_max_width_chars(60);
            hint.add_css_class("subtitle");
            inner.append(&hint);
        }
        wrap_scroll_scaled(body, &inner, scroll_max_h);
        return built_editable_entries;
    };

    if showed_arch {
        inner.append(&rule());
        inner.append(&section_header_with_tip("LINKED BUILD GUIDE", tips));
    }

    // 5. Guide header & wrapping Stage Selector Pills (Auto + Stage 0..N)
    append_guide_stage_selector(&inner, gp, &ctx);

    // 6. Collapsible Guide Notes (when PoB XML or guide provides author notes)
    append_guide_notes_section(&inner, gp, &ctx);

    // 7. Current Slot Target Affixes
    append_guide_target_affixes(&inner, eval, tips);

    // 8. Next Passive Nodes
    append_guide_passive_nodes(&inner, gp, tips);

    // 9. Skill & Support Gem Checklist
    append_guide_skill_checklist(&inner, gp, tips);

    wrap_scroll_scaled(body, &inner, scroll_max_h);
    debug_assert_eq!(
        built_editable_entries,
        guide_body_has_editable_entries(has_guide, &state_snap)
    );
    built_editable_entries
}
