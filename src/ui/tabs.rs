use crate::maps::{TabletRelicKind, TabletRelicReport};
use crate::pob::archetypes::{
    BuildArchetypeReport, ComboState, ItemDemandReport, OptimizationTip, human_affix_label,
};
use crate::pob::tiering;
use crate::types::{
    AngeSafetyInfo, AutoFixOption, BaseCraftHint, BuildBreakageReport, ComparableListing,
    ComparisonResult, PriceEstimate, PriceFilterSpec, PriceQueryOptions, RankedAffix,
    SlotEvaluation, StatDeltas, WaystoneReport,
};
use crate::ui::OverlayUi;
use crate::ui::assets::{
    ICON_FIXER_WARN, ICON_MERCHANT, ICON_PRICE, ICON_SYNC, ICON_TRADE_EXT, currency_orb_widget,
    icon_button, icon_widget,
};
use crate::ui::build_drawer::{
    BuildDoctorUiState, build_doctor_drawer, explain_build_doctor_toggle,
};
use crate::ui::maps_drawer::build_tablet_relic_scanner_card;
use crate::ui::format::{
    add_table_row, clean_zero, diff_cls, drops_res_cap, fmt_diff, fmt_inf, fmt_num, fmt_pct,
    fmt_signed, format_age_hours, format_price_alt, format_price_ex, has_price_spread,
    is_offline_estimate, is_sell_callout_threshold, key_changes, make_kpi, new_table_grid,
    res_cap, rule, section_header_with_tip, wrap_scroll_scaled,
};
use crate::ui::scaling::scale_px;
use crate::ui::tooltip::TooltipManager;
use crate::ui::tooltip_content::{
    RichTooltip, explain_affix, explain_ange_safety, explain_archetype_banner, explain_axis_chip,
    explain_base_craft_hint, explain_build_breakage, explain_combo_card, explain_comp_listing,
    explain_control, explain_copied_anoint, explain_dump_queue_button, explain_guide_match,
    explain_guide_node, explain_guide_skill_group, explain_hero_kpi, explain_histogram_bucket,
    explain_meta_demand, explain_opt_tip, explain_price_error, explain_price_filter_row,
    explain_price_kpi, explain_reforge_ev, explain_skill_row, explain_stat_metric,
    explain_tablet_relic_report, explain_waystone_kpi, explain_waystone_mod,
    explain_weapon_set_audit, glossary_tooltip,
};
use gtk4::glib;
use gtk4::pango::EllipsizeMode;
use gtk4::prelude::*;
use gtk4::{
    Align, Box as GtkBox, Button, Entry, EventControllerFocus, FlowBox, Grid, Label, Orientation,
    ProgressBar, SelectionMode, SizeGroup, SizeGroupMode,
};
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// Lazily builds `explain_stat_metric` ONLY when a user hovers one of the 4 cells in a stat row,
/// sharing one `Rc` payload across all 4 cells instead of eagerly constructing and 4× cloning a
/// full `RichTooltip` on every render.
fn attach_stat_row_tooltip(
    cells: [Label; 4],
    tips: &TooltipManager,
    name: Cow<'static, str>,
    now_s: String,
    new_s: String,
) {
    let data = Rc::new((name, now_s, new_s));
    for cell in cells {
        let d = Rc::clone(&data);
        tips.attach_dynamic(&cell, move || {
            Some(explain_stat_metric(&d.0, Some(&d.1), Some(&d.2)))
        });
    }
}

/// Lazily builds `explain_skill_row` ONLY on hover, sharing one `Rc<SkillDelta>` across all 4 cells.
fn attach_skill_row_tooltip(
    cells: [Label; 4],
    tips: &TooltipManager,
    sk: &crate::types::SkillDelta,
) {
    let data = Rc::new(sk.clone());
    for cell in cells {
        let d = Rc::clone(&data);
        tips.attach_dynamic(&cell, move || Some(explain_skill_row(&d)));
    }
}

pub(crate) fn build_hero_kpis(container: &GtkBox, eval: &SlotEvaluation, tips: &TooltipManager) {
    let d = &eval.deltas;
    let eval_rc = Rc::new(eval.clone());
    // 1. Offense KPI (Combo if multi-skill else Main DPS)
    let (dps_lbl, dps_pct, old_v, new_v) = if eval.skills.len() > 1 && d.rotation_old_dps > 0.0 {
        ("COMBO DPS", d.rotation_dps_pct, d.rotation_old_dps, d.rotation_new_dps)
    } else {
        ("DPS", d.dps_pct, d.old_dps, d.new_dps)
    };
    let disabled = d.old_dps > 0.0 && d.new_dps == 0.0;
    let dps_tone = if disabled {
        "neg"
    } else if dps_pct > 0.5 {
        "pos"
    } else if dps_pct < -0.5 {
        "neg"
    } else {
        ""
    };
    let dps_val = if disabled {
        "OFF".to_string()
    } else {
        fmt_pct(dps_pct)
    };
    let dps_box = make_kpi(
        dps_lbl,
        &dps_val,
        &format!("{} → {}", fmt_num(old_v), fmt_num(new_v)),
        dps_tone,
        true,
    );
    {
        let ev = Rc::clone(&eval_rc);
        tips.attach_dynamic(&dps_box, move || Some(explain_hero_kpi(dps_lbl, &ev)));
    }
    container.append(&dps_box);

    // 2. EHP KPI (supports ∞ EHP)
    let (ehp_val, ehp_sub, ehp_tone) = if d.new_ehp_inf && !d.old_ehp_inf {
        ("∞".to_string(), format!("{} → ∞", fmt_num(d.old_ehp)), "pos")
    } else if d.old_ehp_inf && !d.new_ehp_inf {
        ("-∞".to_string(), format!("∞ → {}", fmt_num(d.new_ehp)), "neg")
    } else if d.old_ehp_inf && d.new_ehp_inf {
        ("∞".to_string(), "∞ → ∞".to_string(), "")
    } else {
        let tone = if d.ehp_pct > 1.0 {
            "pos"
        } else if d.ehp_pct < -1.0 {
            "neg"
        } else {
            ""
        };
        (
            fmt_pct(d.ehp_pct),
            format!("{} → {}", fmt_num(d.old_ehp), fmt_num(d.new_ehp)),
            tone,
        )
    };
    let ehp_box = make_kpi("EFF. HP", &ehp_val, &ehp_sub, ehp_tone, false);
    {
        let ev = Rc::clone(&eval_rc);
        tips.attach_dynamic(&ehp_box, move || Some(explain_hero_kpi("EFF. HP", &ev)));
    }
    container.append(&ehp_box);

    // 3. Worst Max Hit KPI
    let wm_diff = d.new_worst_max_hit - d.old_worst_max_hit;
    let wm_tone = if wm_diff > 10.0 {
        "pos"
    } else if wm_diff < -10.0 {
        "neg"
    } else {
        ""
    };
    let max_box = make_kpi(
        "MAX HIT",
        &fmt_diff(wm_diff, "", None),
        &format!(
            "{} → {}",
            fmt_num(d.old_worst_max_hit),
            fmt_num(d.new_worst_max_hit)
        ),
        wm_tone,
        false,
    );
    {
        let ev = Rc::clone(&eval_rc);
        tips.attach_dynamic(&max_box, move || Some(explain_hero_kpi("MAX HIT", &ev)));
    }
    container.append(&max_box);

    // 4. Resists / Spirit KPI (accurate old_cap vs new_cap resist uncap check)
    let res_sum = d.fire_res + d.cold_res + d.light_res + d.chaos_res;
    let drops_cap = drops_res_cap(d.old_fire_res, d.fire_res_max_old, d.new_fire_res, d.fire_res_max_new)
        || drops_res_cap(d.old_cold_res, d.cold_res_max_old, d.new_cold_res, d.cold_res_max_new)
        || drops_res_cap(d.old_light_res, d.light_res_max_old, d.new_light_res, d.light_res_max_new);
    let spirit_break = d.old_spirit_unreserved >= 0.0 && d.new_spirit_unreserved < 0.0;
    let (r_lbl, r_val, r_sub, r_tone) = if spirit_break {
        (
            "SPIRIT ⚠",
            fmt_diff(d.spirit, "", None),
            format!("free {:.0}", clean_zero(d.new_spirit_unreserved, 0.05)),
            "neg",
        )
    } else if drops_cap {
        (
            "RESISTS ⚠",
            "UNCAP".to_string(),
            format!(
                "F{:.0} C{:.0} L{:.0}",
                d.new_fire_res, d.new_cold_res, d.new_light_res
            ),
            "warn",
        )
    } else if d.spirit.abs() >= 1.0 && res_sum.abs() < 5.0 {
        (
            "SPIRIT",
            fmt_diff(d.spirit, "", None),
            format!("{:.0} → {:.0}", d.old_spirit, d.new_spirit),
            if d.spirit > 0.0 { "pos" } else { "neg" },
        )
    } else {
        let tone = if res_sum >= 5.0 {
            "pos"
        } else if res_sum <= -5.0 {
            "neg"
        } else {
            ""
        };
        (
            "RESISTS",
            fmt_diff(res_sum, "%", None),
            format!(
                "F{:.0} C{:.0} L{:.0}",
                d.new_fire_res, d.new_cold_res, d.new_light_res
            ),
            tone,
        )
    };
    let res_box = make_kpi(r_lbl, &r_val, &r_sub, r_tone, false);
    tips.attach_dynamic(&res_box, move || Some(explain_hero_kpi(r_lbl, &eval_rc)));
    container.append(&res_box);
}

pub(crate) fn build_waystone_kpis(container: &GtkBox, ws: &WaystoneReport, tips: &TooltipManager) {
    let bricks = ws.mods.iter().filter(|m| m.severity == "brick").count();
    let warns = ws.mods.iter().filter(|m| m.severity == "warn").count();

    let tier_b = make_kpi(
        "TIER",
        &format!("T{}", ws.tier),
        &format!("Area Lv {}", ws.area_level),
        "",
        true,
    );
    tips.attach(&tier_b, explain_waystone_kpi("TIER", ws));
    container.append(&tier_b);

    let rar_b = make_kpi(
        "ITEM RARITY",
        &format!("+{}%", ws.item_rarity_pct),
        &format!("Drop +{}%", ws.waystone_drop_pct),
        if ws.item_rarity_pct >= 80 { "pos" } else { "" },
        false,
    );
    tips.attach(&rar_b, explain_waystone_kpi("ITEM RARITY", ws));
    container.append(&rar_b);

    let pack_b = make_kpi(
        "PACK SIZE",
        &format!("+{}%", ws.pack_size_pct),
        "monster packs",
        if ws.pack_size_pct >= 25 { "pos" } else { "" },
        false,
    );
    tips.attach(&pack_b, explain_waystone_kpi("PACK SIZE", ws));
    container.append(&pack_b);

    let (bw_sub, bw_tone) = if bricks > 0 {
        ("brick mods", "neg")
    } else if warns > 0 {
        ("caution mods", "warn")
    } else {
        ("clean map", "pos")
    };
    let bw_b = make_kpi(
        "BRICKS / WARNS",
        &format!("{bricks} / {warns}"),
        bw_sub,
        bw_tone,
        false,
    );
    tips.attach(&bw_b, explain_waystone_kpi("BRICKS / WARNS", ws));
    container.append(&bw_b);
}

pub(crate) fn build_tablet_relic_kpis(
    container: &GtkBox,
    tr: &TabletRelicReport,
    div_rate: f64,
    tips: &TooltipManager,
) {
    let tier_tone = match tr.tier.as_str() {
        "S" | "A" => "pos",
        "B" => "",
        _ => "warn",
    };
    let tier_k = make_kpi(
        "TIER",
        &format!("{}-TIER", tr.tier),
        if tr.kind == TabletRelicKind::PrecursorTablet {
            tr.mechanic.label()
        } else {
            "Sekhema Relic"
        },
        tier_tone,
        true,
    );
    tips.attach(&tier_k, explain_tablet_relic_report(tr, div_rate));
    container.append(&tier_k);

    let score_k = make_kpi(
        "JUICE SCORE",
        &format!("{}/100", tr.juice_score),
        &format!("{} mods", tr.mods.len()),
        if tr.juice_score >= 70 { "pos" } else { "" },
        false,
    );
    tips.attach(&score_k, explain_tablet_relic_report(tr, div_rate));
    container.append(&score_k);

    let (third_lbl, third_val, third_sub) = match tr.kind {
        TabletRelicKind::PrecursorTablet => (
            "TOWER REACH",
            tr.maps_in_range
                .map(|m| format!("{m} maps"))
                .unwrap_or_else(|| "—".to_string()),
            "maps affected",
        ),
        TabletRelicKind::SekhemaRelic => (
            "FOOTPRINT",
            tr.relic_shape
                .map(|s| s.footprint().to_string())
                .unwrap_or_else(|| "?".to_string()),
            "altar tiles",
        ),
    };
    let reach_k = make_kpi(third_lbl, &third_val, third_sub, "", false);
    tips.attach(&reach_k, explain_tablet_relic_report(tr, div_rate));
    container.append(&reach_k);

    let v_tone = if tr.verdict.contains("JUICE") || tr.verdict.contains("SELL") {
        "pos"
    } else if tr.verdict.contains("REFORGE") {
        "warn"
    } else {
        ""
    };
    let verdict_k = make_kpi(
        "ACTION",
        &tr.verdict,
        &tr.rarity,
        v_tone,
        false,
    );
    tips.attach(&verdict_k, explain_tablet_relic_report(tr, div_rate));
    container.append(&verdict_k);
}

pub(crate) fn build_tablet_relic_body(
    body: &GtkBox,
    tr: &TabletRelicReport,
    div_rate: f64,
    compact: bool,
    tips: &TooltipManager,
) {
    if !tr.plain_summary.trim().is_empty() {
        let l = Label::new(Some(&format!("›  {}", tr.plain_summary.trim())));
        l.set_xalign(0.0);
        l.set_wrap(true);
        l.set_max_width_chars(64);
        l.add_css_class("takeaway");
        tips.attach(&l, explain_tablet_relic_report(tr, div_rate));
        body.append(&l);
    }
    if compact {
        return;
    }
    build_tablet_relic_scanner_card(body, tr, div_rate, tips);
}

fn append_affix_rows(
    abox: &GtkBox,
    affixes: &[RankedAffix],
    limit: Option<usize>,
    slot_hint: Option<&str>,
    tips: &TooltipManager,
) {
    let iter_len = limit.map_or(affixes.len(), |n| n.min(affixes.len()));
    let has_any_tier = affixes[..iter_len].iter().any(|a| a.mod_tier.is_some());
    let slot_rc: Option<Rc<str>> = slot_hint.map(Rc::from);
    for af in &affixes[..iter_len] {
        let tier_cls = match af.tier.as_str() {
            "unique" => "tier-unique",
            "rare" => "tier-rare",
            "magic" => "tier-magic",
            _ => "tier-normal",
        };
        let row_w = GtkBox::new(Orientation::Horizontal, 6);
        row_w.add_css_class("affix-row");
        row_w.add_css_class(tier_cls);

        let kind_l = Label::new(Some(&af.affix_type));
        kind_l.add_css_class("affix-kind");
        // Trade-style prefix / suffix tint (P# red, S# blue in the `poe2` theme).
        let side_cls = match af.affix_type.as_str() {
            "PRE" => Some("affix-pre"),
            "SUF" => Some("affix-suf"),
            _ => None,
        };
        if let Some(c) = side_cls {
            kind_l.add_css_class(c);
        }
        kind_l.set_xalign(0.0);
        kind_l.set_valign(Align::Center);
        row_w.append(&kind_l);

        if has_any_tier {
            let tier_txt = af.mod_tier.map(|t| format!("T{t}")).unwrap_or_default();
            let tier_l = Label::new(Some(&tier_txt));
            tier_l.add_css_class("affix-tier");
            tier_l.add_css_class(tier_cls);
            if let Some(c) = side_cls {
                tier_l.add_css_class(c);
            }
            tier_l.set_xalign(0.0);
            tier_l.set_valign(Align::Center);
            row_w.append(&tier_l);
        }

        let txt_l = Label::new(Some(&af.text));
        txt_l.add_css_class("affix-text");
        txt_l.add_css_class(tier_cls);
        txt_l.set_xalign(0.0);
        txt_l.set_hexpand(true);
        txt_l.set_wrap(true);
        txt_l.set_max_width_chars(48);
        row_w.append(&txt_l);

        let meta_tag = match (af.roll_pct, af.tag.is_empty()) {
            (Some(r), false) => Some(format!("{r}% · {}", af.tag)),
            (Some(r), true) => Some(format!("{r}%")),
            (None, false) => Some(af.tag.clone()),
            (None, true) => None,
        };
        if let Some(tag_txt) = meta_tag {
            let tag_l = Label::new(Some(&tag_txt));
            tag_l.add_css_class("affix-tag");
            tag_l.add_css_class(tier_cls);
            tag_l.set_valign(Align::Center);
            row_w.append(&tag_l);
        }
        let af_owned = af.clone();
        let slot_c = slot_rc.clone();
        tips.attach_dynamic(&row_w, move || Some(explain_affix(&af_owned, slot_c.as_deref())));
        abox.append(&row_w);
    }
}

pub(crate) fn should_show_meta_demand(demand: &ItemDemandReport) -> bool {
    !demand.matches.is_empty()
        && (demand.features.matching_build_count > 0
            || demand.features.combo_enabler_score >= 0.50)
}

fn format_meta_share_pct(pct: f64) -> String {
    if !pct.is_finite() || pct <= 0.0 {
        return "0%".to_string();
    }
    if pct >= 9.95 {
        format!("{pct:.0}%")
    } else if pct >= 0.1 {
        format!("{pct:.1}%")
    } else {
        "<0.1%".to_string()
    }
}

fn format_meta_demand_header(demand: &ItemDemandReport) -> String {
    let pct_s = format_meta_share_pct(demand.features.meta_demand_share * 100.0);
    let count = demand
        .features
        .matching_build_count
        .max(demand.matches.len());
    let b_word = if count == 1 { "Build" } else { "Builds" };
    let role = demand.features.primary_role.trim();
    if role.is_empty() {
        format!("{pct_s} Ladder · {count} {b_word}")
    } else {
        format!("{pct_s} Ladder · {count} {b_word} · {role}")
    }
}

fn format_price_meta_demand_line(demand: &ItemDemandReport) -> Option<String> {
    let top = demand.matches.first()?;
    let pct_s = format_meta_share_pct(demand.features.meta_demand_share * 100.0);
    Some(format!(
        "{pct_s} · Top Buyer: {} ({:.0}%)",
        top.archetype_name,
        top.fit_score * 100.0
    ))
}

fn abbreviate_buyer_affix_tag(label: &str) -> Cow<'_, str> {
    match label.trim() {
        "Energy Shield" => Cow::Borrowed("ES"),
        "Maximum Life" => Cow::Borrowed("Life"),
        "Movement Speed" => Cow::Borrowed("MS"),
        "Physical DPS" => Cow::Borrowed("Phys DPS"),
        "Elemental DPS" => Cow::Borrowed("Ele DPS"),
        "Attack Speed" => Cow::Borrowed("AS"),
        "Cast Speed" => Cow::Borrowed("CS"),
        "Critical Hit Chance" | "Crit Chance" => Cow::Borrowed("Crit"),
        "Critical Damage Bonus" | "Crit Damage" => Cow::Borrowed("Crit Dmg"),
        "Spell Damage" => Cow::Borrowed("Spell Dmg"),
        "Physical Damage" => Cow::Borrowed("Phys Dmg"),
        "Chaos Resistance" => Cow::Borrowed("Chaos Res"),
        "Elemental Resistances" | "Fire Resistance" | "Cold Resistance"
        | "Lightning Resistance" => Cow::Borrowed("Res"),
        "Item Rarity" => Cow::Borrowed("Rarity"),
        "+Melee Skill Levels" => Cow::Borrowed("+Melee"),
        "+Spell Skill Levels" => Cow::Borrowed("+Spell"),
        "+Minion Skill Levels" => Cow::Borrowed("+Minion"),
        "+Projectile Skill Levels" => Cow::Borrowed("+Proj"),
        "+Skill Levels" => Cow::Borrowed("+Skills"),
        other => Cow::Borrowed(other),
    }
}

fn format_buyer_affix_tags(matched: &[String]) -> String {
    if matched.is_empty() {
        return String::new();
    }
    let items: Vec<Cow<'_, str>> = matched
        .iter()
        .take(2)
        .map(|a| {
            let human = a
                .strip_prefix("Unique: ")
                .unwrap_or_else(|| human_affix_label(a));
            abbreviate_buyer_affix_tag(human)
        })
        .collect();
    items.join(", ")
}

fn format_weapon_set_role(role: &str) -> String {
    role.split('_')
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut chars = w.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub(crate) fn build_meta_demand_strip(
    body: &GtkBox,
    demand: &ItemDemandReport,
    decision: &str,
    tips: &TooltipManager,
) {
    let is_enabler = demand.features.combo_enabler_score >= 0.72;
    let cross_build_callout = matches!(decision, "bad" | "unusable")
        && (is_enabler || demand.features.meta_demand_share >= 0.15);

    let box_w = GtkBox::new(Orientation::Vertical, 2);
    box_w.add_css_class("meta-demand-box");
    if is_enabler || cross_build_callout {
        box_w.add_css_class("meta-enabler");
    }

    tips.attach(&box_w, explain_meta_demand(demand, cross_build_callout));

    let hdr = GtkBox::new(Orientation::Horizontal, 6);
    let pill = Label::new(Some(if is_enabler {
        "★ COMBO-ENABLER"
    } else {
        "META DEMAND"
    }));
    pill.add_css_class("meta-pill");
    if is_enabler || cross_build_callout {
        pill.add_css_class("meta-pill-enabler");
    }
    pill.set_valign(Align::Center);
    hdr.append(&pill);

    let summary = Label::new(Some(&format_meta_demand_header(demand)));
    summary.add_css_class("meta-summary");
    summary.set_xalign(0.0);
    summary.set_hexpand(true);
    summary.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    summary.set_max_width_chars(32);
    hdr.append(&summary);
    box_w.append(&hdr);

    for m in demand.matches.iter().take(3) {
        let row = GtkBox::new(Orientation::Horizontal, 6);
        row.add_css_class("meta-buyer-row");

        let name_lbl = Label::new(Some(&format!(
            "{} ({:.1}%)",
            m.archetype_name, m.meta_share_pct
        )));
        name_lbl.add_css_class("meta-buyer-name");
        name_lbl.set_xalign(0.0);
        name_lbl.set_hexpand(true);
        name_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        name_lbl.set_max_width_chars(26);
        row.append(&name_lbl);

        let tags = format_buyer_affix_tags(&m.matched_affixes);
        let fit_txt = if tags.is_empty() {
            format!("{:.0}% fit", m.fit_score * 100.0)
        } else {
            format!("{:.0}% · {tags}", m.fit_score * 100.0)
        };
        let fit_lbl = Label::new(Some(&fit_txt));
        fit_lbl.add_css_class("meta-buyer-fit");
        fit_lbl.set_xalign(1.0);
        fit_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        fit_lbl.set_max_width_chars(24);
        row.append(&fit_lbl);

        box_w.append(&row);
    }

    body.append(&box_w);
}

pub(crate) fn should_show_base_craft_hint(hint: &BaseCraftHint) -> bool {
    (hint.worth_crafting || !hint.missed_breakpoints.is_empty() || hint.drop_tier_note.is_some())
        && (!hint.headline.trim().is_empty()
            || hint
                .drop_tier_note
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty()))
}

pub(crate) fn build_base_hint_strip(
    body: &GtkBox,
    hint: &BaseCraftHint,
    tips: &TooltipManager,
) {
    let headline = if !hint.headline.trim().is_empty() {
        hint.headline.trim()
    } else if let Some(dt) = hint.drop_tier_note.as_deref() {
        dt.trim()
    } else {
        return;
    };

    let strip = GtkBox::new(Orientation::Horizontal, 6);
    strip.add_css_class("base-hint-strip");

    let badge_txt = if !hint.badge.trim().is_empty() {
        hint.badge.trim().to_string()
    } else if hint.ilvl > 0 {
        format!("iLv {}", hint.ilvl)
    } else {
        "BASE".to_string()
    };
    let badge = Label::new(Some(&badge_txt));
    badge.add_css_class("base-hint-badge");
    if hint.worth_crafting {
        badge.add_css_class("good");
    } else if !hint.missed_breakpoints.is_empty() {
        badge.add_css_class("warn");
    }
    badge.set_valign(Align::Center);
    strip.append(&badge);

    let hl = Label::new(Some(headline));
    hl.set_xalign(0.0);
    hl.set_hexpand(true);
    hl.set_wrap(true);
    hl.set_max_width_chars(50);
    hl.add_css_class("advice-text");
    strip.append(&hl);

    tips.attach(&strip, explain_base_craft_hint(hint));
    body.append(&strip);
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_summary_body(
    body: &GtkBox,
    eval: &SlotEvaluation,
    item_demand: Option<&ItemDemandReport>,
    base_craft_hint: Option<&BaseCraftHint>,
    tablet_relic: Option<&TabletRelicReport>,
    sell_decision: Option<&str>,
    price: Option<&PriceEstimate>,
    sell_threshold_ex: f64,
    sell_hint: Option<&str>,
    compact: bool,
    ui: OverlayUi,
    tips: &TooltipManager,
    scale: f64,
) {
    // 0. Tablet / Relic Scanner summary card if attached
    if let Some(tr) = tablet_relic {
        let div_rate = price
            .map(|p| p.divine_ex_rate)
            .filter(|r| r.is_finite() && *r > 1.0)
            .unwrap_or(100.0);
        build_tablet_relic_scanner_card(body, tr, div_rate, tips);
    }
    // 1. One-line takeaway (the headline advice)
    if let Some(first) = eval.advice.first() {
        let l = Label::new(Some(&format!("›  {first}")));
        l.set_xalign(0.0);
        l.set_wrap(true);
        l.set_max_width_chars(54);
        l.add_css_class("takeaway");
        tips.attach(
            &l,
            RichTooltip::new(
                "PoB 2 Takeaway",
                "build",
                "Headline recommendation synthesized from simulating this exact swap on your active character.",
            )
            .section("Summary", first)
            .keywords(&["verdict_tiers", "combo_dps", "ehp", "max_hit"]),
        );
        body.append(&l);
    }

    // 1a. Pre-Equip Breakage Auto-Fix Strip (attributes, Spirit, resistances, disabled skills)
    if let Some(brk) = eval
        .breakage
        .as_ref()
        .filter(|b| !b.summary.trim().is_empty() || !b.issues.is_empty())
    {
        let div_rate = price
            .map(|p| p.divine_ex_rate)
            .filter(|r| r.is_finite() && *r > 1.0)
            .unwrap_or(100.0);
        build_breakage_strip(body, brk, div_rate, tips);
    }

    // 1b. PoB-Mechanics Multi-Axis Strip (Mapping · Bossing · Tankiness + Weakest Vector)
    if let Some(tr) = &eval.tier_report {
        let astrip = GtkBox::new(Orientation::Vertical, 1);
        astrip.add_css_class("axis-strip");

        let arow = GtkBox::new(Orientation::Horizontal, 8);
        let axis_cls = |sym: &str| {
            if sym.contains('▲') {
                "axis-up"
            } else if sym.contains('▼') {
                "axis-down"
            } else {
                "axis-mid"
            }
        };
        for (name, ax) in [
            ("Map", &tr.mapping),
            ("Boss", &tr.bossing),
            ("Tank", &tr.tankiness),
        ] {
            let chip = Label::new(Some(&format!("{name} {}", ax.symbol)));
            chip.add_css_class("axis-chip");
            chip.add_css_class(axis_cls(&ax.symbol));
            tips.attach(&chip, explain_axis_chip(name, &ax.grade, ax.score, &ax.summary));
            arow.append(&chip);
        }

        let sp = GtkBox::new(Orientation::Horizontal, 0);
        sp.set_hexpand(true);
        arow.append(&sp);

        let meta_txt = if !tr.weakest_vector.is_empty() {
            format!("{} · {}", tr.archetype, tr.weakest_vector)
        } else {
            tr.archetype.clone()
        };
        if !meta_txt.is_empty() {
            let ml = Label::new(Some(&meta_txt));
            ml.add_css_class("axis-meta");
            ml.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            ml.set_max_width_chars(30);
            tips.attach(
                &ml,
                RichTooltip::new(
                    "Build Profile & Weakest Vector",
                    "defense",
                    format!(
                        "Evaluating as a **{}** build (this slot carries {:.0}% weight). Your current [[weakest_vector]] is **{}**.",
                        tr.archetype, tr.slot_leverage_pct, tr.weakest_vector
                    ),
                )
                .keywords(&["weakest_vector", "max_hit", "verdict_tiers"]),
            );
            arow.append(&ml);
        }
        astrip.append(&arow);

        if let Some(focus_pill) =
            tiering::format_axis_focus_pill(tr, eval.upgrade_focus.as_ref())
        {
            let fl = Label::new(Some(&format!("▸ Focus: {focus_pill}")));
            fl.add_css_class("axis-focus");
            fl.set_xalign(0.0);
            fl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            fl.set_max_width_chars(58);
            let focus_summary = eval
                .upgrade_focus
                .as_ref()
                .map(|f| f.summary.as_str())
                .unwrap_or("Highlights the primary axis where this upgrade moves the needle most.");
            tips.attach(
                &fl,
                RichTooltip::new("Upgrade Focus", "build", focus_summary)
                    .keywords(&["mapping_axis", "bossing_axis", "tankiness_axis"]),
            );
            astrip.append(&fl);
        }

        if tr.mana_warning {
            let mw = Label::new(Some("⚠ Mana loop deficit: skill mana cost exceeds regen+leech"));
            mw.add_css_class("axis-mana-warn");
            mw.set_xalign(0.0);
            if let Some(t) = glossary_tooltip("mana_loop") {
                tips.attach(&mw, t);
            }
            astrip.append(&mw);
        }
        body.append(&astrip);
    } else if eval.decision == "good"
        && let Some(f) = eval.upgrade_focus.as_ref()
    {
        let fl = Label::new(Some(&format!("▸ Focus: {}", f.primary_axis)));
        fl.add_css_class("axis-focus");
        fl.set_xalign(0.0);
        fl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        fl.set_max_width_chars(58);
        tips.attach(
            &fl,
            RichTooltip::new("Upgrade Focus", "build", &f.summary)
                .keywords(&["mapping_axis", "bossing_axis", "tankiness_axis"]),
        );
        body.append(&fl);
    }

    // 2. Q20 + Iron Rune Potential Callout (antique-gold banner)
    if let Some(pot) = &eval.potential {
        let mut parts = vec![
            format!("DPS {}", fmt_pct(pot.dps_pct)),
            format!("EHP {}", fmt_pct(pot.ehp_pct)),
        ];
        if pot.phys_dps_new > 0.0 {
            parts.push(format!("pDPS {}", fmt_num(pot.phys_dps_new)));
        }
        if pot.armour_new > 0.0 {
            parts.push(format!("Armour {}", fmt_num(pot.armour_new)));
        }
        let tier_bump = eval
            .tier_report
            .as_ref()
            .and_then(|tr| tr.potential_tier_label.as_deref())
            .map(|s| format!("  ({s})"))
            .unwrap_or_default();
        let pbox = GtkBox::new(Orientation::Horizontal, 4);
        pbox.add_css_class("potential-box");
        let pl = Label::new(Some(&format!(
            "✦ Potential ({}): {}{tier_bump}",
            pot.label,
            parts.join(" · ")
        )));
        pl.set_xalign(0.0);
        pl.set_wrap(true);
        pl.set_max_width_chars(62);
        pl.add_css_class("potential-text");
        pbox.append(&pl);
        tips.attach(
            &pbox,
            RichTooltip::new(
                format!("Crafted Potential ({})", pot.label),
                "mechanic",
                "Simulated character power AFTER adding [[quality|20% Quality]] and slotting [[sockets_runes|Iron Runes]] into empty sockets ([[item_potential]]).",
            )
            .badge(parts.join(" · "))
            .note("Prevents vendoring a raw Q0 drop that actually beats your already-upgraded equipped item!")
            .keywords(&["item_potential", "quality", "sockets_runes"]),
        );
        body.append(&pbox);
    }

    // 2b. Smart Economic Callout: wealth-calibrated valuable item that doesn't fit this build
    // Never flag locked future upgrades (🔒) as SELL!.
    let not_locked = eval
        .tier_report
        .as_ref()
        .is_none_or(|t| !t.label.starts_with('🔒'));
    if not_locked
        && let Some(p) = price
        && is_sell_callout_threshold(false, sell_decision, p, sell_threshold_ex)
    {
        let fair = format_price_ex(p.fair_ex, p.divine_ex_rate);
        let alt = format_price_alt(p.fair_ex, p.divine_ex_rate);
        let val_str = if alt.is_empty() {
            format!("~{fair}")
        } else {
            format!("~{fair} ({alt})")
        };
        let has_warn = p
            .fixer_warning
            .as_deref()
            .is_some_and(|w| !w.trim().is_empty());

        let sbox = GtkBox::new(Orientation::Horizontal, 6);
        sbox.add_css_class("price-sell-box");
        sbox.add_css_class("price-plate");
        let mut sell_tip = RichTooltip::new(
            format!("SELL! Callout ({val_str})"),
            "pricing",
            "This item is NOT an upgrade for your character, but its [[fair_value]] beats your wealth-calibrated [[sell_callout|SELL! threshold]] — list it on Trade instead of vendoring!",
        )
        .keywords(&["sell_callout", "sell_strictness", "fair_value", "meta_demand"]);
        if let Some(h) = sell_hint.filter(|s| !s.is_empty()) {
            sell_tip = sell_tip.section("Your Wealth Calibration", h);
        }
        if has_warn {
            sell_tip = sell_tip.note("⚠ Suspected [[price_fixer]] bait was stripped from the floor when computing this estimate.");
        }

        // Attach SELL! tooltip to left orb+label box (sibling of inspect_btn) so moving off
        // inspect_btn onto the banner re-triggers cleanly instead of dropping hover.
        let sell_left = GtkBox::new(Orientation::Horizontal, 6);
        sell_left.set_hexpand(true);
        tips.attach(&sell_left, sell_tip);

        let orb = currency_orb_widget(p.fair_ex, p.divine_ex_rate, scale_px(20, scale, 14));
        orb.set_valign(Align::Center);
        sell_left.append(&orb);
        if has_warn {
            let w = icon_widget(ICON_FIXER_WARN, scale_px(13, scale, 10));
            w.set_valign(Align::Center);
            sell_left.append(&w);
        }

        let sl_txt = if is_offline_estimate(p) {
            format!("SELL! Est. {val_str} (offline est — verify on Trade)")
        } else {
            format!("SELL! Worth {val_str} — don't vendor")
        };
        let sl = Label::new(Some(&sl_txt));
        sl.set_xalign(0.0);
        sl.set_hexpand(true);
        sl.set_wrap(true);
        sl.set_max_width_chars(48);
        sl.add_css_class("price-sell-text");
        sell_left.append(&sl);
        sbox.append(&sell_left);

        let inspect_btn = icon_button(ICON_PRICE, scale_px(12, scale, 10), "Price →");
        inspect_btn.add_css_class("hdr-btn");
        inspect_btn.add_css_class("price-sell-btn");
        inspect_btn.set_valign(Align::Center);
        tips.attach(
            &inspect_btn,
            RichTooltip::new(
                "Inspect Market Comps",
                "control",
                "Pins the HUD open and switches straight to the Price tab so you can inspect the [[histogram]], filters, and live listings.",
            )
            .keywords(&["hud_pin", "fair_value"]),
        );
        inspect_btn.connect_clicked(move |_| ui.open_price_tab_pinned());
        sbox.append(&inspect_btn);

        body.append(&sbox);
    }

    // 2c. Carried-over Amulet Anoint fairness note
    if let Some(notable) = eval
        .copied_anoint
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let al = Label::new(Some(&format!(
            "✦ Anoint carried over for fair compare: {notable}"
        )));
        al.set_xalign(0.0);
        al.set_wrap(true);
        al.set_max_width_chars(62);
        al.add_css_class("anoint-carry-note");
        tips.attach(&al, explain_copied_anoint(notable));
        body.append(&al);
    }

    // 2d. Instant Base & iLv Breakpoint Craft Hint Strip
    if let Some(hint) = base_craft_hint.filter(|h| should_show_base_craft_hint(h)) {
        build_base_hint_strip(body, hint, tips);
    }

    if compact {
        return;
    }

    // 3. Key changes: 2-column, max 6, colored by direction only
    let changes = key_changes(&eval.deltas);
    if !changes.is_empty() {
        body.append(&section_header_with_tip("KEY CHANGES", tips));
        let g = Grid::new();
        g.set_column_homogeneous(true);
        g.set_column_spacing(18);
        g.set_row_spacing(1);
        for (i, (name, val, tone)) in changes.into_iter().take(6).enumerate() {
            let pair = GtkBox::new(Orientation::Horizontal, 6);
            let n = Label::new(Some(&name));
            n.set_xalign(0.0);
            n.set_hexpand(true);
            n.add_css_class("chg-name");
            let v = Label::new(Some(&val));
            v.set_xalign(1.0);
            v.add_css_class("chg-val");
            v.add_css_class(tone);
            pair.append(&n);
            pair.append(&v);
            tips.attach_dynamic(&pair, move || Some(explain_stat_metric(&name, None, Some(&val))));
            g.attach(&pair, (i % 2) as i32, (i / 2) as i32, 1, 1);
        }
        body.append(&g);
    }

    // 4. Affixes ranked by importance (PoE rarity language)
    if !eval.ranked_affixes.is_empty() {
        body.append(&section_header_with_tip("AFFIXES  ·  BY IMPORTANCE", tips));
        let abox = GtkBox::new(Orientation::Vertical, 1);
        append_affix_rows(&abox, &eval.ranked_affixes, Some(9), Some(&eval.slot), tips);
        if eval.ranked_affixes.len() > 9 {
            let more = eval.ranked_affixes.len() - 9;
            let ml = Label::new(Some(&format!("+{more} more affixes in Breakdown")));
            ml.set_xalign(0.0);
            ml.add_css_class("affix-more");
            tips.attach(
                &ml,
                RichTooltip::new(
                    "Additional Lower-Priority Mods",
                    "modifier",
                    "Lower-priority mods are hidden from the Summary card to keep loot decisions fast. Open Breakdown or Full PoB to inspect every modifier on this item.",
                )
                .keywords(&["prefix", "suffix", "mod_tier"]),
            );
            abox.append(&ml);
        }
        body.append(&abox);
    }

    // 4b. Cross-Build Meta Demand Strip (highlights combo-enablers & multi-build buyers)
    if let Some(demand) = item_demand.filter(|d| should_show_meta_demand(d)) {
        build_meta_demand_strip(body, demand, eval.decision.as_str(), tips);
    }

    // 5. Guide fit (single line)
    if let Some(gm) = &eval.guide_match {
        let gbox = GtkBox::new(Orientation::Horizontal, 8);
        gbox.set_margin_top(5);
        let badge = Label::new(Some(&format!("GUIDE {}%", gm.match_pct)));
        badge.add_css_class("guide-pct");
        badge.set_valign(Align::Start);
        if gm.match_pct < 40 {
            badge.add_css_class("miss");
        }
        let txt = Label::new(Some(&gm.summary));
        txt.set_xalign(0.0);
        txt.set_wrap(true);
        txt.set_hexpand(true);
        txt.set_max_width_chars(54);
        txt.add_css_class("advice-text");
        gbox.append(&badge);
        gbox.append(&txt);
        tips.attach(&gbox, explain_guide_match(gm, &eval.slot));
        body.append(&gbox);
    }
}

pub(crate) fn build_waystone_body(
    body: &GtkBox,
    ws: &WaystoneReport,
    compact: bool,
    tips: &TooltipManager,
    scroll_max_h: i32,
) {
    if !ws.summary.is_empty() {
        let l = Label::new(Some(&format!("›  {}", ws.summary)));
        l.set_xalign(0.0);
        l.set_wrap(true);
        l.set_max_width_chars(64);
        l.add_css_class("takeaway");
        tips.attach(
            &l,
            RichTooltip::new("Waystone Summary", "waystone", &ws.summary)
                .keywords(&["waystone", "max_hit"]),
        );
        body.append(&l);
    }
    if compact {
        return;
    }

    let inner = GtkBox::new(Orientation::Vertical, 3);
    inner.append(&section_header_with_tip("WAYSTONE MODS  ·  RISK ANALYSIS", tips));

    if ws.mods.is_empty() {
        let l = Label::new(Some("No explicit mods on this waystone."));
        l.set_xalign(0.0);
        l.add_css_class("advice-text");
        inner.append(&l);
    } else {
        // Group by severity: brick -> warn -> safe
        let mut ordered: Vec<&crate::types::WaystoneModRisk> = ws.mods.iter().collect();
        ordered.sort_by_key(|m| match m.severity.as_str() {
            "brick" => 0,
            "warn" => 1,
            _ => 2,
        });

        let mbox = GtkBox::new(Orientation::Vertical, 2);
        for m in ordered {
            let sev = match m.severity.as_str() {
                "brick" => "brick",
                "warn" => "warn",
                _ => "safe",
            };
            let sev_cls = format!("sev-{sev}");
            let sev_tag = match sev {
                "brick" => "BRICK",
                "warn" => "WARN",
                _ => "SAFE",
            };

            let row = GtkBox::new(Orientation::Horizontal, 6);
            row.add_css_class("ws-row");
            row.add_css_class(&sev_cls);

            let badge = Label::new(Some(sev_tag));
            badge.add_css_class("ws-sev");
            badge.add_css_class(&sev_cls);
            badge.set_xalign(0.0);
            badge.set_valign(Align::Start);
            row.append(&badge);

            let text_col = GtkBox::new(Orientation::Vertical, 1);
            text_col.set_hexpand(true);

            let mod_lbl = Label::new(Some(&m.text));
            mod_lbl.add_css_class("ws-text");
            mod_lbl.add_css_class(&sev_cls);
            mod_lbl.set_xalign(0.0);
            mod_lbl.set_wrap(true);
            mod_lbl.set_max_width_chars(50);
            text_col.append(&mod_lbl);

            if !m.reason.is_empty() {
                if m.reason.len() <= 26 {
                    row.append(&text_col);
                    let r_lbl = Label::new(Some(&m.reason));
                    r_lbl.add_css_class("ws-reason");
                    r_lbl.add_css_class(&sev_cls);
                    r_lbl.set_halign(Align::End);
                    r_lbl.set_valign(Align::Center);
                    row.append(&r_lbl);
                } else {
                    let r_lbl = Label::new(Some(&format!("↳ {}", m.reason)));
                    r_lbl.add_css_class("ws-reason");
                    r_lbl.add_css_class(&sev_cls);
                    r_lbl.set_xalign(0.0);
                    r_lbl.set_wrap(true);
                    r_lbl.set_max_width_chars(50);
                    text_col.append(&r_lbl);
                    row.append(&text_col);
                }
            } else {
                row.append(&text_col);
            }

            tips.attach(&row, explain_waystone_mod(m));
            mbox.append(&row);
        }
        inner.append(&mbox);
    }

    wrap_scroll_scaled(body, &inner, scroll_max_h);
}

pub(crate) fn build_breakdown_body(
    body: &GtkBox,
    res: &ComparisonResult,
    eval: &SlotEvaluation,
    ui: OverlayUi,
    tips: &TooltipManager,
    scroll_max_h: i32,
) {
    let inner = GtkBox::new(Orientation::Vertical, 3);
    build_breakdown_tables(&inner, res, eval, ui, tips);
    if !eval.ranked_affixes.is_empty() {
        inner.append(&section_header_with_tip("ALL AFFIXES", tips));
        let abox = GtkBox::new(Orientation::Vertical, 1);
        append_affix_rows(&abox, &eval.ranked_affixes, None, Some(&eval.slot), tips);
        inner.append(&abox);
    }
    if !eval.advice.is_empty() {
        inner.append(&section_header_with_tip("NOTES", tips));
        let abox = GtkBox::new(Orientation::Vertical, 2);
        abox.add_css_class("advice-box");
        for tip in &eval.advice {
            let l = Label::new(Some(&format!("•  {tip}")));
            l.set_xalign(0.0);
            l.set_wrap(true);
            l.set_max_width_chars(64);
            l.add_css_class("advice-text");
            tips.attach(
                &l,
                RichTooltip::new(
                    "PoB 2 Evaluation Note",
                    "build",
                    "Takeaway generated from simulating this item swap against your active Path of Building 2 character.",
                )
                .section("Note", tip)
                .keywords(&["verdict_tiers", "combo_dps", "ehp", "max_hit"]),
            );
            abox.append(&l);
        }
        inner.append(&abox);
    }
    wrap_scroll_scaled(body, &inner, scroll_max_h);
}

fn build_breakdown_tables(
    body: &GtkBox,
    res: &ComparisonResult,
    eval: &SlotEvaluation,
    ui: OverlayUi,
    tips: &TooltipManager,
) {
    let d = &eval.deltas;

    // Skills & Combo Table
    if !eval.skills.is_empty() {
        body.append(&section_header_with_tip("SKILLS & COMBO DPS", tips));

        let box_w = GtkBox::new(Orientation::Vertical, 0);
        box_w.add_css_class("table-box");
        let g = new_table_grid(tips);
        let mut row = 1;

        for sk in eval.skills.iter().take(6) {
            let check = if sk.in_rotation { "✓" } else { "·" };
            let label = if sk.is_main {
                format!("[{check}] ★ {}", sk.name)
            } else {
                format!("[{check}] {}", sk.name)
            };
            let cls = if sk.is_main {
                "main-skill"
            } else if !sk.in_rotation {
                "tbl-muted"
            } else {
                ""
            };
            let d_txt = if sk.base_dps > 0.0 && sk.new_dps == 0.0 {
                "DISABLED".to_string()
            } else {
                fmt_diff(sk.dps_delta, "", Some(sk.dps_pct))
            };
            let d_cls = if sk.base_dps > 0.0 && sk.new_dps == 0.0 {
                "diff-neg"
            } else {
                diff_cls(sk.dps_delta, 0.05)
            };
            let cells = add_table_row(
                &g,
                row,
                &label,
                cls,
                &fmt_num(sk.base_dps),
                &fmt_num(sk.new_dps),
                &d_txt,
                d_cls,
            );
            cells[0].add_css_class("eu5-hoverable");
            cells[0].set_cursor_from_name(Some("pointer"));
            {
                let click = gtk4::GestureClick::new();
                let ui_c = ui.clone();
                let skill_name = sk.name.clone();
                let next_inc = !sk.in_rotation;
                let cand = res.candidate_raw.clone();
                click.connect_released(move |_, _, _, _| {
                    ui_c.request_toggle_rotation_skill(skill_name.clone(), next_inc, cand.clone());
                });
                cells[0].add_controller(click);
            }
            attach_skill_row_tooltip(cells, tips, sk);
            row += 1;

            // Show significant DoT (Ignite / Bleed / Poison) sub-row
            if sk.base_dot_dps.max(sk.new_dot_dps) >= 5.0
                && (sk.new_dot_dps - sk.base_dot_dps).abs() >= 1.0
            {
                let dot_d = sk.new_dot_dps - sk.base_dot_dps;
                let b_s = fmt_num(sk.base_dot_dps);
                let n_s = fmt_num(sk.new_dot_dps);
                let cells = add_table_row(
                    &g,
                    row,
                    "  ↳ DoT / Ailment",
                    "",
                    &b_s,
                    &n_s,
                    &fmt_diff(dot_d, "", None),
                    diff_cls(dot_d, 0.5),
                );
                attach_stat_row_tooltip(cells, tips, Cow::Borrowed("DoT / Ailment"), b_s, n_s);
                row += 1;
            }
        }

        if eval.skills.len() > 1 && (d.rotation_old_dps > 0.0 || d.rotation_new_dps > 0.0) {
            let b_s = fmt_num(d.rotation_old_dps);
            let n_s = fmt_num(d.rotation_new_dps);
            let cells = add_table_row(
                &g,
                row,
                "Σ Combo Total",
                "combo-row",
                &b_s,
                &n_s,
                &fmt_diff(d.rotation_dps_delta, "", Some(d.rotation_dps_pct)),
                diff_cls(d.rotation_dps_delta, 0.05),
            );
            attach_stat_row_tooltip(cells, tips, Cow::Borrowed("Combo Total DPS"), b_s, n_s);
            row += 1;
        }

        // Key offensive secondary changes
        let hit_d = d.new_hit_chance - d.old_hit_chance;
        if hit_d.abs() >= 0.5 || (d.old_hit_chance > 0.0 && d.old_hit_chance < 85.0) {
            let b_s = format!("{:.0}%", d.old_hit_chance);
            let n_s = format!("{:.0}%", d.new_hit_chance);
            let cells = add_table_row(
                &g,
                row,
                "Hit Chance",
                "",
                &b_s,
                &n_s,
                &fmt_diff(hit_d, "%", None),
                if hit_d < -0.5 {
                    "diff-neg"
                } else if d.new_hit_chance < 80.0 && hit_d <= 0.0 {
                    "diff-warn"
                } else {
                    diff_cls(hit_d, 0.5)
                },
            );
            attach_stat_row_tooltip(cells, tips, Cow::Borrowed("Hit Chance"), b_s, n_s);
            row += 1;
        }
        let spd_d = d.new_speed - d.old_speed;
        if spd_d.abs() >= 0.02 {
            let b_s = format!("{:.2}/s", d.old_speed);
            let n_s = format!("{:.2}/s", d.new_speed);
            let cells = add_table_row(
                &g,
                row,
                "Attack / Cast Rate",
                "",
                &b_s,
                &n_s,
                &fmt_signed(spd_d, 2, 0.005, "/s"),
                diff_cls(spd_d, 0.01),
            );
            attach_stat_row_tooltip(cells, tips, Cow::Borrowed("Attack / Cast Rate"), b_s, n_s);
            row += 1;
        }
        let crit_d = d.new_crit - d.old_crit;
        if crit_d.abs() >= 0.2 {
            let b_s = format!("{:.1}%", d.old_crit);
            let n_s = format!("{:.1}%", d.new_crit);
            let cells = add_table_row(
                &g,
                row,
                "Crit Chance",
                "",
                &b_s,
                &n_s,
                &fmt_signed(crit_d, 1, 0.05, "%"),
                diff_cls(crit_d, 0.1),
            );
            attach_stat_row_tooltip(cells, tips, Cow::Borrowed("Crit Chance"), b_s, n_s);
            row += 1;
        }
        let cm_d = d.new_crit_multi - d.old_crit_multi;
        if cm_d.abs() >= 1.0 {
            let b_s = format!("{:.0}%", d.old_crit_multi);
            let n_s = format!("{:.0}%", d.new_crit_multi);
            let cells = add_table_row(
                &g,
                row,
                "Crit Damage",
                "",
                &b_s,
                &n_s,
                &fmt_signed(cm_d, 0, 0.5, "%"),
                diff_cls(cm_d, 0.5),
            );
            attach_stat_row_tooltip(cells, tips, Cow::Borrowed("Crit Damage"), b_s, n_s);
        }

        box_w.append(&g);
        body.append(&box_w);
    }

    // Defenses, Resists & Pinned Build Stats Table
    body.append(&section_header_with_tip("DEFENSES, RESISTS & KEY STATS", tips));

    let dbox = GtkBox::new(Orientation::Vertical, 0);
    dbox.add_css_class("table-box");
    let dg = new_table_grid(tips);
    let mut r = 1;

    let pinned = &res.pinned_stats;
    let is_pinned = |k: &str| pinned.iter().any(|p| p.eq_ignore_ascii_case(k));

    let mut add_def_row = |lbl: &'static str, name_cls: &str, now_s: String, new_s: String, diff_s: String, diff_c: &str| {
        let cells = add_table_row(&dg, r, lbl, name_cls, &now_s, &new_s, &diff_s, diff_c);
        attach_stat_row_tooltip(cells, tips, Cow::Borrowed(lbl), now_s, new_s);
        r += 1;
    };

    // Life (Core Rare Gold)
    add_def_row(
        "Max Life",
        if d.life.abs() >= 30.0 { "poe-unique" } else { "poe-rare" },
        fmt_num(d.old_life),
        fmt_num(d.new_life),
        fmt_diff(d.life, "", None),
        diff_cls(d.life, 0.5),
    );

    if d.es.abs() >= 1.0 || d.new_es > 0.0 || is_pinned("es") {
        add_def_row(
            "Energy Shield",
            if is_pinned("es") { "poe-unique" } else { "poe-rare" },
            fmt_num(d.old_es),
            fmt_num(d.new_es),
            fmt_diff(d.es, "", None),
            diff_cls(d.es, 0.5),
        );
    }

    if d.spirit.abs() >= 1.0 || (is_pinned("spirit") && d.new_spirit > 0.0) {
        add_def_row(
            "Spirit (Unres)",
            if is_pinned("spirit") || d.spirit.abs() >= 20.0 {
                "poe-unique"
            } else {
                "poe-rare"
            },
            format!("{:.0} ({:.0})", d.old_spirit, d.old_spirit_unreserved),
            format!("{:.0} ({:.0})", d.new_spirit, d.new_spirit_unreserved),
            fmt_diff(d.spirit, "", None),
            if d.new_spirit_unreserved < 0.0 {
                "diff-neg"
            } else {
                diff_cls(d.spirit, 0.5)
            },
        );
    }

    // Phys & Ele Max Hits
    let pm_d = d.new_phys_max - d.old_phys_max;
    if pm_d.abs() >= 1.0 {
        add_def_row(
            "Phys Max Hit",
            "poe-rare",
            fmt_num(d.old_phys_max),
            fmt_num(d.new_phys_max),
            fmt_diff(pm_d, "", None),
            diff_cls(pm_d, 0.5),
        );
    }
    let em_d = d.new_ele_max - d.old_ele_max;
    if em_d.abs() >= 1.0 {
        add_def_row(
            "Ele Max Hit (min)",
            "poe-rare",
            fmt_num(d.old_ele_max),
            fmt_num(d.new_ele_max),
            fmt_diff(em_d, "", None),
            diff_cls(em_d, 0.5),
        );
    }

    // Armour & Armour-vs-Ele
    if d.armour.abs() >= 1.0 || is_pinned("armour") {
        add_def_row(
            "Armour (PDR)",
            if is_pinned("armour") { "poe-unique" } else { "poe-rare" },
            format!("{} ({:.0}%)", fmt_num(d.old_armour), d.old_pdr),
            format!("{} ({:.0}%)", fmt_num(d.new_armour), d.new_pdr),
            fmt_diff(d.armour, "", None),
            diff_cls(d.armour, 0.5),
        );
    }
    let ea_d = d.new_ele_armour - d.old_ele_armour;
    if ea_d.abs() >= 1.0 || (is_pinned("ele_armour") && d.new_ele_armour > 0.0) {
        add_def_row(
            "Armour vs Ele",
            "poe-unique",
            fmt_num(d.old_ele_armour),
            fmt_num(d.new_ele_armour),
            fmt_diff(ea_d, "", None),
            diff_cls(ea_d, 0.5),
        );
    }
    if d.evasion.abs() >= 1.0 {
        add_def_row(
            "Evasion",
            "poe-magic",
            fmt_num(d.old_evasion),
            fmt_num(d.new_evasion),
            fmt_diff(d.evasion, "", None),
            diff_cls(d.evasion, 0.5),
        );
    }
    if d.block.abs() >= 0.5 || (is_pinned("block") && d.new_block > 0.0) {
        add_def_row(
            "Block Chance",
            if is_pinned("block") { "poe-unique" } else { "poe-rare" },
            format!("{:.0}%", d.old_block),
            format!("{:.0}%", d.new_block),
            fmt_diff(d.block, "%", None),
            diff_cls(d.block, 0.5),
        );
    }
    let def_d = d.new_deflect_chance - d.old_deflect_chance;
    if def_d.abs() >= 0.5 {
        add_def_row(
            "Deflect Chance",
            "poe-magic",
            format!("{:.0}%", d.old_deflect_chance),
            format!("{:.0}%", d.new_deflect_chance),
            fmt_diff(def_d, "%", None),
            diff_cls(def_d, 0.5),
        );
    }

    // Resistances that changed (with overcap & accurate old_cap vs new_cap check)
    for (lbl, ov, nv, dv, oc, old_max, new_max) in [
        ("Fire Resist", d.old_fire_res, d.new_fire_res, d.fire_res, d.new_fire_overcap, d.fire_res_max_old, d.fire_res_max_new),
        ("Cold Resist", d.old_cold_res, d.new_cold_res, d.cold_res, d.new_cold_overcap, d.cold_res_max_old, d.cold_res_max_new),
        ("Light Resist", d.old_light_res, d.new_light_res, d.light_res, d.new_light_overcap, d.light_res_max_old, d.light_res_max_new),
        ("Chaos Resist", d.old_chaos_res, d.new_chaos_res, d.chaos_res, d.new_chaos_overcap, d.chaos_res_max_old, d.chaos_res_max_new),
    ] {
        if dv.abs() >= 0.5 {
            let drops = lbl != "Chaos Resist" && drops_res_cap(ov, old_max, nv, new_max);
            let old_cap = res_cap(old_max);
            let new_s = if oc > 0.5 {
                format!("{nv:.0}% (+{oc:.0})")
            } else {
                format!("{nv:.0}%")
            };
            let diff_s = if drops {
                format!("{} ⚠", fmt_diff(dv, "%", None))
            } else {
                fmt_diff(dv, "%", None)
            };
            add_def_row(
                lbl,
                if drops || (ov < old_cap && dv >= 20.0) {
                    "poe-unique"
                } else {
                    "poe-rare"
                },
                format!("{ov:.0}%"),
                new_s,
                diff_s,
                if drops { "diff-warn" } else { diff_cls(dv, 0.5) },
            );
        }
    }

    // Move Speed / Light Radius / Rarity
    if d.move_speed_pct.abs() >= 0.5 {
        add_def_row(
            "Move Speed",
            "poe-unique",
            fmt_signed(d.old_ms_pct, 0, 0.5, "%"),
            fmt_signed(d.new_ms_pct, 0, 0.5, "%"),
            fmt_diff(d.move_speed_pct, "%", None),
            diff_cls(d.move_speed_pct, 0.5),
        );
    }
    if d.light_radius_pct.abs() >= 0.5 || is_pinned("light_radius") {
        add_def_row(
            "Light Radius",
            if is_pinned("light_radius") {
                "poe-unique"
            } else {
                "poe-magic"
            },
            format!("{:.0}%", d.old_light_radius_pct),
            format!("{:.0}%", d.new_light_radius_pct),
            fmt_diff(d.light_radius_pct, "%", None),
            diff_cls(d.light_radius_pct, 0.5),
        );
    }
    let rar_d = d.new_rarity_pct - d.old_rarity_pct;
    if rar_d.abs() >= 1.0 {
        add_def_row(
            "Item Rarity",
            "poe-rare",
            format!("{:.0}%", d.old_rarity_pct),
            format!("{:.0}%", d.new_rarity_pct),
            fmt_diff(rar_d, "%", None),
            diff_cls(rar_d, 0.5),
        );
    }

    // Sustain changes
    let lr_d = d.new_life_regen - d.old_life_regen;
    if lr_d.abs() >= 1.0 {
        add_def_row(
            "Life Regen",
            "poe-magic",
            format!("{:.1}/s", d.old_life_regen),
            format!("{:.1}/s", d.new_life_regen),
            fmt_signed(lr_d, 1, 0.05, "/s"),
            diff_cls(lr_d, 0.5),
        );
    }
    let ll_d = d.new_life_leech - d.old_life_leech;
    if ll_d.abs() >= 1.0 {
        add_def_row(
            "Life Leech",
            "poe-magic",
            format!("{:.1}/s", d.old_life_leech),
            format!("{:.1}/s", d.new_life_leech),
            fmt_signed(ll_d, 1, 0.05, "/s"),
            diff_cls(ll_d, 0.5),
        );
    }

    // Attribute changes (highlight if breaking reqs!)
    for (lbl, ov, nv, dv, breq) in [
        ("Strength", d.old_str, d.new_str, d.str_delta, d.build_req_str),
        ("Dexterity", d.old_dex, d.new_dex, d.dex_delta, d.build_req_dex),
        ("Intelligence", d.old_int, d.new_int, d.int_delta, d.build_req_int),
    ] {
        if dv.abs() >= 1.0 || (breq > 0.0 && nv < breq) {
            let breaks = breq > 0.0 && nv < breq;
            let diff_s = if breaks {
                format!("{} ⚠(<{:.0})", fmt_diff(dv, "", None), breq)
            } else {
                fmt_diff(dv, "", None)
            };
            add_def_row(
                lbl,
                if breaks { "poe-unique" } else { "poe-magic" },
                format!("{ov:.0}"),
                format!("{nv:.0}"),
                diff_s,
                if breaks { "diff-neg" } else { diff_cls(dv, 0.5) },
            );
        }
    }

    dbox.append(&dg);
    body.append(&dbox);
}

fn add_pob_section<I>(container: &GtkBox, title: &str, rows: I, tips: &TooltipManager)
where
    I: IntoIterator<Item = (Cow<'static, str>, String, String, String, &'static str)>,
{
    container.append(&section_header_with_tip(title, tips));

    let box_w = GtkBox::new(Orientation::Vertical, 0);
    box_w.add_css_class("table-box");
    let g = new_table_grid(tips);
    for (i, (name, now_s, new_s, diff_s, cls)) in rows.into_iter().enumerate() {
        let cells = add_table_row(&g, (i + 1) as i32, &name, "", &now_s, &new_s, &diff_s, cls);
        attach_stat_row_tooltip(cells, tips, name, now_s, new_s);
    }
    box_w.append(&g);
    container.append(&box_w);
}

pub(crate) fn build_full_pob_body(
    body: &GtkBox,
    eval: &SlotEvaluation,
    tips: &TooltipManager,
    scroll_max_h: i32,
) {
    let d: &StatDeltas = &eval.deltas;
    let inner = GtkBox::new(Orientation::Vertical, 6);

    // 1. Offense
    let off_rows = [
        (
            Cow::Owned(format!("Primary DPS ({})", d.dps_key)),
            fmt_num(d.old_dps),
            fmt_num(d.new_dps),
            fmt_diff(d.dps_delta, "", Some(d.dps_pct)),
            diff_cls(d.dps_delta, 0.05),
        ),
        (
            Cow::Borrowed("Combo Total DPS"),
            fmt_num(d.rotation_old_dps),
            fmt_num(d.rotation_new_dps),
            fmt_diff(d.rotation_dps_delta, "", Some(d.rotation_dps_pct)),
            diff_cls(d.rotation_dps_delta, 0.05),
        ),
        (
            Cow::Borrowed("Average Hit"),
            fmt_num(d.old_avg_hit),
            fmt_num(d.new_avg_hit),
            fmt_diff(d.new_avg_hit - d.old_avg_hit, "", None),
            diff_cls(d.new_avg_hit - d.old_avg_hit, 0.1),
        ),
        (
            Cow::Borrowed("Total DoT DPS"),
            fmt_num(d.old_dot_dps),
            fmt_num(d.new_dot_dps),
            fmt_diff(d.new_dot_dps - d.old_dot_dps, "", None),
            diff_cls(d.new_dot_dps - d.old_dot_dps, 0.1),
        ),
        (
            Cow::Borrowed("Attack / Cast Rate"),
            format!("{:.2}/s", d.old_speed),
            format!("{:.2}/s", d.new_speed),
            fmt_signed(d.new_speed - d.old_speed, 2, 0.005, "/s"),
            diff_cls(d.new_speed - d.old_speed, 0.01),
        ),
        (
            Cow::Borrowed("Hit Chance"),
            format!("{:.1}%", d.old_hit_chance),
            format!("{:.1}%", d.new_hit_chance),
            fmt_signed(d.new_hit_chance - d.old_hit_chance, 1, 0.05, "%"),
            diff_cls(d.new_hit_chance - d.old_hit_chance, 0.1),
        ),
        (
            Cow::Borrowed("Crit Chance / Multi"),
            format!("{:.1}% / {:.0}%", d.old_crit, d.old_crit_multi),
            format!("{:.1}% / {:.0}%", d.new_crit, d.new_crit_multi),
            format!(
                "{} / {}",
                fmt_signed(d.new_crit - d.old_crit, 1, 0.05, "%"),
                fmt_signed(d.new_crit_multi - d.old_crit_multi, 0, 0.5, "%")
            ),
            diff_cls(
                (d.new_crit - d.old_crit) + (d.new_crit_multi - d.old_crit_multi) * 0.1,
                0.1,
            ),
        ),
        (
            Cow::Borrowed("Area of Effect"),
            format!("{:.0}%", d.old_aoe_mod),
            format!("{:.0}%", d.new_aoe_mod),
            fmt_signed(d.new_aoe_mod - d.old_aoe_mod, 0, 0.5, "%"),
            diff_cls(d.new_aoe_mod - d.old_aoe_mod, 0.5),
        ),
        (
            Cow::Borrowed("Mana Cost"),
            format!("{:.0}", d.old_mana_cost),
            format!("{:.0}", d.new_mana_cost),
            fmt_signed(d.new_mana_cost - d.old_mana_cost, 0, 0.5, ""),
            diff_cls(d.old_mana_cost - d.new_mana_cost, 0.5),
        ),
    ];
    add_pob_section(&inner, "OFFENSE & SKILL MECHANICS", off_rows, tips);

    // 2. Pools & Resources
    let pool_rows = [
        (
            Cow::Borrowed("Life"),
            fmt_num(d.old_life),
            fmt_num(d.new_life),
            fmt_diff(d.life, "", None),
            diff_cls(d.life, 0.5),
        ),
        (
            Cow::Borrowed("Energy Shield"),
            fmt_num(d.old_es),
            fmt_num(d.new_es),
            fmt_diff(d.es, "", None),
            diff_cls(d.es, 0.5),
        ),
        (
            Cow::Borrowed("Mana"),
            fmt_num(d.old_mana),
            fmt_num(d.new_mana),
            fmt_diff(d.mana, "", None),
            diff_cls(d.mana, 0.5),
        ),
        (
            Cow::Borrowed("Spirit (Unreserved)"),
            format!("{:.0} ({:.0})", d.old_spirit, d.old_spirit_unreserved),
            format!("{:.0} ({:.0})", d.new_spirit, d.new_spirit_unreserved),
            fmt_diff(d.spirit, "", None),
            if d.new_spirit_unreserved < 0.0 {
                "diff-neg"
            } else {
                diff_cls(d.spirit, 0.5)
            },
        ),
    ];
    add_pob_section(&inner, "POOLS & RESOURCES", pool_rows, tips);

    // 3. Mitigation & All 5 Max Hits (handles ∞ EHP and CI ∞ Chaos Max Hit)
    let (ehp_diff_s, ehp_cls) = if d.new_ehp_inf && !d.old_ehp_inf {
        ("+∞".to_string(), "diff-pos")
    } else if d.old_ehp_inf && !d.new_ehp_inf {
        ("-∞".to_string(), "diff-neg")
    } else if d.old_ehp_inf && d.new_ehp_inf {
        ("0".to_string(), "diff-zero")
    } else {
        (fmt_diff(d.ehp, "", Some(d.ehp_pct)), diff_cls(d.ehp, 1.0))
    };
    let (chaos_diff_s, chaos_cls) = if d.new_chaos_max_hit_inf && !d.old_chaos_max_hit_inf {
        ("+∞".to_string(), "diff-pos")
    } else if d.old_chaos_max_hit_inf && !d.new_chaos_max_hit_inf {
        ("-∞".to_string(), "diff-neg")
    } else if d.old_chaos_max_hit_inf && d.new_chaos_max_hit_inf {
        ("0".to_string(), "diff-zero")
    } else {
        let cd = d.new_chaos_max - d.old_chaos_max;
        (fmt_diff(cd, "", None), diff_cls(cd, 0.5))
    };
    let def_rows = [
        (
            Cow::Borrowed("Total EHP"),
            fmt_inf(d.old_ehp, d.old_ehp_inf),
            fmt_inf(d.new_ehp, d.new_ehp_inf),
            ehp_diff_s,
            ehp_cls,
        ),
        (
            Cow::Borrowed("Phys Max Hit"),
            fmt_num(d.old_phys_max),
            fmt_num(d.new_phys_max),
            fmt_diff(d.new_phys_max - d.old_phys_max, "", None),
            diff_cls(d.new_phys_max - d.old_phys_max, 0.5),
        ),
        (
            Cow::Borrowed("Fire Max Hit"),
            fmt_num(d.old_fire_max),
            fmt_num(d.new_fire_max),
            fmt_diff(d.new_fire_max - d.old_fire_max, "", None),
            diff_cls(d.new_fire_max - d.old_fire_max, 0.5),
        ),
        (
            Cow::Borrowed("Cold Max Hit"),
            fmt_num(d.old_cold_max),
            fmt_num(d.new_cold_max),
            fmt_diff(d.new_cold_max - d.old_cold_max, "", None),
            diff_cls(d.new_cold_max - d.old_cold_max, 0.5),
        ),
        (
            Cow::Borrowed("Light Max Hit"),
            fmt_num(d.old_light_max),
            fmt_num(d.new_light_max),
            fmt_diff(d.new_light_max - d.old_light_max, "", None),
            diff_cls(d.new_light_max - d.old_light_max, 0.5),
        ),
        (
            Cow::Borrowed("Chaos Max Hit"),
            fmt_inf(d.old_chaos_max, d.old_chaos_max_hit_inf),
            fmt_inf(d.new_chaos_max, d.new_chaos_max_hit_inf),
            chaos_diff_s,
            chaos_cls,
        ),
        (
            Cow::Borrowed("Armour (PDR)"),
            format!("{} ({:.0}%)", fmt_num(d.old_armour), d.old_pdr),
            format!("{} ({:.0}%)", fmt_num(d.new_armour), d.new_pdr),
            fmt_diff(d.armour, "", None),
            diff_cls(d.armour, 0.5),
        ),
        (
            Cow::Borrowed("Armour vs Ele"),
            fmt_num(d.old_ele_armour),
            fmt_num(d.new_ele_armour),
            fmt_diff(d.new_ele_armour - d.old_ele_armour, "", None),
            diff_cls(d.new_ele_armour - d.old_ele_armour, 0.5),
        ),
        (
            Cow::Borrowed("Evasion (Evade%)"),
            format!("{} ({:.0}%)", fmt_num(d.old_evasion), d.old_evade_chance),
            format!("{} ({:.0}%)", fmt_num(d.new_evasion), d.new_evade_chance),
            fmt_diff(d.evasion, "", None),
            diff_cls(d.evasion, 0.5),
        ),
        (
            Cow::Borrowed("Block / Deflect"),
            format!("{:.0}% / {:.0}%", d.old_block, d.old_deflect_chance),
            format!("{:.0}% / {:.0}%", d.new_block, d.new_deflect_chance),
            format!(
                "{} / {}",
                fmt_signed(d.block, 0, 0.5, "%"),
                fmt_signed(d.new_deflect_chance - d.old_deflect_chance, 0, 0.5, "%")
            ),
            diff_cls(d.block + (d.new_deflect_chance - d.old_deflect_chance), 0.5),
        ),
        (
            Cow::Borrowed("Stun / Ailment Thr"),
            format!(
                "{} / {}",
                fmt_num(d.old_stun_thresh),
                fmt_num(d.old_ailment_thresh)
            ),
            format!(
                "{} / {}",
                fmt_num(d.new_stun_thresh),
                fmt_num(d.new_ailment_thresh)
            ),
            fmt_diff(d.new_stun_thresh - d.old_stun_thresh, "", None),
            diff_cls(d.new_stun_thresh - d.old_stun_thresh, 0.5),
        ),
    ];
    add_pob_section(&inner, "MITIGATION, MAX HITS & THRESHOLDS", def_rows, tips);

    // 4. Resists & Sustain
    let res_rows = [
        (
            Cow::Borrowed("Fire Resist"),
            format!("{:.0}%", d.old_fire_res),
            format!("{:.0}% (+{:.0})", d.new_fire_res, d.new_fire_overcap),
            fmt_diff(d.fire_res, "%", None),
            diff_cls(d.fire_res, 0.5),
        ),
        (
            Cow::Borrowed("Cold Resist"),
            format!("{:.0}%", d.old_cold_res),
            format!("{:.0}% (+{:.0})", d.new_cold_res, d.new_cold_overcap),
            fmt_diff(d.cold_res, "%", None),
            diff_cls(d.cold_res, 0.5),
        ),
        (
            Cow::Borrowed("Lightning Resist"),
            format!("{:.0}%", d.old_light_res),
            format!("{:.0}% (+{:.0})", d.new_light_res, d.new_light_overcap),
            fmt_diff(d.light_res, "%", None),
            diff_cls(d.light_res, 0.5),
        ),
        (
            Cow::Borrowed("Chaos Resist"),
            format!("{:.0}%", d.old_chaos_res),
            format!("{:.0}% (+{:.0})", d.new_chaos_res, d.new_chaos_overcap),
            fmt_diff(d.chaos_res, "%", None),
            diff_cls(d.chaos_res, 0.5),
        ),
        (
            Cow::Borrowed("Life Regen / Leech"),
            format!("{:.1} / {:.1}", d.old_life_regen, d.old_life_leech),
            format!("{:.1} / {:.1}", d.new_life_regen, d.new_life_leech),
            fmt_signed(
                (d.new_life_regen - d.old_life_regen) + (d.new_life_leech - d.old_life_leech),
                1,
                0.05,
                "/s",
            ),
            diff_cls(
                (d.new_life_regen - d.old_life_regen) + (d.new_life_leech - d.old_life_leech),
                0.2,
            ),
        ),
        (
            Cow::Borrowed("Life On Hit / Recoup"),
            format!("{:.1} / {:.0}%", d.old_life_on_hit, d.old_life_recoup),
            format!("{:.1} / {:.0}%", d.new_life_on_hit, d.new_life_recoup),
            fmt_signed(d.new_life_on_hit - d.old_life_on_hit, 1, 0.05, ""),
            diff_cls(d.new_life_on_hit - d.old_life_on_hit, 0.2),
        ),
        (
            Cow::Borrowed("Mana Regen / Leech"),
            format!("{:.1} / {:.1}", d.old_mana_regen, d.old_mana_leech),
            format!("{:.1} / {:.1}", d.new_mana_regen, d.new_mana_leech),
            fmt_signed(
                (d.new_mana_regen - d.old_mana_regen) + (d.new_mana_leech - d.old_mana_leech),
                1,
                0.05,
                "/s",
            ),
            diff_cls(
                (d.new_mana_regen - d.old_mana_regen) + (d.new_mana_leech - d.old_mana_leech),
                0.2,
            ),
        ),
    ];
    add_pob_section(&inner, "RESISTANCES (OVERCAP) & RECOVERY", res_rows, tips);

    // 5. Attributes & Utility
    let util_rows = [
        (
            Cow::Borrowed("Strength (Req)"),
            format!("{:.0}", d.old_str),
            format!("{:.0} ({:.0})", d.new_str, d.build_req_str),
            fmt_diff(d.str_delta, "", None),
            if d.build_req_str > 0.0 && d.new_str < d.build_req_str {
                "diff-neg"
            } else {
                diff_cls(d.str_delta, 0.5)
            },
        ),
        (
            Cow::Borrowed("Dexterity (Req)"),
            format!("{:.0}", d.old_dex),
            format!("{:.0} ({:.0})", d.new_dex, d.build_req_dex),
            fmt_diff(d.dex_delta, "", None),
            if d.build_req_dex > 0.0 && d.new_dex < d.build_req_dex {
                "diff-neg"
            } else {
                diff_cls(d.dex_delta, 0.5)
            },
        ),
        (
            Cow::Borrowed("Intelligence (Req)"),
            format!("{:.0}", d.old_int),
            format!("{:.0} ({:.0})", d.new_int, d.build_req_int),
            fmt_diff(d.int_delta, "", None),
            if d.build_req_int > 0.0 && d.new_int < d.build_req_int {
                "diff-neg"
            } else {
                diff_cls(d.int_delta, 0.5)
            },
        ),
        (
            Cow::Borrowed("Move Speed"),
            fmt_signed(d.old_ms_pct, 0, 0.5, "%"),
            fmt_signed(d.new_ms_pct, 0, 0.5, "%"),
            fmt_diff(d.move_speed_pct, "%", None),
            diff_cls(d.move_speed_pct, 0.5),
        ),
        (
            Cow::Borrowed("Light Radius"),
            format!("{:.0}%", d.old_light_radius_pct),
            format!("{:.0}%", d.new_light_radius_pct),
            fmt_diff(d.light_radius_pct, "%", None),
            diff_cls(d.light_radius_pct, 0.5),
        ),
        (
            Cow::Borrowed("Item Rarity"),
            format!("{:.0}%", d.old_rarity_pct),
            format!("{:.0}%", d.new_rarity_pct),
            fmt_diff(d.new_rarity_pct - d.old_rarity_pct, "%", None),
            diff_cls(d.new_rarity_pct - d.old_rarity_pct, 0.5),
        ),
        (
            Cow::Borrowed("Presence Radius"),
            format!("{:.1}m", d.old_presence_m),
            format!("{:.1}m", d.new_presence_m),
            fmt_signed(d.new_presence_m - d.old_presence_m, 1, 0.05, "m"),
            diff_cls(d.new_presence_m - d.old_presence_m, 0.1),
        ),
    ];
    add_pob_section(&inner, "ATTRIBUTES & UTILITY", util_rows, tips);
    wrap_scroll_scaled(body, &inner, scroll_max_h);
}

fn append_optimization_tip_group(
    inner: &GtkBox,
    title: &str,
    tips_list: &[OptimizationTip],
    tips: &TooltipManager,
) {
    if tips_list.is_empty() {
        return;
    }
    inner.append(&section_header_with_tip(title, tips));
    let mut ordered: Vec<&OptimizationTip> = tips_list.iter().collect();
    ordered.sort_by_key(|t| match t.severity.as_str() {
        "high" => 0,
        "medium" => 1,
        _ => 2,
    });
    let tbox = GtkBox::new(Orientation::Vertical, 3);
    tbox.add_css_class("table-box");
    for tip in ordered.into_iter().take(4) {
        let row = GtkBox::new(Orientation::Vertical, 1);
        row.add_css_class("opt-tip-row");
        let (glyph, cls) = match tip.severity.as_str() {
            "high" => ("⚠", "opt-tip-high"),
            "medium" => ("◆", "opt-tip-med"),
            _ => ("•", "opt-tip-note"),
        };
        row.add_css_class(cls);

        let tl = Label::new(Some(&format!("{glyph} {}", tip.title)));
        tl.add_css_class("opt-tip-title");
        tl.add_css_class(cls);
        tl.set_xalign(0.0);
        tl.set_wrap(true);
        tl.set_max_width_chars(50);
        row.append(&tl);

        if !tip.detail.trim().is_empty() {
            let dl = Label::new(Some(&tip.detail));
            dl.add_css_class("node-stat");
            dl.set_xalign(0.0);
            dl.set_wrap(true);
            dl.set_max_width_chars(54);
            row.append(&dl);
        }
        let tip_owned = tip.clone();
        tips.attach_dynamic(&row, move || Some(explain_opt_tip(&tip_owned)));
        tbox.append(&row);
    }
    inner.append(&tbox);
}

fn build_archetype_section(
    inner: &GtkBox,
    rep: &BuildArchetypeReport,
    tips: &TooltipManager,
) -> bool {
    let Some(primary) = &rep.primary else {
        return false;
    };

    inner.append(&section_header_with_tip("DETECTED ARCHETYPE & COMBOS", tips));

    // 1. Detected Archetype Banner
    let banner = GtkBox::new(Orientation::Vertical, 2);
    banner.add_css_class("arch-banner");

    let top_row = GtkBox::new(Orientation::Horizontal, 6);
    let title_lbl = Label::new(Some(&primary.name));
    title_lbl.add_css_class("arch-title");
    title_lbl.set_xalign(0.0);
    title_lbl.set_hexpand(true);
    title_lbl.set_wrap(true);
    title_lbl.set_max_width_chars(26);
    top_row.append(&title_lbl);

    let conf_lbl = Label::new(Some(&format!(
        "{:.0}% · {:.1}% meta",
        primary.confidence, primary.meta_share_pct
    )));
    conf_lbl.add_css_class("arch-conf");
    conf_lbl.set_valign(Align::Start);
    top_row.append(&conf_lbl);
    banner.append(&top_row);

    let mut sub_parts = vec![primary.ascendancy.clone()];
    if !rep.detected_defense_layers.is_empty() {
        let defs: Vec<String> = rep
            .detected_defense_layers
            .iter()
            .map(|d| d.to_ascii_uppercase())
            .collect();
        sub_parts.push(format!("Defenses: {}", defs.join(", ")));
    }
    let sub_lbl = Label::new(Some(&sub_parts.join(" · ")));
    sub_lbl.add_css_class("subtitle");
    sub_lbl.set_xalign(0.0);
    sub_lbl.set_wrap(true);
    sub_lbl.set_max_width_chars(60);
    banner.append(&sub_lbl);

    tips.attach(&banner, explain_archetype_banner(rep));
    inner.append(&banner);

    // 2. Skill Combo Matrix
    if !rep.combos.is_empty() {
        inner.append(&section_header_with_tip("SKILL COMBO MATRIX", tips));
        let cbox = GtkBox::new(Orientation::Vertical, 3);
        for combo in &rep.combos {
            let (st_txt, st_cls, card_cls) = match combo.state {
                ComboState::Active => ("✓ Active", "combo-st-active", "combo-active"),
                ComboState::Partial => ("⚠ Partial", "combo-st-partial", "combo-partial"),
                ComboState::Missing => ("✕ Missing", "combo-st-missing", "combo-missing"),
            };
            let card = GtkBox::new(Orientation::Vertical, 1);
            card.add_css_class("combo-card");
            card.add_css_class(card_cls);

            let crow = GtkBox::new(Orientation::Horizontal, 5);
            let role_txt = match combo.role.as_str() {
                "clear" => "CLEAR",
                "boss" => "BOSS",
                "defense" => "DEF",
                _ => "UTIL",
            };
            let rpill = Label::new(Some(role_txt));
            rpill.add_css_class("combo-role");
            rpill.set_valign(Align::Center);
            crow.append(&rpill);

            let cname = Label::new(Some(&combo.name));
            cname.add_css_class("combo-name");
            cname.set_xalign(0.0);
            cname.set_hexpand(true);
            cname.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            cname.set_max_width_chars(24);
            crow.append(&cname);

            let st_lbl = Label::new(Some(st_txt));
            st_lbl.add_css_class("combo-st");
            st_lbl.add_css_class(st_cls);
            st_lbl.set_valign(Align::Center);
            crow.append(&st_lbl);
            card.append(&crow);

            if combo.state != ComboState::Active {
                let mut missing: Vec<&str> = Vec::new();
                if combo.matched_setup.is_empty() {
                    missing.extend(combo.missing_setup.iter().map(String::as_str));
                }
                if combo.matched_payoff.is_empty() {
                    missing.extend(combo.missing_payoff.iter().map(String::as_str));
                }
                if !missing.is_empty() {
                    let ml = Label::new(Some(&format!("Missing: {}", missing.join(" + "))));
                    ml.add_css_class("combo-missing-lbl");
                    ml.set_xalign(0.0);
                    ml.set_wrap(true);
                    ml.set_max_width_chars(58);
                    card.append(&ml);
                }
            }

            if !combo.mechanics.trim().is_empty() {
                let mech = Label::new(Some(&combo.mechanics));
                mech.add_css_class("combo-mech");
                mech.set_xalign(0.0);
                mech.set_wrap(true);
                mech.set_max_width_chars(60);
                card.append(&mech);
            }
            let combo_owned = combo.clone();
            tips.attach_dynamic(&card, move || Some(explain_combo_card(&combo_owned)));
            cbox.append(&card);
        }
        inner.append(&cbox);
    }

    // 3. Weapon Set 1 vs Set 2 Audit
    if let Some(wsa) = &rep.weapon_set_audit {
        inner.append(&section_header_with_tip("WEAPON SET 1 ↔ SET 2", tips));
        let wbox = GtkBox::new(Orientation::Vertical, 2);
        wbox.add_css_class("wset-card");
        if !wsa.swap_configured {
            wbox.add_css_class("wset-warn");
        }

        let wrow = GtkBox::new(Orientation::Horizontal, 6);
        let roles_lbl = Label::new(Some(&format!(
            "Set 1 ({}) ↔ Set 2 ({})",
            format_weapon_set_role(&wsa.set1_role),
            format_weapon_set_role(&wsa.set2_role)
        )));
        roles_lbl.add_css_class("tbl-name");
        roles_lbl.set_xalign(0.0);
        roles_lbl.set_hexpand(true);
        roles_lbl.set_wrap(true);
        roles_lbl.set_max_width_chars(28);
        wrow.append(&roles_lbl);

        let wbadge = Label::new(Some(if wsa.swap_configured {
            "✓ Swap Active"
        } else {
            "⚠ Unused Set 2"
        }));
        wbadge.add_css_class(if wsa.swap_configured {
            "diff-pos"
        } else {
            "diff-warn"
        });
        wbadge.set_valign(Align::Center);
        wrow.append(&wbadge);
        wbox.append(&wrow);

        let detail_txt = wsa.tip.as_deref().unwrap_or(wsa.swap_mechanic.as_str());
        if !detail_txt.trim().is_empty() {
            let dl = Label::new(Some(detail_txt));
            dl.add_css_class("combo-mech");
            dl.set_xalign(0.0);
            dl.set_wrap(true);
            dl.set_max_width_chars(60);
            wbox.append(&dl);
        }
        tips.attach(&wbox, explain_weapon_set_audit(wsa));
        inner.append(&wbox);
    }

    // 4. Stacked Optimization Tips (AoE Clear · Single-Target Boss · Defense / Sustain)
    append_optimization_tip_group(inner, "AOE CLEAR OPTIMIZATION", &rep.aoe_clear_tips, tips);
    append_optimization_tip_group(inner, "SINGLE-TARGET BOSSING", &rep.single_target_tips, tips);
    append_optimization_tip_group(inner, "DEFENSE & SUSTAIN", &rep.defense_sustain_tips, tips);

    true
}

#[derive(Debug, Clone, Default)]
pub(crate) struct GuideUiState {
    /// `None` = auto (expanded when no guide is linked or when a fetch error is displayed).
    pub source_expanded: Option<bool>,
    pub draft_text: String,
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
    let raw_item = res.candidate_raw.clone();

    let state_snap = guide_state.borrow().clone();
    let source_expanded = guide_source_is_expanded(has_guide, &state_snap);
    let mut built_editable_entries = false;

    // 1. Compact Top Controls Bar: Preset Cycler + In-HUD Build Doctor + Collapsible Guide Source Toggle
    let ctrl_row = GtkBox::new(Orientation::Horizontal, 6);
    let preset_display = format_preset_display_name(&res.preset_name);
    let preset_btn = Button::with_label(&format_preset_pill_label(&res.preset_name));
    preset_btn.add_css_class("sell-strict-btn");
    preset_btn.set_valign(Align::Center);
    tips.attach(
        &preset_btn,
        explain_control("guide_preset", Some(preset_display)),
    );
    {
        let ui_c = ui.clone();
        let raw_c = raw_item.clone();
        preset_btn.connect_clicked(move |_| {
            ui_c.request_cycle_preset(raw_c.clone());
        });
    }
    ctrl_row.append(&preset_btn);

    let doctor_btn = Button::with_label("⤢ Build Doctor");
    doctor_btn.add_css_class("craft-expand-btn");
    doctor_btn.set_valign(Align::Center);
    tips.attach(&doctor_btn, explain_build_doctor_toggle(false));
    {
        let ui_c = ui.clone();
        doctor_btn.connect_clicked(move |_| ui_c.toggle_build_doctor_expand());
    }
    ctrl_row.append(&doctor_btn);

    let spacer = GtkBox::new(Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    ctrl_row.append(&spacer);

    let toggle_lbl = if source_expanded {
        "Guide Source ▴"
    } else if has_guide {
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
    tips.attach(&toggle_src_btn, explain_control("guide_toggle_source", None));
    {
        let gs_c = Rc::clone(&guide_state);
        let ui_c = ui.clone();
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

    // 2. Live Guide Fetch Status / Actionable Error Banner (never hides fetch failures!)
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

    // 3. Collapsible "Guide Source" Bar (URL / PoB share code / .xml / .build path + 1-click actions)
    if source_expanded {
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
        let initial_txt = if !state_snap.draft_text.is_empty() {
            state_snap.draft_text.clone()
        } else if let Some(gp) = &res.guide_progress {
            gp.source_url.clone()
        } else {
            state_snap.active_source.clone().unwrap_or_default()
        };
        if !initial_txt.is_empty() {
            src_entry.set_text(&initial_txt);
        }
        tips.attach(&src_entry, explain_control("guide_source_entry", None));

        // Grant Wayland layer-shell keyboard input on Entry focus (same proven pattern as Price tab).
        {
            let focus_ctrl = EventControllerFocus::new();
            let ui_focus = ui.clone();
            focus_ctrl.connect_enter(move |_| {
                ui_focus.ensure_keyboard_on_demand();
            });
            src_entry.add_controller(focus_ctrl);
        }
        {
            let gs_c = Rc::clone(&guide_state);
            src_entry.connect_changed(move |e| {
                gs_c.borrow_mut().draft_text = e.text().to_string();
            });
        }
        {
            let ui_c = ui.clone();
            let slots_c = slots_vec.clone();
            let raw_c = raw_item.clone();
            src_entry.connect_activate(move |e| {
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
        load_btn.set_sensitive(!state_snap.loading);
        tips.attach(&load_btn, explain_control("guide_load", None));
        {
            let entry_w = src_entry.downgrade();
            let gs_c = Rc::clone(&guide_state);
            let ui_c = ui.clone();
            let slots_c = slots_vec.clone();
            let raw_c = raw_item.clone();
            load_btn.connect_clicked(move |_| {
                let txt = entry_w
                    .upgrade()
                    .map(|e| e.text().trim().to_string())
                    .unwrap_or_else(|| gs_c.borrow().draft_text.trim().to_string());
                ui_c.request_set_guide_source(txt, slots_c.clone(), raw_c.clone());
            });
        }
        entry_row.append(&load_btn);
        sbox.append(&entry_row);

        let act_row = GtkBox::new(Orientation::Horizontal, 5);
        let paste_btn = Button::with_label("Paste & Load");
        paste_btn.add_css_class("hdr-btn");
        paste_btn.add_css_class("price-action-btn");
        paste_btn.set_sensitive(!state_snap.loading);
        tips.attach(&paste_btn, explain_control("guide_paste_load", None));
        {
            let ui_c = ui.clone();
            let slots_c = slots_vec.clone();
            let raw_c = raw_item.clone();
            paste_btn.connect_clicked(move |_| {
                ui_c.request_paste_and_load_guide(slots_c.clone(), raw_c.clone());
            });
        }
        act_row.append(&paste_btn);

        let has_any_source = has_guide
            || state_snap
                .active_source
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty());

        let refresh_btn = Button::with_label("↻ Refresh");
        refresh_btn.add_css_class("hdr-btn");
        refresh_btn.set_sensitive(has_any_source && !state_snap.loading);
        tips.attach(&refresh_btn, explain_control("guide_refresh", None));
        {
            let ui_c = ui.clone();
            let slots_c = slots_vec.clone();
            let raw_c = raw_item.clone();
            refresh_btn.connect_clicked(move |_| {
                ui_c.request_refresh_guide(slots_c.clone(), raw_c.clone());
            });
        }
        act_row.append(&refresh_btn);

        let clear_btn = Button::with_label("✕ Clear");
        clear_btn.add_css_class("hdr-btn");
        clear_btn.set_sensitive((has_any_source || state_snap.error.is_some()) && !state_snap.loading);
        tips.attach(&clear_btn, explain_control("guide_clear", None));
        {
            let ui_c = ui.clone();
            clear_btn.connect_clicked(move |_| {
                ui_c.request_clear_guide();
            });
        }
        act_row.append(&clear_btn);
        sbox.append(&act_row);

        inner.append(&sbox);
        built_editable_entries = true;
    }

    // 4. Auto-detected Build Archetype, Skill Combos & Optimization Tips
    let showed_arch = res
        .archetype_report
        .as_ref()
        .is_some_and(|rep| build_archetype_section(&inner, rep, tips));

    let Some(gp) = &res.guide_progress else {
        if !state_snap.loading && state_snap.error.is_none() {
            let hint = Label::new(Some(
                "No build guide linked yet — copy any Maxroll, pobb.in, poe.ninja link or PoB code and click Paste & Load above.",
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
    let ghdr = Label::new(Some(&format!(
        "{} ({})  ·  Passives {}/{}",
        gp.guide_title, gp.provider, gp.allocated_in_stage, gp.total_in_stage
    )));
    ghdr.set_xalign(0.0);
    ghdr.set_wrap(true);
    ghdr.set_max_width_chars(62);
    ghdr.add_css_class("subtitle");
    if let Some(t) = glossary_tooltip("build_guide") {
        tips.attach(&ghdr, t);
    }
    inner.append(&ghdr);

    if gp.stage_names.len() > 1 {
        let flow = FlowBox::new();
        flow.add_css_class("stage-flow");
        flow.set_selection_mode(SelectionMode::None);
        flow.set_homogeneous(false);
        flow.set_row_spacing(4);
        flow.set_column_spacing(5);
        flow.set_min_children_per_line(1);
        flow.set_max_children_per_line(6);

        // Auto stage pill unlocks manual pinning back to character-level auto-advance.
        let auto_lbl = if !state_snap.stage_manual && res.character.level > 0 {
            format!("Auto (Lv {})", res.character.level)
        } else {
            "Auto".to_string()
        };
        let auto_btn = Button::with_label(&auto_lbl);
        auto_btn.add_css_class("slot-tab");
        if !state_snap.stage_manual {
            auto_btn.add_css_class("active");
        }
        tips.attach(&auto_btn, explain_control("guide_stage_auto", None));
        {
            let ui_c = ui.clone();
            let slots_c = slots_vec.clone();
            let raw_c = raw_item.clone();
            auto_btn.connect_clicked(move |_| {
                ui_c.request_guide_stage(None, slots_c.clone(), raw_c.clone());
            });
        }
        flow.insert(&auto_btn, -1);

        for (i, sname) in gp.stage_names.iter().enumerate() {
            let is_active = i == gp.active_stage_index;
            let pill_txt = if is_active && !state_snap.stage_manual {
                format!("• {sname}")
            } else {
                sname.clone()
            };
            let b = Button::with_label(&pill_txt);
            b.add_css_class("slot-tab");
            if is_active {
                b.add_css_class("active");
            }
            tips.attach(
                &b,
                RichTooltip::new(
                    format!("Guide Stage: {sname}"),
                    "build",
                    "Click to pin your [[build_guide|Linked Build Guide]]'s target affixes, next passive nodes, and gem checklist to this progression stage (saved across restarts).",
                )
                .note("Click Auto to return to automatic character-level stage selection.")
                .keywords(&["build_guide"]),
            );
            let ui_c = ui.clone();
            let slots_c = slots_vec.clone();
            let raw_c = raw_item.clone();
            b.connect_clicked(move |_| {
                ui_c.request_guide_stage(Some(i), slots_c.clone(), raw_c.clone());
            });
            flow.insert(&b, -1);
        }
        inner.append(&flow);
    }

    // 6. Collapsible Guide Notes (when PoB XML or guide provides author notes)
    if !gp.notes.is_empty() {
        let nhdr = GtkBox::new(Orientation::Horizontal, 6);
        let nsh = section_header_with_tip(&format!("GUIDE NOTES ({})", gp.notes.len()), tips);
        nsh.set_hexpand(true);
        nhdr.append(&nsh);
        if gp.notes.len() > 3 {
            let expanded = state_snap.notes_expanded;
            let nbtn = Button::with_label(if expanded { "Show less ▴" } else { "Show all ▾" });
            nbtn.add_css_class("hdr-btn");
            if expanded {
                nbtn.add_css_class("active");
            }
            nbtn.set_valign(Align::Center);
            tips.attach(&nbtn, explain_control("guide_notes_toggle", None));
            {
                let gs_c = Rc::clone(&guide_state);
                let ui_c = ui.clone();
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
        let show_limit = if state_snap.notes_expanded {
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

    // 7. Current Slot Target Affixes
    if let Some(gm) = &eval.guide_match {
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

    // 8. Next Passive Nodes
    inner.append(&section_header_with_tip("NEXT PASSIVE NODES TO ALLOCATE", tips));

    let nbox = GtkBox::new(Orientation::Vertical, 4);
    nbox.add_css_class("table-box");
    if gp.next_nodes.is_empty() {
        let done = Label::new(Some("✓ All passive nodes for this stage are allocated!"));
        done.set_xalign(0.0);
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

    // 9. Skill & Support Gem Checklist
    if !gp.skill_groups.is_empty() {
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
                format!("{mark} {}  —  {sup_str}", grp.active_name)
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

    wrap_scroll_scaled(body, &inner, scroll_max_h);
    debug_assert_eq!(
        built_editable_entries,
        guide_body_has_editable_entries(has_guide, &state_snap)
    );
    built_editable_entries
}

#[derive(Clone)]
pub(crate) struct PriceDraft {
    pub(crate) filters: Vec<PriceFilterSpec>,
    pub filters_edited: bool,
    pub filters_expanded: bool,
    pub(crate) same_base: bool,
    pub(crate) instant_only: bool,
    pub(crate) match_corrupted: bool,
    pub(crate) min_roll_ratio: f64,
}

impl PriceDraft {
    pub(crate) fn from_estimate(p: &PriceEstimate) -> Self {
        let filters = if !p.active_filters.is_empty() {
            p.active_filters.clone()
        } else if let Some(custom) = &p.options.custom_filters {
            custom.clone()
        } else {
            Vec::new()
        };
        Self {
            filters,
            filters_edited: p.options.custom_filters.is_some(),
            filters_expanded: false,
            same_base: p.options.same_base,
            instant_only: p.options.instant_only,
            match_corrupted: p.options.match_corrupted,
            min_roll_ratio: if p.options.min_roll_ratio.is_finite()
                && p.options.min_roll_ratio > 0.0
            {
                p.options.min_roll_ratio
            } else {
                0.75
            },
        }
    }
}

/// Expected number of filters hydrated by [`PriceDraft::from_estimate`].
fn expected_estimate_filter_len(p: &PriceEstimate) -> usize {
    if !p.active_filters.is_empty() {
        p.active_filters.len()
    } else {
        p.options.custom_filters.as_ref().map_or(0, Vec::len)
    }
}

/// Returns `true` when an existing `PriceDraft` in `draft_store` still matches `candidate_raw`
/// and the estimate's filter list length (including `options.custom_filters` fallback).
fn should_reuse_price_draft(
    stored: Option<&(String, PriceDraft)>,
    candidate_raw: &str,
    p: &PriceEstimate,
) -> bool {
    let expected_len = expected_estimate_filter_len(p);
    stored.is_some_and(|(raw, d)| raw == candidate_raw && d.filters.len() == expected_len)
}

fn format_expand_filters_label(expanded: bool, enabled_cnt: usize, total_filters: usize) -> String {
    if expanded {
        format!("Show top 2 ▴ ({enabled_cnt}/{total_filters} active)")
    } else {
        format!("Edit all ({total_filters}) ▾")
    }
}

/// Indices of filters to show in the compact (collapsed) `SEARCH CRITERIA` preview:
/// up to 2 rows, preferring enabled filters first so the active query criteria are always shown.
fn visible_filter_indices(filters: &[PriceFilterSpec], expanded: bool) -> Vec<usize> {
    if expanded || filters.len() <= 2 {
        return (0..filters.len()).collect();
    }
    let mut picked: Vec<usize> = filters
        .iter()
        .enumerate()
        .filter(|(_, f)| f.enabled)
        .map(|(i, _)| i)
        .take(2)
        .collect();
    if picked.len() < 2 {
        for i in 0..filters.len() {
            if !picked.contains(&i) {
                picked.push(i);
                if picked.len() == 2 {
                    break;
                }
            }
        }
    }
    picked
}

fn short_confidence(conf: &str) -> &'static str {
    match conf.trim().to_ascii_uppercase().as_str() {
        "HIGH" => "HIGH",
        "MEDIUM" | "MED" => "MED",
        _ => "LOW",
    }
}

fn confidence_badge_class(conf: &str) -> &'static str {
    match conf.trim().to_ascii_uppercase().as_str() {
        "HIGH" => "conf-high",
        "MEDIUM" | "MED" => "conf-med",
        _ => "conf-low",
    }
}

fn confidence_kpi_tone(conf: &str) -> &'static str {
    match conf.trim().to_ascii_uppercase().as_str() {
        "HIGH" => "pos",
        "MEDIUM" | "MED" => "warn",
        _ => "neg",
    }
}

fn scaled_min_value(item_value: f64, ratio: f64) -> f64 {
    if !item_value.is_finite() || item_value <= 0.0 {
        return 0.0;
    }
    let raw = item_value * ratio;
    if (item_value - item_value.round()).abs() < 0.01 {
        raw.floor().max(1.0)
    } else {
        ((raw * 10.0).floor() / 10.0).max(0.1)
    }
}

fn format_filter_number(v: f64) -> String {
    if !v.is_finite() || v < 0.0 {
        return String::new();
    }
    if (v - v.round()).abs() < 0.05 {
        format!("{:.0}", v.round())
    } else {
        format!("{v:.1}")
    }
}

fn format_min_entry_value(min_value: Option<f64>) -> String {
    match min_value {
        Some(v) if v.is_finite() && v >= 0.0 => format_filter_number(v),
        _ => String::new(),
    }
}

fn format_item_roll_suffix(spec: &PriceFilterSpec) -> Option<String> {
    if !spec.item_value.is_finite() || spec.item_value <= 0.0 {
        return None;
    }
    let num = format_filter_number(spec.item_value);
    if spec.label.contains('%') {
        Some(format!("({num}%)"))
    } else {
        Some(format!("({num})"))
    }
}

fn parse_min_entry_text(text: &str) -> Result<Option<f64>, ()> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.starts_with('+') || trimmed.starts_with('-') {
        return Err(());
    }
    match trimmed.parse::<f64>() {
        Ok(v) if v.is_finite() && v >= 0.0 => Ok(Some(v)),
        _ => Err(()),
    }
}

/// Applies an editable min-value `Entry` text change into `spec`.
/// Returns `Ok(true)` when typing a valid number into a disabled row auto-enabled it,
/// `Ok(false)` on valid update/clear without changing enabled state, or `Err(())` on invalid input.
fn apply_min_entry_edit(spec: &mut PriceFilterSpec, text: &str) -> Result<bool, ()> {
    match parse_min_entry_text(text)? {
        Some(v) => {
            spec.min_value = Some(v);
            let auto_enabled = !spec.enabled;
            if auto_enabled {
                spec.enabled = true;
            }
            Ok(auto_enabled)
        }
        None => {
            spec.min_value = None;
            Ok(false)
        }
    }
}

/// Toggles filter `index` inside `draft`, marking `filters_edited = true`.
fn apply_draft_filter_toggle(draft: &mut PriceDraft, index: usize) -> Option<bool> {
    let f = draft.filters.get_mut(index)?;
    f.enabled = !f.enabled;
    draft.filters_edited = true;
    Some(f.enabled)
}

/// Applies a user `min_entry` text edit to filter `index` inside `draft`, marking
/// `filters_edited = true` only when the edit parses cleanly.
fn apply_draft_min_entry_edit(
    draft: &mut PriceDraft,
    index: usize,
    text: &str,
) -> Option<Result<bool, ()>> {
    let f = draft.filters.get_mut(index)?;
    let res = apply_min_entry_edit(f, text);
    if res.is_ok() {
        draft.filters_edited = true;
    }
    Some(res)
}

/// Recomputes each numeric filter's `min_value` proportionally from `item_value * ratio`,
/// marks `filters_edited = true`, and returns `(filter_index, formatted_entry_text)` pairs
/// for syncing visible `Entry` widgets.
fn apply_roll_ratio_to_draft(draft: &mut PriceDraft, ratio: f64) -> Vec<(usize, String)> {
    draft.min_roll_ratio = ratio;
    draft.filters_edited = true;
    let mut updates = Vec::new();
    for (fi, spec) in draft.filters.iter_mut().enumerate() {
        if spec.min_value.is_some() && spec.item_value.is_finite() && spec.item_value > 0.0 {
            let scaled = scaled_min_value(spec.item_value, ratio);
            spec.min_value = Some(scaled);
            updates.push((fi, format_min_entry_value(spec.min_value)));
        }
    }
    updates
}

fn build_reprice_options(d: &PriceDraft) -> PriceQueryOptions {
    PriceQueryOptions {
        same_base: d.same_base,
        instant_only: d.instant_only,
        match_corrupted: d.match_corrupted,
        min_roll_ratio: d.min_roll_ratio,
        custom_filters: if d.filters_edited && !d.filters.is_empty() {
            Some(d.filters.clone())
        } else {
            None
        },
    }
}

fn price_body_has_editable_entries(
    price: Option<&PriceEstimate>,
    price_only: bool,
    compact: bool,
    filter_count: usize,
) -> bool {
    let Some(p) = price else {
        return false;
    };
    if p.loading {
        return false;
    }
    let show_editor = !compact && (filter_count > 0 || !price_only);
    show_editor && filter_count > 0
}

fn trigger_reprice(
    ui: &OverlayUi,
    raw_c: &str,
    draft_store: &Rc<RefCell<Option<(String, PriceDraft)>>>,
    fallback_snap: &PriceDraft,
    persist_prefs: bool,
) {
    let options = {
        let guard = draft_store.borrow();
        let d = guard
            .as_ref()
            .filter(|(stored_raw, _)| stored_raw == raw_c)
            .map_or(fallback_snap, |(_, d)| d);
        build_reprice_options(d)
    };
    ui.request_price_item(raw_c.to_string(), options, persist_prefs);
}

fn format_filter_pill_label(f: &PriceFilterSpec) -> String {
    let mark = if f.enabled { "✓" } else { "○" };
    match f.min_value {
        Some(mv) if mv.is_finite() && mv > 0.0 => {
            format!("{mark} {} ≥ {}", f.label, format_filter_number(mv))
        }
        _ => format!("{mark} {}", f.label),
    }
}

fn price_alt_or_fallback(ex: f64, rate: f64, fallback: &str) -> String {
    let alt = format_price_alt(ex, rate);
    if alt.is_empty() {
        fallback.to_string()
    } else {
        alt
    }
}

/// Turns a `make_kpi` box into the smoky Trade-style price hero: caption on top, then
/// `[official orb artwork] value` (cached Divine / Exalted art, SVG fallback).
fn kpi_with_orb(kpi: &GtkBox, ex: f64, divine_ex_rate: f64, scale: f64) {
    kpi.add_css_class("price-plate");
    let Some(caption) = kpi.first_child() else {
        return;
    };
    let Some(value) = caption.next_sibling() else {
        return;
    };
    kpi.remove(&value);
    let row = GtkBox::new(Orientation::Horizontal, 4);
    row.add_css_class("kpi-icon-row");
    row.add_css_class("price-hero-row");
    let img = currency_orb_widget(ex, divine_ex_rate, scale_px(20, scale, 14));
    img.set_valign(Align::Center);
    row.append(&img);
    row.append(&value);
    kpi.insert_child_after(&row, Some(&caption));
}

/// Compact top KPI strip used on Price-Only Market Cards (Currency / Runes / Essences / Uniques).
pub(crate) fn build_price_kpis(
    container: &GtkBox,
    p: &PriceEstimate,
    tips: &TooltipManager,
    scale: f64,
) {
    if p.loading && !p.ok {
        let sub = if p.league.is_empty() {
            "searching market"
        } else {
            &p.league
        };
        let b = make_kpi("MARKET", "Pricing…", sub, "", true);
        tips.attach(&b, explain_price_kpi("MARKET", p));
        container.append(&b);
        return;
    }

    if !p.ok {
        let sub = if p.source.is_empty() {
            "check trade"
        } else {
            &p.source
        };
        let b = make_kpi("VALUATION", "No match", sub, "warn", true);
        tips.attach(&b, explain_price_kpi("VALUATION", p));
        container.append(&b);
        return;
    }

    let rate = p.divine_ex_rate;
    let spread = has_price_spread(p.quick_sell_ex, p.fair_ex, p.patient_ex, rate);
    let has_stack = p.stack_size.is_some_and(|s| s > 1);

    if spread {
        let q25 = p.quick_sell_ex;
        let q75 = p.patient_ex;
        let q25_b = make_kpi(
            "QUICK-SELL",
            &format_price_ex(q25, rate),
            &price_alt_or_fallback(q25, rate, "Q25"),
            "",
            true,
        );
        tips.attach(&q25_b, explain_price_kpi("QUICK-SELL", p));
        container.append(&q25_b);

        let fair_box = make_kpi(
            "FAIR VALUE",
            &format!("~{}", format_price_ex(p.fair_ex, rate)),
            &price_alt_or_fallback(p.fair_ex, rate, "Q50"),
            "price-fair-val",
            false,
        );
        fair_box.remove_css_class("sep");
        fair_box.add_css_class("price-kpi-fair");
        kpi_with_orb(&fair_box, p.fair_ex, rate, scale);
        tips.attach(&fair_box, explain_price_kpi("FAIR VALUE", p));
        container.append(&fair_box);

        let q75_b = make_kpi(
            "PATIENT",
            &format_price_ex(q75, rate),
            &price_alt_or_fallback(q75, rate, "Q75"),
            "",
            false,
        );
        q75_b.remove_css_class("sep");
        tips.attach(&q75_b, explain_price_kpi("PATIENT", p));
        container.append(&q75_b);
    } else {
        let unit_lbl = if has_stack { "UNIT VALUE" } else { "FAIR VALUE" };
        let fair_box = make_kpi(
            unit_lbl,
            &format_price_ex(p.fair_ex, rate),
            &price_alt_or_fallback(p.fair_ex, rate, "market median"),
            "price-fair-val",
            true,
        );
        fair_box.add_css_class("price-kpi-fair");
        kpi_with_orb(&fair_box, p.fair_ex, rate, scale);
        tips.attach(&fair_box, explain_price_kpi(unit_lbl, p));
        container.append(&fair_box);

        if let Some(stack) = p.stack_size
            && stack > 1
        {
            let total_ex = p.fair_ex * stack as f64;
            let st_b = make_kpi(
                &format!("STACK ({stack}×)"),
                &format!("≈ {}", format_price_ex(total_ex, rate)),
                &price_alt_or_fallback(total_ex, rate, "stack total"),
                "pos",
                false,
            );
            tips.attach(&st_b, explain_price_kpi("STACK", p));
            container.append(&st_b);
        }
    }

    if let Some(trend) = p.trend_7d_pct
        && trend.is_finite()
    {
        let t_tone = if trend > 1.0 {
            "pos"
        } else if trend < -1.0 {
            "neg"
        } else {
            ""
        };
        let tr_b = make_kpi(
            "7D TREND",
            &fmt_pct(trend),
            "7-day change",
            t_tone,
            false,
        );
        tips.attach(&tr_b, explain_price_kpi("7D TREND", p));
        container.append(&tr_b);
    }

    if !spread {
        let src = if p.source.is_empty() {
            "market"
        } else {
            &p.source
        };
        let (val, sub, tone) = if p.confidence_pct > 0 {
            (
                format!("{} {}%", short_confidence(&p.confidence), p.confidence_pct),
                src,
                confidence_kpi_tone(&p.confidence),
            )
        } else {
            (
                src.to_string(),
                if p.league.is_empty() {
                    "live"
                } else {
                    &p.league
                },
                "",
            )
        };
        let src_b = make_kpi("SOURCE", &val, sub, tone, false);
        tips.attach(&src_b, explain_price_kpi("SOURCE", p));
        container.append(&src_b);
        // Strip `.sep` from the column immediately following `.price-kpi-fair` to prevent double seams
        if let Some(first_child) = container.first_child()
            && first_child.has_css_class("price-kpi-fair")
            && let Some(next_col) = first_child.next_sibling()
        {
            next_col.remove_css_class("sep");
        }
    } else if !p.trend_7d_pct.is_some_and(f64::is_finite) {
        if let Some(stack) = p.stack_size
            && stack > 1
        {
            let total_ex = p.fair_ex * stack as f64;
            let st_b = make_kpi(
                &format!("STACK ({stack}×)"),
                &format!("≈ {}", format_price_ex(total_ex, rate)),
                &price_alt_or_fallback(total_ex, rate, "stack total"),
                "pos",
                false,
            );
            tips.attach(&st_b, explain_price_kpi("STACK", p));
            container.append(&st_b);
        } else if p.confidence_pct > 0 {
            let src = if p.source.is_empty() {
                "trade"
            } else {
                &p.source
            };
            let cf_b = make_kpi(
                "CONFIDENCE",
                &format!("{} {}%", short_confidence(&p.confidence), p.confidence_pct),
                src,
                confidence_kpi_tone(&p.confidence),
                false,
            );
            tips.attach(&cf_b, explain_price_kpi("CONFIDENCE", p));
            container.append(&cf_b);
        }
    }
}

fn build_comps_section(
    container: &GtkBox,
    comps: &[ComparableListing],
    rate: f64,
    tips: &TooltipManager,
    scale: f64,
) {
    let accepted: Vec<&ComparableListing> =
        comps.iter().filter(|c| c.rejected_reason.is_none()).collect();
    let rejected: Vec<&ComparableListing> =
        comps.iter().filter(|c| c.rejected_reason.is_some()).collect();

    let rej_cap = rejected.len().min(2);
    let acc_cap = (8 - rej_cap).min(accepted.len());
    let extra_rej = (8 - acc_cap).min(rejected.len());

    let shown: Vec<&ComparableListing> = accepted
        .into_iter()
        .take(acc_cap)
        .chain(rejected.into_iter().take(extra_rej))
        .collect();

    if shown.is_empty() {
        return;
    }

    container.append(&section_header_with_tip("TOP COMPARABLE LISTINGS", tips));
    let list_box = GtkBox::new(Orientation::Vertical, 3);

    for comp in shown {
        let is_rejected = comp.rejected_reason.is_some();
        let row = GtkBox::new(Orientation::Vertical, 1);
        row.add_css_class("comp-row");
        if is_rejected {
            row.add_css_class("comp-rejected");
        } else if comp.is_instant {
            row.add_css_class("comp-instant");
        }

        let top = GtkBox::new(Orientation::Horizontal, 6);

        let price_txt = if comp.price_display.trim().is_empty() {
            format_price_ex(comp.price_ex, rate)
        } else {
            comp.price_display.clone()
        };
        let price_lbl = Label::new(Some(&price_txt));
        price_lbl.add_css_class("comp-price");
        price_lbl.set_xalign(0.0);
        top.append(&price_lbl);

        let sim_lbl = Label::new(Some(&format!("Sim {}%", comp.similarity_pct)));
        sim_lbl.add_css_class("comp-sim");
        if !is_rejected && comp.similarity_pct >= 80 {
            sim_lbl.add_css_class("diff-pos");
        }
        top.append(&sim_lbl);

        let (badge_icon, badge_txt, badge_cls) = if comp.is_instant {
            (Some(ICON_MERCHANT), "Instant", "comp-instant")
        } else if comp.is_afk {
            (None, "AFK", "comp-afk")
        } else {
            (None, "● Online", "comp-online")
        };
        if let Some(icon) = badge_icon {
            let ic = icon_widget(icon, scale_px(12, scale, 10));
            ic.set_valign(Align::Center);
            top.append(&ic);
        }
        let badge_lbl = Label::new(Some(badge_txt));
        badge_lbl.add_css_class("comp-badge");
        badge_lbl.add_css_class(badge_cls);
        top.append(&badge_lbl);

        let age_txt = if comp.age_label.trim().is_empty() {
            format_age_hours(comp.age_hours)
        } else {
            comp.age_label.clone()
        };
        let age_lbl = Label::new(Some(&age_txt));
        age_lbl.add_css_class("comp-age");
        age_lbl.set_hexpand(true);
        age_lbl.set_xalign(1.0);
        top.append(&age_lbl);

        row.append(&top);

        let stat_line = match (comp.base_type.trim(), comp.summary.trim()) {
            ("", "") => None,
            (base, "") => Some(base.to_string()),
            ("", sum) => Some(sum.to_string()),
            (base, sum) => Some(format!("{base} · {sum}")),
        };
        if let Some(txt) = stat_line {
            let sl = Label::new(Some(&txt));
            sl.add_css_class("comp-summary");
            sl.set_xalign(0.0);
            sl.set_wrap(true);
            sl.set_max_width_chars(62);
            row.append(&sl);
        }

        if let Some(reason) = comp
            .rejected_reason
            .as_deref()
            .map(str::trim)
            .filter(|r| !r.is_empty())
        {
            let rl = Label::new(Some(&format!("✕ Filtered: {reason}")));
            rl.add_css_class("comp-reject-reason");
            rl.set_xalign(0.0);
            rl.set_wrap(true);
            rl.set_max_width_chars(62);
            row.append(&rl);
        }

        let comp_owned = comp.clone();
        tips.attach_dynamic(&row, move || Some(explain_comp_listing(&comp_owned, rate)));
        list_box.append(&row);
    }

    container.append(&list_box);
}

/// Maximum session items retained in the Batch Dump-Tab Triage Queue.
pub(crate) const DUMP_QUEUE_CAP: usize = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum DumpQueueSort {
    #[default]
    SafePrice,
    Upgrade,
    CraftBase,
}

/// Session-scoped priced/compared item logged automatically for Ange Dump-Tab triage.
#[derive(Debug, Clone)]
pub(crate) struct DumpQueueEntry {
    pub candidate_raw: String,
    pub item_name: String,
    pub base_name: String,
    pub slot: String,
    pub verdict_badge: String,
    pub safe_floor_ex: f64,
    pub fair_ex: f64,
    pub divine_ex_rate: f64,
    pub is_sleeper: bool,
    pub sleeper_tag: Option<String>,
    pub craft_base_badge: Option<String>,
    pub upgrade_score: f64,
}

impl DumpQueueEntry {
    pub(crate) fn effective_safe_ex(&self) -> f64 {
        if self.safe_floor_ex.is_finite() && self.safe_floor_ex > 0.0 {
            self.safe_floor_ex
        } else if self.fair_ex.is_finite() && self.fair_ex > 0.0 {
            self.fair_ex
        } else {
            0.0
        }
    }

    pub(crate) fn is_divine_plus(&self) -> bool {
        let div = if self.divine_ex_rate.is_finite() && self.divine_ex_rate > 1.0 {
            self.divine_ex_rate
        } else {
            100.0
        };
        self.effective_safe_ex() >= div
    }
}

/// Session-scoped Batch Dump-Tab Triage Queue (deduplicated by `candidate_raw`, capped at 40).
#[derive(Debug, Default)]
pub(crate) struct PriceQueueUiState {
    pub expanded: bool,
    pub sort: DumpQueueSort,
    pub entries: Vec<DumpQueueEntry>,
}

impl PriceQueueUiState {
    pub(crate) fn collapse(&mut self) -> bool {
        if self.expanded {
            self.expanded = false;
            true
        } else {
            false
        }
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
    }

    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    /// Logs or refreshes an item from a `ComparisonResult` (`show_result`).
    pub(crate) fn upsert_from_result(&mut self, res: &ComparisonResult) {
        if res.candidate_raw.trim().is_empty() || res.waystone.is_some() {
            return;
        }
        let has_usable_price = res
            .price
            .as_ref()
            .is_some_and(|p| p.loading || (p.ok && (p.fair_ex > 0.0 || p.ange_safety.is_some())));
        let has_gear_eval = res.ok && !res.slots.is_empty();
        if !has_gear_eval && !has_usable_price {
            return;
        }

        let item_name = if !res.item_header.name.trim().is_empty() {
            res.item_header.name.trim().to_string()
        } else if !res.item_meta.item_name.trim().is_empty() {
            res.item_meta.item_name.trim().to_string()
        } else if let Some(p) = &res.price
            && !p.item_name.trim().is_empty()
        {
            p.item_name.trim().to_string()
        } else {
            "Item".to_string()
        };

        let base_name = if !res.item_header.base.trim().is_empty() {
            res.item_header.base.trim().to_string()
        } else if !res.item_meta.base_name.trim().is_empty() {
            res.item_meta.base_name.trim().to_string()
        } else {
            res.price
                .as_ref()
                .map(|p| p.base_name.trim().to_string())
                .unwrap_or_default()
        };

        let best_eval = res
            .slots
            .get(res.best_slot_index.min(res.slots.len().saturating_sub(1)));

        let slot = best_eval
            .map(|e| e.slot.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| res.item_header.item_class.trim().to_string());

        let verdict_badge = if let Some(ev) = best_eval {
            if let Some(tr) = &ev.tier_report
                && !tr.label.trim().is_empty()
            {
                tr.label.trim().to_string()
            } else if !ev.badge.trim().is_empty() {
                ev.badge.trim().to_string()
            } else {
                ev.verdict.trim().to_string()
            }
        } else if res.price_only {
            "MARKET".to_string()
        } else {
            String::new()
        };

        let upgrade_score = best_eval
            .map(|ev| {
                ev.tier_report
                    .as_ref()
                    .map(|t| t.net_score)
                    .filter(|v| v.is_finite())
                    .unwrap_or(if ev.score.is_finite() {
                        ev.score
                    } else {
                        f64::NEG_INFINITY
                    })
            })
            .unwrap_or(f64::NEG_INFINITY);

        let craft_base_badge = res
            .base_craft_hint
            .as_ref()
            .filter(|h| h.worth_crafting)
            .map(|h| {
                let b = h.badge.trim();
                if b.is_empty() {
                    format!("iLv {} BASE", h.ilvl)
                } else {
                    b.to_string()
                }
            });

        let (safe_floor_ex, fair_ex, divine_ex_rate, is_sleeper, sleeper_tag) =
            extract_price_fields(res.price.as_ref());

        let entry = DumpQueueEntry {
            candidate_raw: res.candidate_raw.clone(),
            item_name,
            base_name,
            slot,
            verdict_badge,
            safe_floor_ex,
            fair_ex,
            divine_ex_rate,
            is_sleeper,
            sleeper_tag,
            craft_base_badge,
            upgrade_score,
        };

        if let Some(pos) = self
            .entries
            .iter()
            .position(|e| e.candidate_raw == res.candidate_raw)
        {
            let prev = self.entries.remove(pos);
            let mut merged = entry;
            // Preserve previously known live valuation if the new show arrived with a loading placeholder.
            if merged.effective_safe_ex() <= 0.0 && prev.effective_safe_ex() > 0.0 {
                merged.safe_floor_ex = prev.safe_floor_ex;
                merged.fair_ex = prev.fair_ex;
                merged.divine_ex_rate = prev.divine_ex_rate;
                merged.is_sleeper = merged.is_sleeper || prev.is_sleeper;
                if merged.sleeper_tag.is_none() {
                    merged.sleeper_tag = prev.sleeper_tag;
                }
            }
            self.entries.push(merged);
        } else {
            self.entries.push(entry);
            while self.entries.len() > DUMP_QUEUE_CAP {
                self.entries.remove(0);
            }
        }
    }

    /// Updates a queued entry's valuation in-place when async `PriceUpdate` finishes,
    /// or upserts a minimal market entry when a non-loading valid valuation arrives for an item
    /// that was not yet queued.
    pub(crate) fn update_price(&mut self, candidate_raw: &str, est: &PriceEstimate) -> bool {
        if candidate_raw.trim().is_empty() || !est.ok {
            return false;
        }
        let (safe_floor_ex, fair_ex, divine_ex_rate, is_sleeper, sleeper_tag) =
            extract_price_fields(Some(est));
        if let Some(entry) = self
            .entries
            .iter_mut()
            .find(|e| e.candidate_raw == candidate_raw)
        {
            if est.loading && entry.effective_safe_ex() > 0.0 {
                return false;
            }
            entry.safe_floor_ex = safe_floor_ex;
            entry.fair_ex = fair_ex;
            entry.divine_ex_rate = divine_ex_rate;
            entry.is_sleeper = is_sleeper;
            entry.sleeper_tag = sleeper_tag;
            return true;
        }
        if est.loading || (safe_floor_ex <= 0.0 && fair_ex <= 0.0) {
            return false;
        }
        let item_name = if !est.item_name.trim().is_empty() {
            est.item_name.trim().to_string()
        } else if !est.base_name.trim().is_empty() {
            est.base_name.trim().to_string()
        } else {
            "Item".to_string()
        };
        let base_name = est.base_name.trim().to_string();
        self.entries.push(DumpQueueEntry {
            candidate_raw: candidate_raw.to_string(),
            item_name,
            base_name,
            slot: String::new(),
            verdict_badge: "MARKET".to_string(),
            safe_floor_ex,
            fair_ex,
            divine_ex_rate,
            is_sleeper,
            sleeper_tag,
            craft_base_badge: None,
            upgrade_score: f64::NEG_INFINITY,
        });
        while self.entries.len() > DUMP_QUEUE_CAP {
            self.entries.remove(0);
        }
        true
    }

    /// Returns queue entries sorted according to `self.sort`.
    pub(crate) fn sorted_entries(&self) -> Vec<&DumpQueueEntry> {
        let mut out: Vec<&DumpQueueEntry> = self.entries.iter().collect();
        match self.sort {
            DumpQueueSort::SafePrice => {
                out.sort_by(|a, b| {
                    b.effective_safe_ex()
                        .total_cmp(&a.effective_safe_ex())
                        .then_with(|| b.is_sleeper.cmp(&a.is_sleeper))
                        .then_with(|| b.fair_ex.total_cmp(&a.fair_ex))
                        .then_with(|| a.item_name.cmp(&b.item_name))
                });
            }
            DumpQueueSort::Upgrade => {
                out.sort_by(|a, b| {
                    b.upgrade_score
                        .is_finite()
                        .cmp(&a.upgrade_score.is_finite())
                        .then_with(|| b.upgrade_score.total_cmp(&a.upgrade_score))
                        .then_with(|| b.effective_safe_ex().total_cmp(&a.effective_safe_ex()))
                        .then_with(|| a.item_name.cmp(&b.item_name))
                });
            }
            DumpQueueSort::CraftBase => {
                out.sort_by(|a, b| {
                    b.craft_base_badge
                        .is_some()
                        .cmp(&a.craft_base_badge.is_some())
                        .then_with(|| b.is_sleeper.cmp(&a.is_sleeper))
                        .then_with(|| b.effective_safe_ex().total_cmp(&a.effective_safe_ex()))
                        .then_with(|| a.item_name.cmp(&b.item_name))
                });
            }
        }
        out
    }
}

fn extract_price_fields(price: Option<&PriceEstimate>) -> (f64, f64, f64, bool, Option<String>) {
    let Some(p) = price.filter(|p| p.ok) else {
        return (0.0, 0.0, 100.0, false, None);
    };
    let div_rate = if p.divine_ex_rate.is_finite() && p.divine_ex_rate > 1.0 {
        p.divine_ex_rate
    } else {
        100.0
    };
    let fair_ex = if p.fair_ex.is_finite() && p.fair_ex > 0.0 {
        p.fair_ex
    } else {
        0.0
    };
    let (safe_floor_ex, is_sleeper, sleeper_tag) = if let Some(ange) = &p.ange_safety {
        let floor = if ange.safe_floor_ex.is_finite() && ange.safe_floor_ex > 0.0 {
            ange.safe_floor_ex
        } else if p.quick_sell_ex.is_finite() && p.quick_sell_ex > 0.0 {
            p.quick_sell_ex
        } else {
            fair_ex
        };
        let tag = ange
            .sleeper_reasons
            .iter()
            .map(|s| s.trim())
            .find(|s| !s.is_empty())
            .map(str::to_string);
        (floor, ange.is_meta_sleeper, tag)
    } else {
        let floor = if p.quick_sell_ex.is_finite() && p.quick_sell_ex > 0.0 {
            p.quick_sell_ex
        } else {
            fair_ex
        };
        (floor, false, None)
    };
    (safe_floor_ex, fair_ex, div_rate, is_sleeper, sleeper_tag)
}

/// Formats an Exalt price into `(clean_numeric_for_ange_paste, human_toast_label)`.
/// Always rounds UP (`ceil`) so 1-click Ange paste never undercuts `safe_floor_ex`.
/// Examples: `(140.0, 100.0)` -> `("1.4", "1.4 Div")`, `(141.0, 100.0)` -> `("1.5", "1.5 Div")`,
/// `(45.2, 100.0)` -> `("46", "46 Ex")`.
pub(crate) fn format_ange_copy_price(ex: f64, divine_ex_rate: f64) -> (String, String) {
    if !ex.is_finite() || ex <= 0.0 {
        return ("0".to_string(), "0 Ex".to_string());
    }
    let div = if divine_ex_rate.is_finite() && divine_ex_rate > 1.0 {
        divine_ex_rate
    } else {
        100.0
    };
    if ex >= div {
        let divs = ex / div;
        let num = if divs >= 100.0 {
            format!("{:.0}", (divs - 1e-9).ceil())
        } else {
            let tenths = (divs * 10.0 - 1e-9).ceil() / 10.0;
            if (tenths - tenths.round()).abs() < 1e-6 {
                format!("{:.0}", tenths.round())
            } else {
                format!("{tenths:.1}")
            }
        };
        let disp = format!("{num} Div");
        (num, disp)
    } else {
        let num = if ex < 1.0 {
            let hundredths = (ex * 100.0 - 1e-9).ceil() / 100.0;
            if hundredths >= 1.0 {
                "1".to_string()
            } else {
                let s = format!("{hundredths:.2}");
                s.trim_end_matches('0').trim_end_matches('.').to_string()
            }
        } else if ex < 10.0 {
            let tenths = (ex * 10.0 - 1e-9).ceil() / 10.0;
            if (tenths - tenths.round()).abs() < 1e-6 {
                format!("{:.0}", tenths.round())
            } else {
                format!("{tenths:.1}")
            }
        } else {
            format!("{:.0}", (ex - 1e-9).ceil())
        };
        let disp = format!("{num} Ex");
        (num, disp)
    }
}

/// Selects the cheapest actionable recovery fix (preferring `solves_all` fixes first when tied/valid).
pub(crate) fn cheapest_breakage_fix(fixes: &[AutoFixOption]) -> Option<&AutoFixOption> {
    fixes
        .iter()
        .filter(|f| !f.label.trim().is_empty())
        .min_by(|a, b| {
            let ca = if a.estimated_ex.is_finite() && a.estimated_ex >= 0.0 {
                a.estimated_ex
            } else {
                f64::INFINITY
            };
            let cb = if b.estimated_ex.is_finite() && b.estimated_ex >= 0.0 {
                b.estimated_ex
            } else {
                f64::INFINITY
            };
            b.solves_all
                .cmp(&a.solves_all)
                .then_with(|| ca.total_cmp(&cb))
        })
}

fn format_breakage_header_text(brk: &BuildBreakageReport) -> String {
    let issues_txt = brk
        .issues
        .iter()
        .map(|i| i.label.trim())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    let summary_txt = if !issues_txt.is_empty() {
        issues_txt
    } else {
        brk.summary.trim().to_string()
    };
    let icon = if brk.has_hard_break { "✕" } else { "!" };
    format!("{icon} BREAKS: {summary_txt}")
}

fn format_breakage_fix_text(fix: &AutoFixOption, div_rate: f64) -> String {
    let lbl = fix.label.trim();
    if !fix.estimated_ex.is_finite() || fix.estimated_ex <= 0.05 {
        let low = lbl.to_ascii_lowercase();
        if low.contains("gold only") || low.contains("0 ex") || low.contains("(free)") {
            format!("↳ Fix: {lbl}")
        } else {
            format!("↳ Fix: {lbl} (Free)")
        }
    } else {
        format!("↳ Fix: {lbl} (~{})", format_price_ex(fix.estimated_ex, div_rate))
    }
}

fn build_breakage_strip(
    body: &GtkBox,
    brk: &BuildBreakageReport,
    div_rate: f64,
    tips: &TooltipManager,
) {
    let strip = GtkBox::new(Orientation::Vertical, 1);
    strip.add_css_class("breakage-strip");
    strip.add_css_class(if brk.has_hard_break { "hard" } else { "soft" });

    let head = Label::new(Some(&format_breakage_header_text(brk)));
    head.set_xalign(0.0);
    head.set_wrap(true);
    head.set_max_width_chars(54);
    head.add_css_class("blocker");
    if brk.has_hard_break {
        head.add_css_class("hard");
    }
    strip.append(&head);

    if let Some(fix) = cheapest_breakage_fix(&brk.fixes) {
        let fl = Label::new(Some(&format_breakage_fix_text(fix, div_rate)));
        fl.set_xalign(0.0);
        fl.set_wrap(true);
        fl.set_max_width_chars(54);
        fl.add_css_class("breakage-fix-note");
        strip.append(&fl);
    }

    let brk_owned = brk.clone();
    tips.attach_dynamic(&strip, move || Some(explain_build_breakage(&brk_owned)));
    body.append(&strip);
}

fn build_ange_safety_strip(
    container: &GtkBox,
    ange: &AngeSafetyInfo,
    div_rate: f64,
    tips: &TooltipManager,
) {
    let strip = GtkBox::new(Orientation::Vertical, 2);
    strip.add_css_class("ange-strip");
    if ange.is_meta_sleeper {
        strip.add_css_class("sleeper");
    }

    let floor_ex = if ange.safe_floor_ex.is_finite() && ange.safe_floor_ex > 0.0 {
        ange.safe_floor_ex
    } else {
        0.0
    };
    let patient_ex = if ange.patient_list_ex.is_finite() && ange.patient_list_ex > 0.0 {
        ange.patient_list_ex.max(floor_ex)
    } else {
        floor_ex
    };

    let top = GtkBox::new(Orientation::Horizontal, 6);
    let main_txt = format!(
        "Safe Ange: {} · Patient: {}",
        format_price_ex(floor_ex, div_rate),
        format_price_ex(patient_ex, div_rate),
    );
    let main_l = Label::new(Some(&main_txt));
    main_l.set_xalign(0.0);
    main_l.set_hexpand(true);
    main_l.set_wrap(true);
    main_l.set_max_width_chars(38);
    main_l.add_css_class("tbl-new");
    top.append(&main_l);

    if ange.is_meta_sleeper {
        let reason = ange
            .sleeper_reasons
            .iter()
            .map(|s| s.trim())
            .find(|s| !s.is_empty());
        let badge_txt = match reason {
            Some(r) => format!("★ SLEEPER: {r}"),
            None => "★ SLEEPER".to_string(),
        };
        let badge = Label::new(Some(&badge_txt));
        badge.add_css_class("ange-badge");
        badge.add_css_class("sleeper");
        badge.set_ellipsize(EllipsizeMode::End);
        badge.set_max_width_chars(28);
        badge.set_valign(Align::Center);
        top.append(&badge);
    }
    strip.append(&top);

    if let Some(callout) = ange
        .fixer_callout
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let cl = Label::new(Some(&format!("↳ {callout}")));
        cl.set_xalign(0.0);
        cl.set_wrap(true);
        cl.set_max_width_chars(62);
        cl.add_css_class("diff-warn");
        strip.append(&cl);
    }

    let ange_owned = ange.clone();
    tips.attach_dynamic(&strip, move || {
        Some(explain_ange_safety(&ange_owned, div_rate))
    });
    container.append(&strip);
}

/// Renders the expanded In-Place Batch Dump-Tab Triage Queue inside `Price` (`~840px`, `KeyboardMode::None`).
fn build_price_queue_view(
    body: &GtkBox,
    queue_state: Rc<RefCell<PriceQueueUiState>>,
    ui: OverlayUi,
    tips: &TooltipManager,
    scroll_max_h: i32,
) {
    let (sort_mode, count, sorted_rows): (DumpQueueSort, usize, Vec<DumpQueueEntry>) = {
        let qs = queue_state.borrow();
        (
            qs.sort,
            qs.len(),
            qs.sorted_entries().into_iter().cloned().collect(),
        )
    };

    // Top control bar: Title + Sort pills + Clear Queue + Collapse button (unified .drawer-* chrome)
    let top_bar = GtkBox::new(Orientation::Horizontal, 5);
    top_bar.add_css_class("drawer-topbar");

    let title_l = Label::new(Some(&format!("DUMP QUEUE ({count}/{DUMP_QUEUE_CAP})")));
    title_l.add_css_class("drawer-title");
    title_l.set_valign(Align::Center);
    tips.attach(&title_l, explain_dump_queue_button(count));
    top_bar.append(&title_l);

    for (mode, lbl) in [
        (DumpQueueSort::SafePrice, "Safe Price"),
        (DumpQueueSort::Upgrade, "Upgrade"),
        (DumpQueueSort::CraftBase, "Craft Base"),
    ] {
        let btn = Button::with_label(lbl);
        btn.add_css_class("drawer-subtab");
        if sort_mode == mode {
            btn.add_css_class("active");
        }
        btn.set_valign(Align::Center);
        let sort_tip = match mode {
            DumpQueueSort::SafePrice => RichTooltip::new(
                "Sort by Safe Ange Price",
                "control",
                "Orders queued items from highest [[ange_safe_floor|Safe Ange Floor]] to lowest so multi-Divine rares and [[meta_sleeper|Meta Sleepers]] stay at the top.",
            )
            .keywords(&["ange_safe_floor", "meta_sleeper"]),
            DumpQueueSort::Upgrade => RichTooltip::new(
                "Sort by PoB 2 Upgrade Score",
                "control",
                "Orders queued items by their Path of Building 2 upgrade score so equippable gear improvements rise to the top.",
            )
            .keywords(&["verdict_tiers"]),
            DumpQueueSort::CraftBase => RichTooltip::new(
                "Sort by Craftable Base Value",
                "control",
                "Puts high-[[ilvl_breakpoints|iLvl]] crafting bases and [[meta_sleeper|Meta Sleepers]] first so you do not vendor valuable bases.",
            )
            .keywords(&["ilvl_breakpoints", "meta_sleeper"]),
        };
        tips.attach(&btn, sort_tip);
        let ui_c = ui.clone();
        btn.connect_clicked(move |_| ui_c.set_price_queue_sort(mode));
        top_bar.append(&btn);
    }

    let sp = GtkBox::new(Orientation::Horizontal, 0);
    sp.set_hexpand(true);
    top_bar.append(&sp);

    let clear_btn = Button::with_label("Clear Queue");
    clear_btn.add_css_class("drawer-act-btn");
    clear_btn.set_sensitive(count > 0);
    clear_btn.set_valign(Align::Center);
    tips.attach(
        &clear_btn,
        RichTooltip::new(
            "Clear Session Dump Queue",
            "control",
            "Empties the current session triage list without affecting your item comparison history or PoB 2 build.",
        ),
    );
    {
        let ui_c = ui.clone();
        clear_btn.connect_clicked(move |_| ui_c.clear_price_queue());
    }
    top_bar.append(&clear_btn);

    let collapse_btn = Button::with_label("⤡ Compact Price");
    collapse_btn.add_css_class("drawer-collapse-btn");
    collapse_btn.set_valign(Align::Center);
    tips.attach(
        &collapse_btn,
        RichTooltip::new(
            "Collapse Dump Queue",
            "control",
            "Returns the Price tab to compact HUD width with live Trade comps, histogram, and modifier filters.",
        )
        .keywords(&["fair_value", "ange_safe_floor"]),
    );
    {
        let ui_c = ui.clone();
        collapse_btn.connect_clicked(move |_| ui_c.toggle_price_queue_expand());
    }
    top_bar.append(&collapse_btn);
    body.append(&top_bar);
    body.append(&rule());

    if sorted_rows.is_empty() {
        let empty_box = GtkBox::new(Orientation::Vertical, 2);
        empty_box.add_css_class("drawer-card");
        let el = Label::new(Some(
            "No items queued yet this session. Press Ctrl+C on rares in your dump tab to log their Safe Ange prices, Meta Sleepers, and Craft Bases here.",
        ));
        el.set_xalign(0.0);
        el.set_wrap(true);
        el.set_max_width_chars(88);
        el.add_css_class("advice-text");
        empty_box.append(&el);
        body.append(&empty_box);
        return;
    }

    // Column headers aligned with row cells via shared horizontal SizeGroups
    let sg_sig = SizeGroup::new(SizeGroupMode::Horizontal);
    let sg_price = SizeGroup::new(SizeGroupMode::Horizontal);
    let sg_copy = SizeGroup::new(SizeGroupMode::Horizontal);

    let hdr = GtkBox::new(Orientation::Horizontal, 8);
    hdr.set_margin_start(9);
    hdr.set_margin_end(5);

    let h_item = Label::new(Some("ITEM / BASE"));
    h_item.add_css_class("tbl-hdr");
    h_item.set_hexpand(true);
    h_item.set_xalign(0.0);
    hdr.append(&h_item);

    let h_sig = Label::new(Some("VERDICT / SIGNALS"));
    h_sig.add_css_class("tbl-hdr");
    h_sig.set_xalign(0.0);
    sg_sig.add_widget(&h_sig);
    hdr.append(&h_sig);

    let h_price = Label::new(Some("SAFE ANGE"));
    h_price.add_css_class("tbl-hdr");
    h_price.set_xalign(1.0);
    h_price.set_width_chars(9);
    sg_price.add_widget(&h_price);
    hdr.append(&h_price);

    let h_copy = Label::new(Some("COPY"));
    h_copy.add_css_class("tbl-hdr");
    h_copy.set_xalign(0.5);
    sg_copy.add_widget(&h_copy);
    hdr.append(&h_copy);

    body.append(&hdr);

    let rows_box = GtkBox::new(Orientation::Vertical, 3);
    for entry in sorted_rows {
        let safe_ex = entry.effective_safe_ex();
        let highlight_gold = entry.is_sleeper || entry.is_divine_plus();

        let row = GtkBox::new(Orientation::Horizontal, 8);
        row.add_css_class("drawer-row");
        row.add_css_class("queue-row");
        if highlight_gold {
            row.add_css_class("sleeper");
        }

        // 1. Item Name + Base / Slot (dedupe identical base vs item name, e.g. Dusk Ring)
        let id_col = GtkBox::new(Orientation::Vertical, 0);
        id_col.set_hexpand(true);

        let name_l = Label::new(Some(&entry.item_name));
        name_l.set_xalign(0.0);
        name_l.set_ellipsize(EllipsizeMode::End);
        name_l.set_max_width_chars(30);
        name_l.add_css_class("tbl-new");
        id_col.append(&name_l);

        let base = if entry
            .base_name
            .trim()
            .eq_ignore_ascii_case(entry.item_name.trim())
        {
            ""
        } else {
            entry.base_name.trim()
        };
        let sub_txt = match (base, entry.slot.trim()) {
            ("", "") => String::new(),
            (b, "") => b.to_string(),
            ("", s) => s.to_string(),
            (b, s) if b.eq_ignore_ascii_case(s) => b.to_string(),
            (b, s) => format!("{b} · {s}"),
        };
        if !sub_txt.is_empty() {
            let sub_l = Label::new(Some(&sub_txt));
            sub_l.set_xalign(0.0);
            sub_l.set_ellipsize(EllipsizeMode::End);
            sub_l.set_max_width_chars(34);
            sub_l.add_css_class("subtitle");
            id_col.append(&sub_l);
        }
        {
            let nm = entry.item_name.clone();
            let sub_c = sub_txt;
            let vb_c = entry.verdict_badge.clone();
            tips.attach_dynamic(&id_col, move || {
                let body_txt = match (sub_c.is_empty(), vb_c.is_empty()) {
                    (true, true) => {
                        "Logged from your clipboard this session for Merchant Tab triage."
                            .to_string()
                    }
                    (true, false) => format!(
                        "Logged from your clipboard this session · Verdict: {vb_c}."
                    ),
                    (false, true) => format!("{sub_c} — logged from your clipboard this session."),
                    (false, false) => format!("{sub_c} · Verdict: {vb_c}."),
                };
                Some(
                    RichTooltip::new(nm.clone(), "pricing", body_txt)
                        .keywords(&["ange_safe_floor", "meta_sleeper"]),
                )
            });
        }
        row.append(&id_col);

        // 2. Verdict / Sleeper / Craft-Base signals (strictly capped at max 2 bordered badges)
        let sig_box = GtkBox::new(Orientation::Horizontal, 4);
        sig_box.set_halign(Align::Start);
        sig_box.set_valign(Align::Center);
        let has_signal_badge = entry.is_sleeper || entry.craft_base_badge.is_some();
        if !entry.verdict_badge.is_empty() {
            let vb = Label::new(Some(&entry.verdict_badge));
            let up = entry.verdict_badge.to_ascii_uppercase();
            if has_signal_badge {
                vb.add_css_class("queue-verdict-txt");
                if up.contains("UPGRADE") || up.contains("MASSIVE") || up.contains("MAJOR") {
                    vb.add_css_class("diff-pos");
                } else if up.contains("SIDE") || up.contains("LOOK") || up.contains("MARKET") {
                    vb.add_css_class("diff-warn");
                } else {
                    vb.add_css_class("subtitle");
                }
            } else {
                vb.add_css_class("craft-risk-tag");
                if entry.verdict_badge.starts_with('🔒') || up.contains("MASSIVE") {
                    vb.add_css_class("locked");
                } else if up.contains("UPGRADE") || up.contains("MAJOR") {
                    vb.add_css_class("safe");
                } else if up.contains("SIDE") || up.contains("LOOK") || up.contains("MARKET") {
                    vb.add_css_class("warn");
                }
            }
            vb.set_max_width_chars(18);
            sig_box.append(&vb);
        }
        if entry.is_sleeper {
            let sb = Label::new(Some("★ SLEEPER"));
            sb.add_css_class("ange-badge");
            sb.add_css_class("sleeper");
            let sleeper_tag = entry.sleeper_tag.clone();
            tips.attach_dynamic(&sb, move || {
                let detail = sleeper_tag.as_deref().unwrap_or(
                    "Cross-build high-value mod combination flagged as a [[meta_sleeper|Meta Sleeper]] — double-check pricing before listing.",
                );
                Some(
                    RichTooltip::new("Meta Sleeper Signal", "pricing", detail)
                        .badge("★ Sleeper")
                        .keywords(&["meta_sleeper", "ange_safe_floor"]),
                )
            });
            sig_box.append(&sb);
        }
        if let Some(ref cb) = entry.craft_base_badge {
            let cl = Label::new(Some(cb));
            cl.add_css_class("base-hint-badge");
            cl.add_css_class("good");
            let cb_owned = cb.clone();
            tips.attach_dynamic(&cl, move || {
                Some(
                    RichTooltip::new(
                        format!("Craft Base: {cb_owned}"),
                        "mechanic",
                        "Base meets key PoE 2 [[ilvl_breakpoints|iLvl breakpoints]] for top-tier crafting mods.",
                    )
                    .keywords(&["ilvl_breakpoints", "craft_base_caps"]),
                )
            });
            sig_box.append(&cl);
        }
        sg_sig.add_widget(&sig_box);
        row.append(&sig_box);

        // 3. Safe Ange Price
        let price_txt = if safe_ex > 0.0 {
            format_price_ex(safe_ex, entry.divine_ex_rate)
        } else {
            "—".to_string()
        };
        let price_l = Label::new(Some(&price_txt));
        price_l.set_xalign(1.0);
        price_l.set_width_chars(9);
        price_l.set_valign(Align::Center);
        price_l.add_css_class(if highlight_gold {
            "diff-pos"
        } else {
            "tbl-new"
        });
        {
            let fair_ex = entry.fair_ex;
            let div_r = entry.divine_ex_rate;
            let p_txt = price_txt;
            tips.attach_dynamic(&price_l, move || {
                Some(if safe_ex > 0.0 {
                    let fair_str = if fair_ex.is_finite() && fair_ex > 0.0 {
                        format_price_ex(fair_ex, div_r)
                    } else {
                        p_txt.clone()
                    };
                    RichTooltip::new(
                        format!("Safe Ange Floor: {p_txt}"),
                        "pricing",
                        format!(
                            "Do-not-undercut [[ange_safe_floor|Safe Ange]] floor for instant Merchant Tab listing ([[fair_value|Fair Value]]: **{fair_str}**)."
                        ),
                    )
                    .keywords(&["ange_safe_floor", "fair_value"])
                } else {
                    RichTooltip::new(
                        "Waiting on Market Price",
                        "pricing",
                        "No confirmed Exalt/Divine valuation yet for this queued item. Re-check on the compact Price tab once Trade finishes.",
                    )
                    .keywords(&["fair_value"])
                })
            });
        }
        sg_price.add_widget(&price_l);
        row.append(&price_l);

        // 4. 1-click Copy button
        let copy_btn = Button::with_label("Copy");
        copy_btn.add_css_class("copy-price-btn");
        copy_btn.set_valign(Align::Center);
        if safe_ex > 0.0 {
            let (copy_num, disp_lbl) = format_ange_copy_price(safe_ex, entry.divine_ex_rate);
            let cn_tip = copy_num.clone();
            let dl_tip = disp_lbl.clone();
            tips.attach_dynamic(&copy_btn, move || {
                Some(
                    RichTooltip::new(
                        format!("Copy {dl_tip}"),
                        "control",
                        format!(
                            "Copies **{cn_tip}** to your Wayland clipboard for instant paste into an Ange Merchant Tab buyout box."
                        ),
                    )
                    .keywords(&["ange_safe_floor", "instant_buyout"]),
                )
            });
            let ui_c = ui.clone();
            copy_btn.connect_clicked(move |_| {
                ui_c.copy_price_text(copy_num.clone(), disp_lbl.clone());
            });
        } else {
            copy_btn.set_sensitive(false);
            tips.attach_dynamic(&copy_btn, || {
                Some(
                    RichTooltip::new(
                        "Copy Unavailable",
                        "control",
                        "Waiting for a valid Safe Ange price before this listing value can be copied to your clipboard.",
                    )
                    .keywords(&["ange_safe_floor"]),
                )
            });
        }
        sg_copy.add_widget(&copy_btn);
        row.append(&copy_btn);

        rows_box.append(&row);
    }

    wrap_scroll_scaled(body, &rows_box, (scroll_max_h - 68).max(200));
}

/// Interactive `💰 Price` tab body with valuation KPIs, Anti-Snipe Ange Safe Floor, trust/anti-fixer banner,
/// distribution histogram, toggleable mod filters, Re-price / Open on Trade / Dump Queue actions, and comps.
/// Returns `true` ONLY when editable `min_entry` widgets were actually constructed.
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_price_body(
    body: &GtkBox,
    res: &ComparisonResult,
    ui: OverlayUi,
    draft_store: Rc<RefCell<Option<(String, PriceDraft)>>>,
    queue_state: Rc<RefCell<PriceQueueUiState>>,
    show_headline_kpis: bool,
    compact: bool,
    tips: &TooltipManager,
    scale: f64,
    scroll_max_h: i32,
) -> bool {
    let (queue_expanded, queue_len) = {
        let qs = queue_state.borrow();
        (qs.expanded, qs.len())
    };
    if queue_expanded {
        build_price_queue_view(body, queue_state, ui, tips, scroll_max_h);
        return false;
    }

    let icon_sm = scale_px(12, scale, 10);
    let slot_hint = res
        .slots
        .get(res.best_slot_index)
        .map(|s| s.slot.as_str())
        .or_else(|| {
            let c = res.item_header.item_class.trim();
            (!c.is_empty()).then_some(c)
        });

    let Some(p) = &res.price else {
        let box_w = GtkBox::new(Orientation::Vertical, 6);
        box_w.add_css_class("advice-box");
        let l = Label::new(Some("No market valuation loaded for this item yet."));
        l.set_xalign(0.0);
        l.set_wrap(true);
        l.add_css_class("advice-text");
        box_w.append(&l);

        let btn_row = GtkBox::new(Orientation::Horizontal, 6);
        let fetch_btn = icon_button(ICON_SYNC, icon_sm, "Check Price");
        fetch_btn.add_css_class("equip-btn");
        fetch_btn.add_css_class("price-action-btn");
        fetch_btn.add_css_class("trade-btn");
        tips.attach(&fetch_btn, explain_control("act_reprice", None));
        let raw_c = res.candidate_raw.clone();
        let ui_fetch = ui.clone();
        fetch_btn.connect_clicked(move |_| {
            ui_fetch.request_price_item(raw_c.clone(), PriceQueryOptions::default(), false);
        });
        btn_row.append(&fetch_btn);

        if queue_len > 0 {
            let q_btn = Button::with_label(&format!("⤢ Dump Queue ({queue_len})"));
            q_btn.add_css_class("craft-expand-btn");
            tips.attach(&q_btn, explain_dump_queue_button(queue_len));
            q_btn.connect_clicked(move |_| ui.toggle_price_queue_expand());
            btn_row.append(&q_btn);
        }
        box_w.append(&btn_row);
        body.append(&box_w);
        return false;
    };

    let inner = GtkBox::new(Orientation::Vertical, 4);
    let rate = p.divine_ex_rate;
    let offline_est = is_offline_estimate(p);

    // 1. Headline Valuation Strip (3 KPI cards: Quick-Sell Q25 · Fair Value Q50 · Patient Q75)
    // Shown immediately even while `p.loading == true` whenever an instant offline estimate
    // (or previous live estimate during Re-price) is available!
    if show_headline_kpis && p.ok {
        let q25 = if p.quick_sell_ex > 0.0 {
            p.quick_sell_ex
        } else {
            p.fair_ex
        };
        let q75 = if p.patient_ex > 0.0 {
            p.patient_ex
        } else {
            p.fair_ex
        };

        let (q25_hdr, q50_hdr, q75_hdr) = if offline_est {
            ("EST. QUICK-SELL", "OFFLINE EST.", "EST. PATIENT")
        } else {
            ("QUICK-SELL (Q25)", "FAIR VALUE (Q50)", "PATIENT (Q75)")
        };

        let kpi_row = GtkBox::new(Orientation::Horizontal, 0);
        kpi_row.add_css_class("price-kpi-strip");
        kpi_row.set_homogeneous(true);

        let q25_k = make_kpi(
            q25_hdr,
            &format_price_ex(q25, rate),
            &price_alt_or_fallback(q25, rate, "25th pct"),
            "",
            true,
        );
        tips.attach(&q25_k, explain_price_kpi("QUICK-SELL", p));
        kpi_row.append(&q25_k);

        let fair_kpi = make_kpi(
            q50_hdr,
            &format!("~{}", format_price_ex(p.fair_ex, rate)),
            &price_alt_or_fallback(p.fair_ex, rate, if offline_est { "local model" } else { "median" }),
            "price-fair-val",
            false,
        );
        fair_kpi.remove_css_class("sep");
        fair_kpi.add_css_class("price-kpi-fair");
        kpi_with_orb(&fair_kpi, p.fair_ex, rate, scale);
        tips.attach(&fair_kpi, explain_price_kpi("FAIR VALUE", p));
        kpi_row.append(&fair_kpi);

        let q75_k = make_kpi(
            q75_hdr,
            &format_price_ex(q75, rate),
            &price_alt_or_fallback(q75, rate, "75th pct"),
            "",
            false,
        );
        q75_k.remove_css_class("sep");
        tips.attach(&q75_k, explain_price_kpi("PATIENT", p));
        kpi_row.append(&q75_k);
        inner.append(&kpi_row);

        let has_stack = p.stack_size.is_some_and(|s| s > 1);
        let has_trend = p.trend_7d_pct.is_some_and(f64::is_finite);
        let has_rate = rate.is_finite() && rate > 0.0;
        if has_stack || has_trend || has_rate {
            let sub_row = GtkBox::new(Orientation::Horizontal, 8);
            sub_row.add_css_class("price-sub-strip");

            if let Some(stack) = p.stack_size
                && stack > 1
            {
                let total = format_price_ex(p.fair_ex * stack as f64, rate);
                let sl = Label::new(Some(&format!("{stack}× ≈ {total}")));
                sl.add_css_class("price-stack-lbl");
                tips.attach(&sl, explain_price_kpi("STACK", p));
                sub_row.append(&sl);
            }

            if let Some(trend) = p.trend_7d_pct
                && trend.is_finite()
            {
                let tl = Label::new(Some(&format!("7d {}", fmt_pct(trend))));
                tl.add_css_class(diff_cls(trend, 0.5));
                tips.attach(&tl, explain_price_kpi("7D TREND", p));
                sub_row.append(&tl);
            }

            let sp = GtkBox::new(Orientation::Horizontal, 0);
            sp.set_hexpand(true);
            sub_row.append(&sp);

            if has_rate {
                let rl = Label::new(Some(&format!("1 Div ≈ {:.0} Ex", rate.round())));
                rl.add_css_class("subtitle");
                if let Some(t) = glossary_tooltip("divine_exalt_rate") {
                    tips.attach(&rl, t);
                }
                sub_row.append(&rl);
            }

            inner.append(&sub_row);
        }
    }

    // 1b. Reforging Bench 3-to-1 Upgrade EV Strip (Liquid Emotions / Essences / Runes / Waystones)
    if let Some(ev) = p.reforge_ev.as_ref() {
        let output = if ev.output_name.trim().is_empty() {
            "Next Tier"
        } else {
            ev.output_name.trim()
        };
        let profit = if ev.profit_ex.is_finite() {
            ev.profit_ex
        } else {
            0.0
        };
        let roi = if ev.roi_pct.is_finite() {
            ev.roi_pct
        } else {
            0.0
        };

        let rbox = GtkBox::new(Orientation::Horizontal, 6);
        if ev.profitable {
            rbox.add_css_class("reforge-ev-strip");
            let badge = Label::new(Some("⚒ REFORGE 3:1"));
            badge.add_css_class("reforge-ev-badge");
            badge.set_valign(Align::Center);
            rbox.append(&badge);

            let txt = Label::new(Some(&format!(
                "→ {output}: +{profit:.1} Ex (+{roi:.0}%)"
            )));
            txt.set_xalign(0.0);
            txt.set_hexpand(true);
            txt.set_wrap(true);
            txt.set_max_width_chars(46);
            txt.add_css_class("diff-pos");
            rbox.append(&txt);
        } else {
            rbox.add_css_class("craft-strip");
            let txt = Label::new(Some(&format!(
                "Reforge 3:1 → {output}: {profit:+.1} Ex (sell as-is)"
            )));
            txt.set_xalign(0.0);
            txt.set_hexpand(true);
            txt.set_wrap(true);
            txt.set_max_width_chars(56);
            txt.add_css_class("subtitle");
            rbox.append(&txt);
        }
        tips.attach(&rbox, explain_reforge_ev(ev));
        inner.append(&rbox);
    }

    // 1c. Anti-Snipe Ange Merchant Tab Safe Floor & Meta Sleeper Strip
    if let Some(ange) = p.ange_safety.as_ref().filter(|a| {
        (a.safe_floor_ex.is_finite() && a.safe_floor_ex > 0.0)
            || (a.patient_list_ex.is_finite() && a.patient_list_ex > 0.0)
            || a.is_meta_sleeper
            || a.fixer_callout
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
    }) {
        build_ange_safety_strip(&inner, ange, rate, tips);
    }

    // 2. Loading state banner + active filter preview while live Trade2 comps fetch in background
    if p.loading {
        let lbox = GtkBox::new(Orientation::Vertical, 2);
        lbox.add_css_class("price-loading-box");
        let headline = if offline_est {
            "⏳ Offline assessment ready — checking live PoE 2 Trade listings…"
        } else if p.ok {
            "⏳ Updating live PoE 2 Trade comparables…"
        } else if res.price_only {
            "⏳ Checking PoE 2 Market prices…"
        } else {
            "⏳ Searching PoE 2 Trade comparables…"
        };
        let ll = Label::new(Some(headline));
        ll.add_css_class("price-loading-text");
        ll.set_xalign(0.0);
        ll.set_wrap(true);
        ll.set_max_width_chars(60);
        lbox.append(&ll);

        let sub_txt = match (offline_est, p.league.is_empty()) {
            (true, false) => format!("Auto-updates when live comps load · League: {}", p.league),
            (true, true) => "Auto-updates when live comps load".to_string(),
            (false, false) => format!("League: {}", p.league),
            (false, true) => String::new(),
        };
        if !sub_txt.is_empty() {
            let lg = Label::new(Some(&sub_txt));
            lg.add_css_class("subtitle");
            lg.set_xalign(0.0);
            lbox.append(&lg);
        }
        if offline_est && let Some(t) = glossary_tooltip("offline_estimate") {
            tips.attach(&lbox, t);
        }
        inner.append(&lbox);

        let enabled_filters: Vec<&PriceFilterSpec> =
            p.active_filters.iter().filter(|f| f.enabled).collect();
        if !enabled_filters.is_empty() {
            inner.append(&section_header_with_tip("QUERYING MOD FILTERS", tips));
            let flow = FlowBox::new();
            flow.add_css_class("filter-flow");
            flow.set_selection_mode(SelectionMode::None);
            flow.set_homogeneous(false);
            flow.set_row_spacing(4);
            flow.set_column_spacing(4);
            flow.set_min_children_per_line(1);
            flow.set_max_children_per_line(4);
            for f in enabled_filters {
                let chip = Label::new(Some(&format_filter_pill_label(f)));
                chip.add_css_class("filter-pill");
                chip.add_css_class("filter-pill-on");
                tips.attach(&chip, explain_price_filter_row(f, slot_hint));
                flow.insert(&chip, -1);
            }
            inner.append(&flow);
        }

        let trade_url_opt = p
            .trade_url
            .as_deref()
            .map(str::trim)
            .filter(|u| !u.is_empty());
        if trade_url_opt.is_some() || queue_len > 0 {
            let row = GtkBox::new(Orientation::Horizontal, 6);
            row.add_css_class("price-actions-row");
            if let Some(url) = trade_url_opt {
                let trade_btn = icon_button(ICON_TRADE_EXT, icon_sm, "Open on Trade");
                trade_btn.add_css_class("equip-btn");
                trade_btn.add_css_class("price-trade-btn");
                trade_btn.add_css_class("trade-btn");
                tips.attach(&trade_btn, explain_control("act_open_trade", None));
                let url_owned = url.to_string();
                let ui_open = ui.clone();
                trade_btn.connect_clicked(move |_| ui_open.request_open_url(url_owned.clone()));
                row.append(&trade_btn);
            }
            if queue_len > 0 {
                let q_btn = Button::with_label(&format!("⤢ Dump Queue ({queue_len})"));
                q_btn.add_css_class("craft-expand-btn");
                tips.attach(&q_btn, explain_dump_queue_button(queue_len));
                q_btn.connect_clicked(move |_| ui.toggle_price_queue_expand());
                row.append(&q_btn);
            }
            inner.append(&row);
        }

        body.append(&inner);
        return false;
    }

    // 2b. Compact 1-line Meta Demand chip explaining cross-build demand behind the valuation
    if let Some(demand) = res
        .item_demand
        .as_ref()
        .filter(|d| should_show_meta_demand(d))
        && let Some(line) = format_price_meta_demand_line(demand)
    {
        let mchip = GtkBox::new(Orientation::Horizontal, 6);
        mchip.add_css_class("price-meta-demand");
        let is_enabler = demand.features.combo_enabler_score >= 0.72;
        if is_enabler {
            mchip.add_css_class("meta-enabler");
        }
        tips.attach(&mchip, explain_meta_demand(demand, false));

        let badge = Label::new(Some(if is_enabler {
            "★ ENABLER"
        } else {
            "META DEMAND"
        }));
        badge.add_css_class("meta-pill");
        if is_enabler {
            badge.add_css_class("meta-pill-enabler");
        }
        badge.set_valign(Align::Center);
        mchip.append(&badge);

        let txt = Label::new(Some(&line));
        txt.add_css_class("price-meta-demand-text");
        txt.set_xalign(0.0);
        txt.set_hexpand(true);
        txt.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        txt.set_max_width_chars(34);
        mchip.append(&txt);
        inner.append(&mchip);
    }

    // 3. Metadata & Anti-Fixer Trust Row
    let meta_row = GtkBox::new(Orientation::Horizontal, 6);
    meta_row.add_css_class("price-meta-row");
    if offline_est {
        let conf_lbl = Label::new(Some(&format!("LOCAL MODEL · {}%", p.confidence_pct)));
        conf_lbl.add_css_class("price-conf-badge");
        conf_lbl.add_css_class("conf-offline");
        conf_lbl.set_valign(Align::Center);
        meta_row.append(&conf_lbl);
    } else if p.ok || p.confidence_pct > 0 {
        let conf_lbl = Label::new(Some(&format!(
            "{} {}%",
            short_confidence(&p.confidence),
            p.confidence_pct
        )));
        conf_lbl.add_css_class("price-conf-badge");
        conf_lbl.add_css_class(confidence_badge_class(&p.confidence));
        conf_lbl.set_valign(Align::Center);
        meta_row.append(&conf_lbl);
    }

    let source_summary = if offline_est {
        if !p.league.is_empty() {
            format!("Local model estimate (0 live comps) · {}", p.league)
        } else {
            "Local model estimate (0 live comps)".to_string()
        }
    } else if p.comp_count > 0 {
        let mut s = format!(
            "{} unique comps: {}⚡ Instant · {} In-Person",
            p.comp_count, p.instant_count, p.in_person_count
        );
        if p.total_matches > p.comp_count as u64 {
            s.push_str(&format!(" ({} total)", p.total_matches));
        }
        if !p.source.is_empty() && p.source != "trade2-comps" {
            s = format!("{} · {s}", p.source);
        }
        s
    } else if !p.source.is_empty() {
        if !p.league.is_empty() {
            format!("{} · {}", p.source, p.league)
        } else {
            p.source.clone()
        }
    } else {
        p.league.clone()
    };
    if !source_summary.is_empty() {
        let ml = Label::new(Some(&source_summary));
        ml.add_css_class("price-meta-text");
        ml.set_xalign(0.0);
        ml.set_hexpand(true);
        ml.set_wrap(true);
        ml.set_max_width_chars(52);
        meta_row.append(&ml);
    }
    if meta_row.first_child().is_some() {
        tips.attach(&meta_row, explain_price_kpi("CONFIDENCE", p));
        inner.append(&meta_row);
    }

    if let Some(note) = p
        .relaxation_note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let nl = Label::new(Some(&format!("↳ {note}")));
        nl.add_css_class("price-relax-note");
        nl.set_xalign(0.0);
        nl.set_wrap(true);
        nl.set_max_width_chars(62);
        tips.attach(
            &nl,
            RichTooltip::new(
                "Automatic Filter Relaxation",
                "pricing",
                "Your exact strict search had too few live comps, so the engine automatically widened the query slightly to recover comparable listings.",
            )
            .section("Applied Relaxation", note)
            .keywords(&["roll_floor", "confidence"]),
        );
        inner.append(&nl);
    }

    if let Some(warn) = p
        .fixer_warning
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let wbox = GtkBox::new(Orientation::Horizontal, 6);
        wbox.add_css_class("price-warn-banner");
        let sigil = icon_widget(ICON_FIXER_WARN, scale_px(15, scale, 12));
        sigil.set_valign(Align::Start);
        wbox.append(&sigil);
        let msg = warn.trim_start_matches(['⚠', '\u{fe0f}', ' ']).trim();
        let wl = Label::new(Some(if msg.is_empty() { warn } else { msg }));
        wl.add_css_class("price-warn-text");
        wl.set_xalign(0.0);
        wl.set_wrap(true);
        wl.set_max_width_chars(60);
        wbox.append(&wl);
        if let Some(mut ft) = glossary_tooltip("price_fixer") {
            ft = ft.section("Detected On This Query", if msg.is_empty() { warn } else { msg });
            tips.attach(&wbox, ft);
        }
        inner.append(&wbox);
    }

    if let Some(err) = p
        .error
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let ebox = GtkBox::new(Orientation::Horizontal, 4);
        ebox.add_css_class(if offline_est {
            "price-warn-banner"
        } else {
            "price-err-banner"
        });
        let el = Label::new(Some(err));
        el.add_css_class(if offline_est {
            "price-warn-text"
        } else {
            "price-err-text"
        });
        el.set_xalign(0.0);
        el.set_wrap(true);
        el.set_max_width_chars(60);
        ebox.append(&el);
        tips.attach(&ebox, explain_price_error(err));
        inner.append(&ebox);
    }

    // 4. Price Distribution Histogram
    if !compact && !p.histogram.is_empty() {
        inner.append(&section_header_with_tip("PRICE DISTRIBUTION", tips));
        let max_count = p
            .histogram
            .iter()
            .map(|b| b.count)
            .max()
            .unwrap_or(1)
            .max(1);
        let hbox = GtkBox::new(Orientation::Vertical, 2);
        for bucket in &p.histogram {
            let row = GtkBox::new(Orientation::Horizontal, 6);
            row.add_css_class("hist-row");

            let lbl = Label::new(Some(&bucket.label));
            lbl.add_css_class("hist-label");
            lbl.set_xalign(1.0);
            lbl.set_valign(Align::Center);
            row.append(&lbl);

            let bar = ProgressBar::new();
            bar.add_css_class("hist-bar");
            bar.set_hexpand(true);
            bar.set_valign(Align::Center);
            bar.set_show_text(false);
            let is_fair =
                p.ok && p.fair_ex > 0.0 && (bucket.min_ex..=bucket.max_ex).contains(&p.fair_ex);
            if is_fair {
                bar.add_css_class("hist-bar-fair");
            }
            let frac = if bucket.count == 0 {
                0.0
            } else {
                (bucket.count as f64 / max_count as f64).clamp(0.03, 1.0)
            };
            bar.set_fraction(frac);
            row.append(&bar);

            let cnt_txt = if bucket.instant_count > 0 {
                format!("{} ({}⚡)", bucket.count, bucket.instant_count)
            } else {
                format!("{}", bucket.count)
            };
            let cnt = Label::new(Some(&cnt_txt));
            cnt.add_css_class("hist-count");
            cnt.set_xalign(0.0);
            cnt.set_valign(Align::Center);
            row.append(&cnt);

            let bucket_owned = bucket.clone();
            tips.attach_dynamic(&row, move || Some(explain_histogram_bucket(&bucket_owned, is_fair)));
            hbox.append(&row);
        }
        inner.append(&hbox);
    }

    // 5. Interactive Search Criteria Editor (mod filter pills + option toggles + roll floor)
    // Persist unsaved edits across re-renders (Sell: strictness click, Ring 1/2 switch, SyncDone)
    // as long as the displayed candidate_raw has not changed.
    let draft_snap: PriceDraft = {
        let mut store = draft_store.borrow_mut();
        let reuse = should_reuse_price_draft(store.as_ref(), &res.candidate_raw, p);
        if !reuse {
            *store = Some((res.candidate_raw.clone(), PriceDraft::from_estimate(p)));
        }
        store
            .as_ref()
            .expect("draft just initialized")
            .1
            .clone()
    };

    let show_editor = !compact && (!draft_snap.filters.is_empty() || !res.price_only);
    let mut built_editable_entries = false;
    if show_editor {
        let crit_hdr = GtkBox::new(Orientation::Horizontal, 6);
        let sh = section_header_with_tip("SEARCH CRITERIA", tips);
        sh.set_hexpand(true);
        crit_hdr.append(&sh);

        let total_filters = draft_snap.filters.len();
        let mut exp_btn_weak: Option<glib::WeakRef<Button>> = None;
        if total_filters > 2 {
            let expanded = draft_snap.filters_expanded;
            let enabled_cnt = draft_snap.filters.iter().filter(|f| f.enabled).count();
            let toggle_lbl = format_expand_filters_label(expanded, enabled_cnt, total_filters);
            let exp_btn = Button::with_label(&toggle_lbl);
            exp_btn.add_css_class("hdr-btn");
            if expanded {
                exp_btn.add_css_class("active");
            }
            exp_btn.set_valign(Align::Center);
            tips.attach(
                &exp_btn,
                RichTooltip::new(
                    "Expand / Collapse Modifier Filters",
                    "control",
                    if expanded {
                        "Collapse back to the top 2 active search modifiers."
                    } else {
                        "Expand all item modifiers in full view so you can comfortably check, uncheck, and tune every ≥ min roll threshold."
                    },
                )
                .keywords(&["roll_floor"]),
            );
            {
                let draft_c = Rc::clone(&draft_store);
                let raw_c = res.candidate_raw.clone();
                let ui_c = ui.clone();
                exp_btn.connect_clicked(move |_| {
                    {
                        let mut guard = draft_c.borrow_mut();
                        if let Some((stored_raw, d)) = guard.as_mut()
                            && *stored_raw == raw_c
                        {
                            d.filters_expanded = !d.filters_expanded;
                        }
                    }
                    ui_c.rerender_current();
                });
            }
            exp_btn_weak = Some(exp_btn.downgrade());
            crit_hdr.append(&exp_btn);
        }
        inner.append(&crit_hdr);

        let syncing_entries = Rc::new(Cell::new(false));
        let visible_indices =
            visible_filter_indices(&draft_snap.filters, draft_snap.filters_expanded);
        let mut filter_entries: Vec<(usize, Entry)> = Vec::with_capacity(visible_indices.len());
        if !visible_indices.is_empty() {
            let filter_list = GtkBox::new(Orientation::Vertical, 2);
            filter_list.add_css_class("filter-scroll");
            filter_list.add_css_class("filter-list");

            for &i in &visible_indices {
                let spec = &draft_snap.filters[i];
                let row = GtkBox::new(Orientation::Horizontal, 5);
                row.add_css_class("filter-row");
                row.add_css_class(if spec.enabled {
                    "filter-row-on"
                } else {
                    "filter-row-off"
                });

                let toggle_btn = Button::with_label(if spec.enabled { "✓" } else { "○" });
                toggle_btn.add_css_class("filter-toggle");
                if spec.enabled {
                    toggle_btn.add_css_class("filter-toggle-on");
                }
                toggle_btn.set_valign(Align::Center);

                let mod_lbl = Label::new(Some(&spec.label));
                mod_lbl.add_css_class("filter-mod-lbl");
                mod_lbl.set_xalign(0.0);
                mod_lbl.set_hexpand(true);
                mod_lbl.set_valign(Align::Center);
                mod_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
                mod_lbl.set_max_width_chars(34);

                // Dynamic filter tooltip reflects live checkbox / min-value / Roll% edits.
                let live_filter_tip = {
                    let draft_c = Rc::clone(&draft_store);
                    let raw_c = res.candidate_raw.clone();
                    let fallback_spec = spec.clone();
                    let slot_owned = slot_hint.map(str::to_string);
                    move || {
                        let live_spec = draft_c
                            .try_borrow()
                            .ok()
                            .and_then(|g| {
                                g.as_ref()
                                    .filter(|(stored_raw, _)| *stored_raw == raw_c)
                                    .and_then(|(_, d)| d.filters.get(i).cloned())
                            })
                            .unwrap_or_else(|| fallback_spec.clone());
                        Some(explain_price_filter_row(&live_spec, slot_owned.as_deref()))
                    }
                };
                tips.attach_dynamic(&row, live_filter_tip);

                row.append(&toggle_btn);
                row.append(&mod_lbl);

                if let Some(roll_txt) = format_item_roll_suffix(spec) {
                    let roll_lbl = Label::new(Some(&roll_txt));
                    roll_lbl.add_css_class("filter-roll-lbl");
                    roll_lbl.set_valign(Align::Center);
                    row.append(&roll_lbl);
                }

                let ge_lbl = Label::new(Some("≥"));
                ge_lbl.add_css_class("filter-ge-lbl");
                ge_lbl.set_valign(Align::Center);
                row.append(&ge_lbl);

                let min_entry = Entry::new();
                min_entry.add_css_class("filter-min-entry");
                min_entry.set_width_chars(5);
                min_entry.set_max_width_chars(7);
                min_entry.set_valign(Align::Center);
                gtk4::prelude::EntryExt::set_alignment(&min_entry, 1.0);
                min_entry.set_placeholder_text(Some("any"));
                min_entry.set_text(&format_min_entry_value(spec.min_value));
                tips.attach_dynamic(&min_entry, || {
                    Some(
                        RichTooltip::new(
                            "Minimum Roll Threshold",
                            "control",
                            "Type a custom minimum value for this modifier (leave blank for any roll) and press **Enter** to re-query Trade immediately.",
                        )
                        .keywords(&["roll_floor"]),
                    )
                });
                row.append(&min_entry);

                // Downgrade sibling/ancestor widget handles to WeakRef to guarantee zero
                // GObject reference cycles across Price tab re-renders.
                let weak_row = row.downgrade();
                {
                    let draft_c = Rc::clone(&draft_store);
                    let raw_c = res.candidate_raw.clone();
                    let row_w = weak_row.clone();
                    let exp_w = exp_btn_weak.clone();
                    toggle_btn.connect_clicked(move |b| {
                        let update = {
                            let mut guard = draft_c.borrow_mut();
                            if let Some((stored_raw, d)) = guard.as_mut()
                                && *stored_raw == raw_c
                            {
                                apply_draft_filter_toggle(d, i).map(|enabled| {
                                    let active_cnt = d.filters.iter().filter(|f| f.enabled).count();
                                    (enabled, d.filters_expanded, active_cnt, d.filters.len())
                                })
                            } else {
                                None
                            }
                        };
                        if let Some((enabled, expanded, active_cnt, total_cnt)) = update {
                            b.set_label(if enabled { "✓" } else { "○" });
                            if enabled {
                                b.add_css_class("filter-toggle-on");
                            } else {
                                b.remove_css_class("filter-toggle-on");
                            }
                            if let Some(r) = row_w.upgrade() {
                                if enabled {
                                    r.add_css_class("filter-row-on");
                                    r.remove_css_class("filter-row-off");
                                } else {
                                    r.add_css_class("filter-row-off");
                                    r.remove_css_class("filter-row-on");
                                }
                            }
                            if let Some(eb) = exp_w.as_ref().and_then(|w| w.upgrade()) {
                                eb.set_label(&format_expand_filters_label(
                                    expanded, active_cnt, total_cnt,
                                ));
                            }
                        }
                    });
                }

                // Ensure Wayland layer-shell grants on-demand keyboard input when an Entry focuses.
                {
                    let focus_ctrl = EventControllerFocus::new();
                    let ui_focus = ui.clone();
                    focus_ctrl.connect_enter(move |_| {
                        ui_focus.ensure_keyboard_on_demand();
                    });
                    min_entry.add_controller(focus_ctrl);
                }

                {
                    let draft_c = Rc::clone(&draft_store);
                    let raw_c = res.candidate_raw.clone();
                    let sync_flag = Rc::clone(&syncing_entries);
                    let row_w = weak_row;
                    let toggle_w = toggle_btn.downgrade();
                    let exp_w = exp_btn_weak.clone();
                    min_entry.connect_changed(move |entry| {
                        if sync_flag.get() {
                            return;
                        }
                        let txt = entry.text();
                        let edit_res = {
                            let mut guard = draft_c.borrow_mut();
                            if let Some((stored_raw, d)) = guard.as_mut()
                                && *stored_raw == raw_c
                            {
                                apply_draft_min_entry_edit(d, i, txt.as_str()).map(|res| {
                                    let active_cnt = d.filters.iter().filter(|f| f.enabled).count();
                                    (res, d.filters_expanded, active_cnt, d.filters.len())
                                })
                            } else {
                                None
                            }
                        };
                        match edit_res {
                            Some((Ok(auto_enabled), expanded, active_cnt, total_cnt)) => {
                                entry.remove_css_class("filter-entry-invalid");
                                if auto_enabled {
                                    if let Some(tb) = toggle_w.upgrade() {
                                        tb.set_label("✓");
                                        tb.add_css_class("filter-toggle-on");
                                    }
                                    if let Some(r) = row_w.upgrade() {
                                        r.add_css_class("filter-row-on");
                                        r.remove_css_class("filter-row-off");
                                    }
                                    if let Some(eb) = exp_w.as_ref().and_then(|w| w.upgrade()) {
                                        eb.set_label(&format_expand_filters_label(
                                            expanded, active_cnt, total_cnt,
                                        ));
                                    }
                                }
                            }
                            Some((Err(()), _, _, _)) => {
                                entry.add_css_class("filter-entry-invalid");
                            }
                            None => {}
                        }
                    });
                }

                {
                    let ui_c = ui.clone();
                    let raw_c = res.candidate_raw.clone();
                    let draft_c = Rc::clone(&draft_store);
                    let fallback_snap = draft_snap.clone();
                    min_entry.connect_activate(move |_| {
                        trigger_reprice(&ui_c, &raw_c, &draft_c, &fallback_snap, show_editor);
                    });
                }

                filter_list.append(&row);
                filter_entries.push((i, min_entry));
                built_editable_entries = true;
            }

            inner.append(&filter_list);
        }

        // Compact option toggles row: Same Base · Instant Only · Corrupted · Roll 65%/75%/85%
        let opt_row = GtkBox::new(Orientation::Horizontal, 4);
        opt_row.add_css_class("price-opt-row");

        let base_btn = Button::with_label("Same Base");
        base_btn.add_css_class("filter-pill");
        if draft_snap.same_base {
            base_btn.add_css_class("filter-pill-on");
        }
        tips.attach(&base_btn, explain_control("opt_same_base", None));
        {
            let draft_c = Rc::clone(&draft_store);
            let raw_c = res.candidate_raw.clone();
            base_btn.connect_clicked(move |b| {
                let mut guard = draft_c.borrow_mut();
                if let Some((stored_raw, d)) = guard.as_mut()
                    && *stored_raw == raw_c
                {
                    d.same_base = !d.same_base;
                    if d.same_base {
                        b.add_css_class("filter-pill-on");
                    } else {
                        b.remove_css_class("filter-pill-on");
                    }
                }
            });
        }
        opt_row.append(&base_btn);

        let inst_btn = Button::with_label("Instant Only");
        inst_btn.add_css_class("filter-pill");
        if draft_snap.instant_only {
            inst_btn.add_css_class("filter-pill-on");
        }
        tips.attach(&inst_btn, explain_control("opt_instant", None));
        {
            let draft_c = Rc::clone(&draft_store);
            let raw_c = res.candidate_raw.clone();
            inst_btn.connect_clicked(move |b| {
                let mut guard = draft_c.borrow_mut();
                if let Some((stored_raw, d)) = guard.as_mut()
                    && *stored_raw == raw_c
                {
                    d.instant_only = !d.instant_only;
                    if d.instant_only {
                        b.add_css_class("filter-pill-on");
                    } else {
                        b.remove_css_class("filter-pill-on");
                    }
                }
            });
        }
        opt_row.append(&inst_btn);

        let corr_btn = Button::with_label("Corrupted");
        corr_btn.add_css_class("filter-pill");
        if draft_snap.match_corrupted {
            corr_btn.add_css_class("filter-pill-on");
        }
        tips.attach(&corr_btn, explain_control("opt_corrupted", None));
        {
            let draft_c = Rc::clone(&draft_store);
            let raw_c = res.candidate_raw.clone();
            corr_btn.connect_clicked(move |b| {
                let mut guard = draft_c.borrow_mut();
                if let Some((stored_raw, d)) = guard.as_mut()
                    && *stored_raw == raw_c
                {
                    d.match_corrupted = !d.match_corrupted;
                    if d.match_corrupted {
                        b.add_css_class("filter-pill-on");
                    } else {
                        b.remove_css_class("filter-pill-on");
                    }
                }
            });
        }
        opt_row.append(&corr_btn);

        let sp = GtkBox::new(Orientation::Horizontal, 0);
        sp.set_hexpand(true);
        opt_row.append(&sp);

        let roll_lbl = Label::new(Some("Roll:"));
        roll_lbl.add_css_class("price-opt-lbl");
        roll_lbl.set_valign(Align::Center);
        tips.attach(&roll_lbl, explain_control("opt_roll", None));
        opt_row.append(&roll_lbl);

        const ROLL_STEPS: [(f64, &str); 3] = [(0.65, "65%"), (0.75, "75%"), (0.85, "85%")];
        let init_ratio = draft_snap.min_roll_ratio;
        let active_roll_idx = ROLL_STEPS
            .iter()
            .copied()
            .enumerate()
            .min_by(|(_, (a, _)), (_, (b, _))| {
                (a - init_ratio)
                    .abs()
                    .total_cmp(&(b - init_ratio).abs())
            })
            .map_or(1, |(i, _)| i);

        let mut roll_btns: Vec<(f64, Button)> = Vec::with_capacity(ROLL_STEPS.len());
        for (i, (ratio, lbl)) in ROLL_STEPS.iter().copied().enumerate() {
            let rb = Button::with_label(lbl);
            rb.add_css_class("filter-pill");
            if i == active_roll_idx {
                rb.add_css_class("filter-pill-on");
            }
            tips.attach(&rb, explain_control("opt_roll", None));
            opt_row.append(&rb);
            roll_btns.push((ratio, rb));
        }

        // Downgrade widget handles to WeakRef before moving into signal closures so buttons
        // never create GObject strong reference cycles across Price tab re-renders.
        let weak_entries: Vec<(usize, glib::WeakRef<Entry>)> = filter_entries
            .iter()
            .map(|(fi, e)| (*fi, e.downgrade()))
            .collect();
        let weak_rbtns: Vec<glib::WeakRef<Button>> =
            roll_btns.iter().map(|(_, b)| b.downgrade()).collect();
        for (idx, (ratio, rb)) in roll_btns.iter().enumerate() {
            let ratio = *ratio;
            let draft_c = Rc::clone(&draft_store);
            let raw_c = res.candidate_raw.clone();
            let entries_c = weak_entries.clone();
            let rbtns_c = weak_rbtns.clone();
            let sync_flag = Rc::clone(&syncing_entries);
            rb.connect_clicked(move |_| {
                let updates = {
                    let mut guard = draft_c.borrow_mut();
                    let Some((stored_raw, d)) = guard.as_mut() else {
                        return;
                    };
                    if *stored_raw != raw_c {
                        return;
                    }
                    apply_roll_ratio_to_draft(d, ratio)
                };
                // Update visible Entry widgets AFTER dropping draft_store borrow and under
                // sync_flag so connect_changed never recurses or auto-enables disabled rows.
                sync_flag.set(true);
                for (fi, txt) in updates {
                    if let Some((_, we)) = entries_c.iter().find(|(idx_e, _)| *idx_e == fi)
                        && let Some(entry) = we.upgrade()
                    {
                        entry.remove_css_class("filter-entry-invalid");
                        entry.set_text(&txt);
                    }
                }
                sync_flag.set(false);
                for (ri, wb) in rbtns_c.iter().enumerate() {
                    if let Some(b) = wb.upgrade() {
                        if ri == idx {
                            b.add_css_class("filter-pill-on");
                        } else {
                            b.remove_css_class("filter-pill-on");
                        }
                    }
                }
            });
        }

        inner.append(&opt_row);
    }

    // 6. Action buttons row (Re-price / Retry + Trade + Queue)
    let act_row = GtkBox::new(Orientation::Horizontal, 4);
    act_row.add_css_class("price-actions-row");

    let reprice_lbl = if p.error.is_some() || !p.ok {
        "Retry"
    } else if offline_est {
        "Check Live"
    } else {
        "Re-price"
    };
    let reprice_btn = icon_button(ICON_SYNC, icon_sm, reprice_lbl);
    reprice_btn.add_css_class("equip-btn");
    reprice_btn.add_css_class("price-action-btn");
    reprice_btn.add_css_class("trade-btn");
    reprice_btn.set_valign(Align::Center);
    tips.attach(&reprice_btn, explain_control("act_reprice", None));
    {
        let ui_c = ui.clone();
        let raw_c = res.candidate_raw.clone();
        let draft_c = Rc::clone(&draft_store);
        let fallback_snap = draft_snap.clone();
        reprice_btn.connect_clicked(move |_| {
            trigger_reprice(&ui_c, &raw_c, &draft_c, &fallback_snap, show_editor);
        });
    }
    act_row.append(&reprice_btn);

    if let Some(url) = p
        .trade_url
        .as_deref()
        .map(str::trim)
        .filter(|u| !u.is_empty())
    {
        let trade_btn = icon_button(ICON_TRADE_EXT, icon_sm, "Trade");
        trade_btn.add_css_class("equip-btn");
        trade_btn.add_css_class("price-trade-btn");
        trade_btn.add_css_class("trade-btn");
        trade_btn.set_valign(Align::Center);
        tips.attach(&trade_btn, explain_control("act_open_trade", None));
        let url_owned = url.to_string();
        let ui_open = ui.clone();
        trade_btn.connect_clicked(move |_| ui_open.request_open_url(url_owned.clone()));
        act_row.append(&trade_btn);
    }

    // In-HUD Batch Dump-Tab Triage Queue toggle
    let queue_btn = Button::with_label(&format!("⤢ Queue ({queue_len})"));
    queue_btn.add_css_class("craft-expand-btn");
    queue_btn.set_valign(Align::Center);
    tips.attach(&queue_btn, explain_dump_queue_button(queue_len));
    {
        let ui_q = ui.clone();
        queue_btn.connect_clicked(move |_| ui_q.toggle_price_queue_expand());
    }
    act_row.append(&queue_btn);

    // Wealth-calibrated SELL! strictness quick-cycle toggle (right-aligned, gear only)
    if !res.price_only && let Some(thresh) = res.sell_threshold_ex {
        let sp_act = GtkBox::new(Orientation::Horizontal, 0);
        sp_act.set_hexpand(true);
        act_row.append(&sp_act);

        let strict_lbl = match res.sell_strictness.as_deref() {
            Some("relaxed") => "Relaxed",
            Some("strict") => "Strict",
            Some("uber_strict") => "Uber",
            Some("custom") => "Custom",
            _ => "Balanced",
        };
        let thresh_txt = format_price_ex(thresh, rate);
        let strict_btn = Button::with_label(&format!("Sell: {strict_lbl} ≥{thresh_txt}"));
        strict_btn.add_css_class("sell-strict-btn");
        strict_btn.set_valign(Align::Center);
        tips.attach(
            &strict_btn,
            explain_control("act_sell_strict", res.sell_hint.as_deref()),
        );
        strict_btn.connect_clicked(move |_| ui.request_cycle_sell_strictness());
        act_row.append(&strict_btn);
    }
    inner.append(&act_row);

    // 7. Top Comparable Listings Table
    if !compact && !p.comps.is_empty() {
        build_comps_section(&inner, &p.comps, rate, tips, scale);
    }

    if compact {
        body.append(&inner);
    } else {
        wrap_scroll_scaled(body, &inner, scroll_max_h);
    }
    debug_assert_eq!(
        built_editable_entries,
        price_body_has_editable_entries(Some(p), res.price_only, compact, draft_snap.filters.len())
    );
    built_editable_entries
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(label: &str, item_value: f64, min_value: Option<f64>, enabled: bool) -> PriceFilterSpec {
        PriceFilterSpec {
            id: format!("stat.{label}"),
            label: label.to_string(),
            item_value,
            min_value,
            enabled,
            is_anchor: false,
        }
    }

    #[test]
    fn filter_number_and_roll_suffix_formatting() {
        assert_eq!(format_min_entry_value(Some(153.0)), "153");
        assert_eq!(format_min_entry_value(Some(12.5)), "12.5");
        assert_eq!(format_min_entry_value(Some(0.0)), "0");
        assert_eq!(format_min_entry_value(None), "");
        assert_eq!(format_min_entry_value(Some(f64::NAN)), "");

        assert_eq!(
            format_item_roll_suffix(&spec("Armour", 153.0, Some(114.0), true)).as_deref(),
            Some("(153)")
        );
        assert_eq!(
            format_item_roll_suffix(&spec("+#% to Cold Resistance", 12.0, Some(9.0), false))
                .as_deref(),
            Some("(12%)")
        );
        assert_eq!(
            format_item_roll_suffix(&spec("Attacks per Second", 1.5, Some(1.1), true)).as_deref(),
            Some("(1.5)")
        );
        assert_eq!(
            format_item_roll_suffix(&spec("Hits cannot be Evaded", 0.0, None, false)),
            None
        );
    }

    #[test]
    fn min_entry_edit_parses_clears_rejects_bad_and_auto_enables_disabled_rows() {
        let mut s = spec("+#% to Cold Resistance", 24.0, Some(18.0), false);

        // Typing a valid number into a disabled row auto-enables it and updates min_value.
        assert_eq!(apply_min_entry_edit(&mut s, "20"), Ok(true));
        assert!(s.enabled);
        assert_eq!(s.min_value, Some(20.0));

        // Typing another valid decimal on an already-enabled row keeps enabled without re-flagging.
        assert_eq!(apply_min_entry_edit(&mut s, "18.5"), Ok(false));
        assert!(s.enabled);
        assert_eq!(s.min_value, Some(18.5));

        // Blank clears min_value to None without toggling enabled state.
        assert_eq!(apply_min_entry_edit(&mut s, "   "), Ok(false));
        assert!(s.enabled);
        assert_eq!(s.min_value, None);

        // Invalid / negative / NaN / inf inputs fail and preserve prior min_value.
        s.min_value = Some(15.0);
        for bad in ["-5", "+5", "abc", "NaN", "inf"] {
            assert_eq!(apply_min_entry_edit(&mut s, bad), Err(()), "bad={bad}");
            assert_eq!(s.min_value, Some(15.0));
        }

        // Blank on a disabled row keeps it disabled.
        let mut off = spec("Armour", 153.0, Some(114.0), false);
        assert_eq!(apply_min_entry_edit(&mut off, ""), Ok(false));
        assert!(!off.enabled);
        assert_eq!(off.min_value, None);
    }

    #[test]
    fn roll_ratio_recomputes_min_values_without_changing_enabled_state() {
        let mut draft = PriceDraft {
            filters: vec![
                spec("Armour", 200.0, Some(150.0), true),
                spec("+#% to Cold Resistance", 40.0, Some(30.0), false),
                spec("Attacks per Second", 1.6, Some(1.2), true),
                spec("Cleared Filter", 100.0, None, true),
                spec("Boolean Mod", 0.0, None, false),
            ],
            filters_edited: false,
            filters_expanded: false,
            same_base: false,
            instant_only: false,
            match_corrupted: false,
            min_roll_ratio: 0.75,
        };

        let updates = apply_roll_ratio_to_draft(&mut draft, 0.85);
        assert_eq!(draft.min_roll_ratio, 0.85);
        assert!(draft.filters_edited, "clicking roll ratio button marks draft dirty");
        assert_eq!(
            updates,
            vec![
                (0, "170".to_string()),
                (1, "34".to_string()),
                (2, "1.3".to_string()),
            ]
        );
        assert_eq!(draft.filters[0].min_value, Some(170.0));
        assert!(draft.filters[0].enabled);
        // Disabled row's min_value is updated proportionally while remaining disabled!
        assert_eq!(draft.filters[1].min_value, Some(34.0));
        assert!(!draft.filters[1].enabled);
        assert_eq!(draft.filters[2].min_value, Some(1.3));
        // Explicitly cleared (None) and boolean (0.0) filters stay None.
        assert_eq!(draft.filters[3].min_value, None);
        assert_eq!(draft.filters[4].min_value, None);
    }

    #[test]
    fn price_draft_filters_edited_controls_custom_filters_on_reprice() {
        let base_draft = PriceDraft {
            filters: vec![
                spec("Armour", 200.0, Some(150.0), true),
                spec("+#% to Fire Resistance", 30.0, Some(22.0), false),
            ],
            filters_edited: false,
            filters_expanded: false,
            same_base: false,
            instant_only: false,
            match_corrupted: false,
            min_roll_ratio: 0.75,
        };

        // Unedited Retry keeps custom_filters = None so auto-relaxation & fresh default filters work.
        let opts_retry = build_reprice_options(&base_draft);
        assert!(
            opts_retry.custom_filters.is_none(),
            "unedited Retry must NOT lock stale active_filters as custom_filters"
        );

        // Toggling search options (same_base / instant_only / match_corrupted) alone leaves
        // filters_edited = false so auto-relaxation stays enabled.
        let mut opt_only = base_draft.clone();
        opt_only.same_base = true;
        opt_only.instant_only = true;
        opt_only.match_corrupted = true;
        assert!(!opt_only.filters_edited);
        assert!(build_reprice_options(&opt_only).custom_filters.is_none());

        // Toggling a filter checkbox marks filters_edited = true and emits custom_filters.
        let mut toggled = base_draft.clone();
        assert_eq!(apply_draft_filter_toggle(&mut toggled, 1), Some(true));
        assert!(toggled.filters_edited);
        let toggled_opts = build_reprice_options(&toggled);
        assert!(toggled_opts.custom_filters.is_some());
        assert!(toggled_opts.custom_filters.unwrap()[1].enabled);

        // Invalid min_entry edit does NOT dirty filters_edited; valid edit DOES.
        let mut edited = base_draft.clone();
        assert_eq!(apply_draft_min_entry_edit(&mut edited, 0, "-9"), Some(Err(())));
        assert!(!edited.filters_edited);
        assert!(build_reprice_options(&edited).custom_filters.is_none());
        assert_eq!(apply_draft_min_entry_edit(&mut edited, 0, "160"), Some(Ok(false)));
        assert!(edited.filters_edited);
        let edited_opts = build_reprice_options(&edited);
        assert_eq!(
            edited_opts.custom_filters.as_ref().unwrap()[0].min_value,
            Some(160.0)
        );

        // Clicking a ROLL ratio button marks filters_edited = true and sends scaled filters.
        let mut rolled = base_draft;
        apply_roll_ratio_to_draft(&mut rolled, 0.65);
        assert!(rolled.filters_edited);
        let rolled_opts = build_reprice_options(&rolled);
        assert_eq!(
            rolled_opts.custom_filters.as_ref().unwrap()[0].min_value,
            Some(130.0)
        );
    }

    #[test]
    fn editable_entries_gating_matches_widget_construction() {
        let ok_price = PriceEstimate {
            ok: true,
            loading: false,
            ..Default::default()
        };
        let loading_price = PriceEstimate {
            ok: false,
            loading: true,
            ..Default::default()
        };

        // Zero-input Currency / Unique / Loading / Compact cards NEVER request OnDemand keyboard.
        assert!(!price_body_has_editable_entries(None, false, false, 3));
        assert!(!price_body_has_editable_entries(Some(&loading_price), false, false, 3));
        assert!(!price_body_has_editable_entries(Some(&ok_price), true, false, 0));
        assert!(!price_body_has_editable_entries(Some(&ok_price), false, false, 0));
        assert!(!price_body_has_editable_entries(Some(&ok_price), true, true, 3));

        // Both Equipment Price tab and price_only Rare Jewels/Tablets with filters DO build entries.
        assert!(price_body_has_editable_entries(Some(&ok_price), false, false, 2));
        assert!(price_body_has_editable_entries(Some(&ok_price), true, false, 2));
    }

    #[test]
    fn price_draft_rehydration_preserves_custom_filters_across_retry_and_toggles() {
        let custom = vec![
            spec("Armour", 200.0, Some(165.0), true),
            spec("+#% to Fire Resistance", 35.0, Some(30.0), true),
        ];

        // 1. After a 429/error (or completed custom search), `show_price_update` clears PriceDraft
        //    and `build_price_body` re-hydrates via `PriceDraft::from_estimate`.
        //    `filters_edited` MUST stay `true` so clicking Retry or toggling Instant Only / Same Base
        //    does NOT silently drop the user's custom filters.
        let est_custom_err = PriceEstimate {
            ok: false,
            loading: false,
            error: Some("GGG Trade rate-limited — retry in 10s".to_string()),
            active_filters: custom.clone(),
            options: PriceQueryOptions {
                same_base: true,
                instant_only: false,
                match_corrupted: false,
                min_roll_ratio: 0.85,
                custom_filters: Some(custom.clone()),
            },
            ..Default::default()
        };
        let mut rehydrated = PriceDraft::from_estimate(&est_custom_err);
        assert!(
            rehydrated.filters_edited,
            "re-hydration must preserve filters_edited=true when custom_filters is Some"
        );
        let retry_opts = build_reprice_options(&rehydrated);
        assert_eq!(retry_opts.custom_filters.as_ref().map(Vec::len), Some(2));
        assert_eq!(retry_opts.custom_filters.as_ref().unwrap()[0].min_value, Some(165.0));

        // Toggling search options (Instant Only / Corrupted) keeps custom_filters intact!
        rehydrated.instant_only = true;
        rehydrated.match_corrupted = true;
        let toggled_opts = build_reprice_options(&rehydrated);
        assert!(toggled_opts.instant_only);
        assert!(toggled_opts.match_corrupted);
        assert_eq!(toggled_opts.custom_filters.as_ref().map(Vec::len), Some(2));

        // 2. When `custom_filters` is None (default auto-filters), re-hydration keeps
        //    `filters_edited == false` so unedited Retry preserves auto-relaxation.
        let est_default_err = PriceEstimate {
            ok: false,
            loading: false,
            error: Some("GGG Trade rate-limited — retry in 10s".to_string()),
            active_filters: custom,
            options: PriceQueryOptions {
                custom_filters: None,
                ..Default::default()
            },
            ..Default::default()
        };
        let rehydrated_default = PriceDraft::from_estimate(&est_default_err);
        assert!(!rehydrated_default.filters_edited);
        assert!(build_reprice_options(&rehydrated_default).custom_filters.is_none());
    }

    #[test]
    fn meta_demand_and_weapon_set_ui_helpers_format_compactly() {
        let atlas = crate::pob::archetypes::BuildArchetypeAtlas::embedded();
        let boots = r#"Item Class: Boots
Rarity: Rare
Gale Stride
Sekhema Sandals
--------
Evasion Rating: 310 (augmented)
Energy Shield: 195 (augmented)
--------
Item Level: 82
--------
35% increased Movement Speed
+38% to Fire Resistance
+40% to Cold Resistance
+24% to Chaos Resistance"#;
        let rep = atlas.match_clipboard_item(boots);
        assert!(should_show_meta_demand(&rep));
        let hdr = format_meta_demand_header(&rep);
        assert!(hdr.contains("Ladder"), "header={hdr}");
        assert!(hdr.contains("Builds"), "header={hdr}");
        let price_line = format_price_meta_demand_line(&rep).expect("price line");
        assert!(price_line.contains("Top Buyer:"), "price_line={price_line}");

        assert_eq!(format_meta_share_pct(31.4), "31%");
        assert_eq!(format_meta_share_pct(2.4), "2.4%");
        assert_eq!(format_meta_share_pct(0.05), "<0.1%");
        assert_eq!(format_weapon_set_role("clear_boss"), "Clear Boss");
        assert_eq!(format_weapon_set_role("frenzy_gen"), "Frenzy Gen");
        assert_eq!(
            format_buyer_affix_tags(&["Unique: Radiant Grief".to_string()]),
            "Radiant Grief"
        );
        assert_eq!(
            format_buyer_affix_tags(&[
                "pdps".to_string(),
                "melee_lvls".to_string(),
                "atk_spd".to_string()
            ]),
            "Phys DPS, +Melee"
        );
        assert_eq!(
            format_buyer_affix_tags(&["es".to_string(), "life".to_string()]),
            "ES, Life"
        );

        let junk = r#"Item Class: Boots
Rarity: Rare
Rusted Greaves
Iron Greaves
--------
Armour: 40
--------
+10 to maximum Life"#;
        let junk_rep = atlas.match_clipboard_item(junk);
        assert!(!should_show_meta_demand(&junk_rep));
    }

    #[test]
    fn visible_filter_indices_prefers_enabled_when_collapsed_and_shows_all_when_expanded() {
        let filters = vec![
            spec("A", 10.0, Some(7.0), false),
            spec("B", 20.0, Some(15.0), true),
            spec("C", 30.0, Some(22.0), false),
            spec("D", 40.0, Some(30.0), true),
            spec("E", 50.0, Some(37.0), true),
        ];
        // Collapsed picks top 2 enabled filters (indices 1 and 3).
        assert_eq!(visible_filter_indices(&filters, false), vec![1, 3]);
        // Expanded returns every filter in original order.
        assert_eq!(visible_filter_indices(&filters, true), vec![0, 1, 2, 3, 4]);

        // Only 1 enabled filter -> picks that enabled filter first, then fills to 2 with first disabled.
        let one_on = vec![
            spec("A", 10.0, Some(7.0), false),
            spec("B", 20.0, Some(15.0), false),
            spec("C", 30.0, Some(22.0), true),
        ];
        assert_eq!(visible_filter_indices(&one_on, false), vec![2, 0]);

        // <= 2 filters always show all even when collapsed.
        let two = vec![spec("A", 10.0, Some(7.0), false), spec("B", 20.0, Some(15.0), false)];
        assert_eq!(visible_filter_indices(&two, false), vec![0, 1]);
    }

    #[test]
    fn price_draft_reuse_matches_options_custom_filters_when_active_filters_empty() {
        let custom = vec![
            spec("Armour", 200.0, Some(160.0), true),
            spec("+#% to Fire Resistance", 35.0, Some(28.0), true),
            spec("+# to maximum Life", 80.0, Some(60.0), false),
        ];
        let est_custom_only = PriceEstimate {
            ok: false,
            loading: false,
            active_filters: Vec::new(),
            options: PriceQueryOptions {
                custom_filters: Some(custom.clone()),
                ..Default::default()
            },
            ..Default::default()
        };

        let mut draft = PriceDraft::from_estimate(&est_custom_only);
        draft.filters_expanded = true;
        assert_eq!(draft.filters.len(), 3);

        let stored = ("raw-item-1".to_string(), draft);
        // Same item + empty active_filters + 3 custom_filters -> MUST reuse draft!
        assert!(should_reuse_price_draft(
            Some(&stored),
            "raw-item-1",
            &est_custom_only
        ));
        // Different item -> MUST NOT reuse.
        assert!(!should_reuse_price_draft(
            Some(&stored),
            "raw-item-2",
            &est_custom_only
        ));
        // Estimate with active_filters of different length -> MUST NOT reuse.
        let est_diff_len = PriceEstimate {
            active_filters: custom[..2].to_vec(),
            ..est_custom_only
        };
        assert!(!should_reuse_price_draft(
            Some(&stored),
            "raw-item-1",
            &est_diff_len
        ));
    }

    #[test]
    fn guide_source_expansion_and_editable_entries_gating_and_preset_labels() {
        let mut st = GuideUiState::default();
        // Auto-expanded (with editable Entry) when no guide is linked
        assert!(guide_source_is_expanded(false, &st));
        assert!(guide_body_has_editable_entries(false, &st));

        // Auto-collapsed (zero editable Entry, never steals PoE 2 keyboard) when guide is linked cleanly
        assert!(!guide_source_is_expanded(true, &st));
        assert!(!guide_body_has_editable_entries(true, &st));

        // Auto-expanded when a fetch error is active even if a previous guide exists
        st.error = Some("Mobalytics blocked direct fetch".to_string());
        assert!(guide_source_is_expanded(true, &st));
        assert!(guide_body_has_editable_entries(true, &st));

        // Explicit manual collapse/expand overrides auto rules cleanly
        st.source_expanded = Some(false);
        assert!(!guide_source_is_expanded(false, &st));
        assert!(!guide_body_has_editable_entries(false, &st));

        st.error = None;
        st.source_expanded = Some(true);
        assert!(guide_source_is_expanded(true, &st));
        assert!(guide_body_has_editable_entries(true, &st));

        // Preset display labels normalize aliases cleanly
        assert_eq!(format_preset_pill_label("balanced"), "Preset: Balanced");
        assert_eq!(format_preset_pill_label("hc"), "Preset: Tank");
        assert_eq!(format_preset_pill_label("boss"), "Preset: DPS");
        assert_eq!(format_preset_pill_label("mapper"), "Preset: Speed");
    }

    #[allow(clippy::too_many_arguments)]
    fn mk_queue_result(
        raw: &str,
        name: &str,
        base: &str,
        slot: &str,
        score: f64,
        fair_ex: f64,
        safe_floor_ex: f64,
        sleeper: bool,
        craft_base: bool,
    ) -> ComparisonResult {
        let mut ev = SlotEvaluation {
            slot: slot.to_string(),
            score,
            badge: if score >= 5.0 { "UPGRADE".into() } else { "VENDOR".into() },
            ..Default::default()
        };
        ev.tier_report = Some(crate::types::UpgradeTierReport {
            net_score: score,
            label: ev.badge.clone(),
            ..Default::default()
        });
        ComparisonResult {
            ok: true,
            candidate_raw: raw.to_string(),
            item_header: crate::types::ItemHeader {
                name: name.to_string(),
                base: base.to_string(),
                item_class: slot.to_string(),
                rarity: "Rare".to_string(),
            },
            best_slot_index: 0,
            slots: vec![ev],
            base_craft_hint: craft_base.then(|| BaseCraftHint {
                badge: "CRAFT BASE!".to_string(),
                ilvl: 82,
                worth_crafting: true,
                ..Default::default()
            }),
            price: Some(PriceEstimate {
                ok: fair_ex > 0.0,
                fair_ex,
                quick_sell_ex: fair_ex * 0.85,
                divine_ex_rate: 100.0,
                ange_safety: (safe_floor_ex > 0.0 || sleeper).then(|| AngeSafetyInfo {
                    safe_floor_ex,
                    patient_list_ex: safe_floor_ex * 1.25,
                    is_meta_sleeper: sleeper,
                    sleeper_reasons: if sleeper {
                        vec!["+5 Spell Skills".to_string()]
                    } else {
                        Vec::new()
                    },
                    fixer_callout: None,
                }),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn dump_queue_dedup_sorting_update_price_and_40_item_cap() {
        let mut q = PriceQueueUiState::default();

        // 1. Insert 3 distinct items
        q.upsert_from_result(&mk_queue_result(
            "raw_cheap",
            "Bramble Band",
            "Ruby Ring",
            "Ring 1",
            12.0,
            20.0,
            18.0,
            false,
            false,
        ));
        q.upsert_from_result(&mk_queue_result(
            "raw_sleeper",
            "Storm Wand",
            "Siphoning Wand",
            "Weapon 1",
            -4.0,
            160.0,
            145.0,
            true,
            false,
        ));
        q.upsert_from_result(&mk_queue_result(
            "raw_base",
            "Gale Stride",
            "Satin Slippers",
            "Boots",
            4.0,
            60.0,
            55.0,
            false,
            true,
        ));
        assert_eq!(q.len(), 3);

        // 2. Deduplication by candidate_raw updates in-place (count stays 3!)
        q.upsert_from_result(&mk_queue_result(
            "raw_cheap",
            "Bramble Band",
            "Ruby Ring",
            "Ring 1",
            15.0,
            30.0,
            28.0,
            false,
            false,
        ));
        assert_eq!(q.len(), 3);

        // 3. Async update_price refreshes Safe Ange floor & sleeper state
        let updated = q.update_price(
            "raw_base",
            &PriceEstimate {
                ok: true,
                fair_ex: 85.0,
                divine_ex_rate: 100.0,
                ange_safety: Some(AngeSafetyInfo {
                    safe_floor_ex: 78.0,
                    patient_list_ex: 95.0,
                    is_meta_sleeper: false,
                    sleeper_reasons: Vec::new(),
                    fixer_callout: None,
                }),
                ..Default::default()
            },
        );
        assert!(updated);

        // 4. Sort by SafePrice: Storm Wand (145) > Gale Stride (78) > Bramble Band (28)
        q.sort = DumpQueueSort::SafePrice;
        let by_price: Vec<&str> = q.sorted_entries().iter().map(|e| e.item_name.as_str()).collect();
        assert_eq!(by_price, vec!["Storm Wand", "Gale Stride", "Bramble Band"]);

        // 5. Sort by Upgrade: Bramble Band (15) > Gale Stride (4) > Storm Wand (-4)
        q.sort = DumpQueueSort::Upgrade;
        let by_upg: Vec<&str> = q.sorted_entries().iter().map(|e| e.item_name.as_str()).collect();
        assert_eq!(by_upg, vec!["Bramble Band", "Gale Stride", "Storm Wand"]);

        // 6. Sort by CraftBase: Gale Stride (craft base) > Storm Wand (sleeper) > Bramble Band
        q.sort = DumpQueueSort::CraftBase;
        let by_base: Vec<&str> = q.sorted_entries().iter().map(|e| e.item_name.as_str()).collect();
        assert_eq!(by_base, vec!["Gale Stride", "Storm Wand", "Bramble Band"]);

        // 7. 40-item cap evicts oldest entries cleanly
        for i in 0..50 {
            q.upsert_from_result(&mk_queue_result(
                &format!("raw_bulk_{i}"),
                &format!("Bulk Item {i}"),
                "Ruby Ring",
                "Ring 1",
                1.0,
                10.0 + i as f64,
                9.0 + i as f64,
                false,
                false,
            ));
        }
        assert_eq!(q.len(), DUMP_QUEUE_CAP);
        assert!(q.entries.iter().any(|e| e.candidate_raw == "raw_bulk_49"));
        assert!(!q.entries.iter().any(|e| e.candidate_raw == "raw_bulk_0"));
    }

    #[test]
    fn ange_copy_price_formats_clean_numeric_strings_and_never_undercuts() {
        assert_eq!(
            format_ange_copy_price(140.0, 100.0),
            ("1.4".to_string(), "1.4 Div".to_string())
        );
        assert_eq!(
            format_ange_copy_price(141.0, 100.0),
            ("1.5".to_string(), "1.5 Div".to_string())
        );
        assert_eq!(
            format_ange_copy_price(200.0, 100.0),
            ("2".to_string(), "2 Div".to_string())
        );
        assert_eq!(
            format_ange_copy_price(204.0, 100.0),
            ("2.1".to_string(), "2.1 Div".to_string())
        );
        assert_eq!(
            format_ange_copy_price(45.0, 100.0),
            ("45".to_string(), "45 Ex".to_string())
        );
        assert_eq!(
            format_ange_copy_price(45.2, 100.0),
            ("46".to_string(), "46 Ex".to_string())
        );
        assert_eq!(
            format_ange_copy_price(3.5, 100.0),
            ("3.5".to_string(), "3.5 Ex".to_string())
        );
        assert_eq!(
            format_ange_copy_price(3.51, 100.0),
            ("3.6".to_string(), "3.6 Ex".to_string())
        );
        assert_eq!(
            format_ange_copy_price(0.5, 100.0),
            ("0.5".to_string(), "0.5 Ex".to_string())
        );
        assert_eq!(
            format_ange_copy_price(0.511, 100.0),
            ("0.52".to_string(), "0.52 Ex".to_string())
        );
        assert_eq!(
            format_ange_copy_price(f64::NAN, 100.0),
            ("0".to_string(), "0 Ex".to_string())
        );
    }

    #[test]
    fn dump_queue_keeps_loading_price_only_items_and_upserts_late_updates() {
        let mut q = PriceQueueUiState::default();

        // Loading price_only item (ok=false, loading=true) MUST NOT be dropped
        let loading_only = ComparisonResult {
            ok: false,
            price_only: true,
            candidate_raw: "raw_price_only_loading".to_string(),
            price: Some(PriceEstimate {
                ok: false,
                loading: true,
                item_name: "Astramentis".to_string(),
                base_name: "Stellar Amulet".to_string(),
                ..Default::default()
            }),
            ..Default::default()
        };
        q.upsert_from_result(&loading_only);
        assert_eq!(q.len(), 1);
        assert_eq!(q.entries[0].item_name, "Astramentis");
        assert_eq!(q.entries[0].effective_safe_ex(), 0.0);

        // Async PriceUpdate fills in Safe Ange floor
        assert!(q.update_price(
            "raw_price_only_loading",
            &PriceEstimate {
                ok: true,
                loading: false,
                fair_ex: 500.0,
                divine_ex_rate: 100.0,
                ange_safety: Some(AngeSafetyInfo {
                    safe_floor_ex: 460.0,
                    patient_list_ex: 550.0,
                    is_meta_sleeper: false,
                    sleeper_reasons: Vec::new(),
                    fixer_callout: None,
                }),
                ..Default::default()
            },
        ));
        assert_eq!(q.entries[0].effective_safe_ex(), 460.0);

        // update_price ignores unknown loading placeholder, but upserts a final ok valuation
        assert!(!q.update_price(
            "raw_unknown_loading",
            &PriceEstimate {
                ok: true,
                loading: true,
                fair_ex: 50.0,
                ..Default::default()
            },
        ));
        assert_eq!(q.len(), 1);

        assert!(q.update_price(
            "raw_late_arrival",
            &PriceEstimate {
                ok: true,
                loading: false,
                item_name: "Headhunter".to_string(),
                base_name: "Heavy Belt".to_string(),
                fair_ex: 1200.0,
                divine_ex_rate: 100.0,
                ange_safety: Some(AngeSafetyInfo {
                    safe_floor_ex: 1150.0,
                    patient_list_ex: 1300.0,
                    is_meta_sleeper: true,
                    sleeper_reasons: vec!["Chase Unique".to_string()],
                    fixer_callout: None,
                }),
                ..Default::default()
            },
        ));
        assert_eq!(q.len(), 2);
        assert_eq!(q.entries[1].item_name, "Headhunter");
        assert_eq!(q.entries[1].effective_safe_ex(), 1150.0);
        assert!(q.entries[1].is_sleeper);
    }

    #[test]
    fn cheapest_breakage_fix_prefers_solves_all_then_lowest_cost() {
        let fixes = vec![
            AutoFixOption {
                label: "Partial cheap rune".into(),
                estimated_ex: 2.0,
                solves_all: false,
                detail: String::new(),
            },
            AutoFixOption {
                label: "Full expensive fix".into(),
                estimated_ex: 30.0,
                solves_all: true,
                detail: String::new(),
            },
            AutoFixOption {
                label: "Full cheap fix".into(),
                estimated_ex: 6.0,
                solves_all: true,
                detail: String::new(),
            },
        ];
        assert_eq!(
            cheapest_breakage_fix(&fixes).map(|f| f.label.as_str()),
            Some("Full cheap fix")
        );
    }

    #[test]
    fn breakage_header_deduplicates_summary_and_omits_redundant_free() {
        let brk = BuildBreakageReport {
            has_hard_break: true,
            summary: "-93 Int · Fix: Respec 2 nodes (gold only)".to_string(),
            issues: vec![crate::types::BreakageIssue {
                kind: "attr".into(),
                severity: "hard".into(),
                label: "-93 Int".into(),
                detail: "Below gem requirement".into(),
            }],
            fixes: vec![AutoFixOption {
                label: "Swap 2 travel nodes to INT (gold only)".into(),
                estimated_ex: 0.0,
                solves_all: true,
                detail: String::new(),
            }],
        };
        assert_eq!(format_breakage_header_text(&brk), "✕ BREAKS: -93 Int");
        assert_eq!(
            format_breakage_fix_text(&brk.fixes[0], 100.0),
            "↳ Fix: Swap 2 travel nodes to INT (gold only)"
        );

        let soft_brk = BuildBreakageReport {
            has_hard_break: false,
            summary: "Cold Res 68%".into(),
            issues: vec![crate::types::BreakageIssue {
                kind: "resist".into(),
                severity: "soft".into(),
                label: "Cold Res 68%".into(),
                detail: String::new(),
            }],
            fixes: vec![AutoFixOption {
                label: "Socket Glacial Rune".into(),
                estimated_ex: 3.0,
                solves_all: true,
                detail: String::new(),
            }],
        };
        assert_eq!(format_breakage_header_text(&soft_brk), "! BREAKS: Cold Res 68%");
        assert_eq!(
            format_breakage_fix_text(&soft_brk.fixes[0], 100.0),
            "↳ Fix: Socket Glacial Rune (~3 Ex)"
        );
    }
}
