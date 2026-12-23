use crate::pob::archetypes::{
    BuildArchetypeReport, ComboState, ItemDemandReport, OptimizationTip, human_affix_label,
};
use crate::pob::tiering;
use crate::types::{
    ComparableListing, ComparisonResult, PriceEstimate, PriceFilterSpec, PriceQueryOptions,
    RankedAffix, SlotEvaluation, StatDeltas, WaystoneReport,
};
use crate::ui::OverlayUi;
use crate::ui::assets::{
    ICON_FIXER_WARN, ICON_MERCHANT, ICON_PRICE, ICON_SYNC, ICON_TRADE_EXT, currency_orb_widget,
    icon_button, icon_widget,
};
use crate::ui::format::{
    add_table_row, clean_zero, diff_cls, drops_res_cap, fmt_diff, fmt_inf, fmt_num, fmt_pct,
    fmt_signed, format_age_hours, format_price_alt, format_price_ex, has_price_spread,
    is_sell_callout_threshold, key_changes, make_kpi, new_table_grid, res_cap, rule,
    section_header, wrap_scroll,
};
use gtk4::glib;
use gtk4::prelude::*;
use gtk4::{
    Align, Box as GtkBox, Button, Entry, EventControllerFocus, FlowBox, Grid, Label, Orientation,
    PolicyType, ProgressBar, ScrolledWindow, SelectionMode,
};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

pub(crate) fn build_hero_kpis(container: &GtkBox, eval: &SlotEvaluation) {
    let d = &eval.deltas;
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
    container.append(&make_kpi(
        dps_lbl,
        &dps_val,
        &format!("{} → {}", fmt_num(old_v), fmt_num(new_v)),
        dps_tone,
        true,
    ));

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
    container.append(&make_kpi("EFF. HP", &ehp_val, &ehp_sub, ehp_tone, false));

    // 3. Worst Max Hit KPI
    let wm_diff = d.new_worst_max_hit - d.old_worst_max_hit;
    let wm_tone = if wm_diff > 10.0 {
        "pos"
    } else if wm_diff < -10.0 {
        "neg"
    } else {
        ""
    };
    container.append(&make_kpi(
        "MAX HIT",
        &fmt_diff(wm_diff, "", None),
        &format!(
            "{} → {}",
            fmt_num(d.old_worst_max_hit),
            fmt_num(d.new_worst_max_hit)
        ),
        wm_tone,
        false,
    ));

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
    container.append(&make_kpi(r_lbl, &r_val, &r_sub, r_tone, false));
}

pub(crate) fn build_waystone_kpis(container: &GtkBox, ws: &WaystoneReport) {
    let bricks = ws.mods.iter().filter(|m| m.severity == "brick").count();
    let warns = ws.mods.iter().filter(|m| m.severity == "warn").count();

    container.append(&make_kpi(
        "TIER",
        &format!("T{}", ws.tier),
        &format!("Area Lv {}", ws.area_level),
        "",
        true,
    ));
    container.append(&make_kpi(
        "ITEM RARITY",
        &format!("+{}%", ws.item_rarity_pct),
        &format!("Drop +{}%", ws.waystone_drop_pct),
        if ws.item_rarity_pct >= 80 { "pos" } else { "" },
        false,
    ));
    container.append(&make_kpi(
        "PACK SIZE",
        &format!("+{}%", ws.pack_size_pct),
        "monster packs",
        if ws.pack_size_pct >= 25 { "pos" } else { "" },
        false,
    ));
    let (bw_sub, bw_tone) = if bricks > 0 {
        ("brick mods", "neg")
    } else if warns > 0 {
        ("caution mods", "warn")
    } else {
        ("clean map", "pos")
    };
    container.append(&make_kpi(
        "BRICKS / WARNS",
        &format!("{bricks} / {warns}"),
        bw_sub,
        bw_tone,
        false,
    ));
}

fn append_affix_rows(abox: &GtkBox, affixes: &[RankedAffix], limit: Option<usize>) {
    let iter_len = limit.map_or(affixes.len(), |n| n.min(affixes.len()));
    for af in &affixes[..iter_len] {
        let tier_cls = format!("tier-{}", af.tier);
        let row_w = GtkBox::new(Orientation::Horizontal, 6);
        row_w.add_css_class("affix-row");
        row_w.add_css_class(&tier_cls);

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

        if let Some(t) = af.mod_tier {
            let tier_l = Label::new(Some(&format!("T{t}")));
            tier_l.add_css_class("affix-tier");
            tier_l.add_css_class(&tier_cls);
            if let Some(c) = side_cls {
                tier_l.add_css_class(c);
            }
            tier_l.set_xalign(0.0);
            tier_l.set_valign(Align::Center);
            row_w.append(&tier_l);
        }

        let txt_l = Label::new(Some(&af.text));
        txt_l.add_css_class("affix-text");
        txt_l.add_css_class(&tier_cls);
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
            tag_l.add_css_class(&tier_cls);
            tag_l.set_valign(Align::Center);
            row_w.append(&tag_l);
        }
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
    if demand.features.primary_role.is_empty() {
        format!("{pct_s} Ladder · {count} {b_word}")
    } else {
        format!(
            "{pct_s} Ladder · {count} {b_word} · {}",
            demand.features.primary_role
        )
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

fn format_buyer_affix_tags(matched: &[String]) -> String {
    if matched.is_empty() {
        return String::new();
    }
    let items: Vec<&str> = matched
        .iter()
        .take(2)
        .map(|a| {
            a.strip_prefix("Unique: ")
                .unwrap_or_else(|| human_affix_label(a))
        })
        .collect();
    format!("[{}]", items.join(", "))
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

fn build_meta_demand_tooltip(demand: &ItemDemandReport) -> String {
    let mut lines = vec![format!(
        "Cross-build meta demand ({} ladder, role: {})",
        format_meta_share_pct(demand.features.meta_demand_share * 100.0),
        demand.features.primary_role
    )];
    for m in demand.matches.iter().take(4) {
        let affixes: Vec<&str> = m
            .matched_affixes
            .iter()
            .take(4)
            .map(|a| {
                a.strip_prefix("Unique: ")
                    .unwrap_or_else(|| human_affix_label(a))
            })
            .collect();
        lines.push(format!(
            "• {} ({}, {:.1}% meta) — {:.0}% fit [{}]",
            m.archetype_name,
            m.ascendancy,
            m.meta_share_pct,
            m.fit_score * 100.0,
            affixes.join(", ")
        ));
    }
    lines.join("\n")
}

pub(crate) fn build_meta_demand_strip(body: &GtkBox, demand: &ItemDemandReport, decision: &str) {
    let is_enabler = demand.features.combo_enabler_score >= 0.72;
    let cross_build_callout = matches!(decision, "bad" | "unusable")
        && (is_enabler || demand.features.meta_demand_share >= 0.15);

    let box_w = GtkBox::new(Orientation::Vertical, 2);
    box_w.add_css_class("meta-demand-box");
    if is_enabler || cross_build_callout {
        box_w.add_css_class("meta-enabler");
    }

    let mut tip = build_meta_demand_tooltip(demand);
    if cross_build_callout {
        tip.push_str("\nNot an upgrade for your build, but sought by other meta builds!");
    }
    box_w.set_tooltip_text(Some(&tip));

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
            format!("{:.0}% {tags}", m.fit_score * 100.0)
        };
        let fit_lbl = Label::new(Some(&fit_txt));
        fit_lbl.add_css_class("meta-buyer-fit");
        fit_lbl.set_xalign(1.0);
        fit_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        fit_lbl.set_max_width_chars(18);
        row.append(&fit_lbl);

        box_w.append(&row);
    }

    body.append(&box_w);
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_summary_body(
    body: &GtkBox,
    eval: &SlotEvaluation,
    item_demand: Option<&ItemDemandReport>,
    sell_decision: Option<&str>,
    price: Option<&PriceEstimate>,
    sell_threshold_ex: f64,
    sell_hint: Option<&str>,
    compact: bool,
    ui: OverlayUi,
) {
    // 1. One-line takeaway (the headline advice)
    if let Some(first) = eval.advice.first() {
        let l = Label::new(Some(&format!("›  {first}")));
        l.set_xalign(0.0);
        l.set_wrap(true);
        l.set_max_width_chars(64);
        l.add_css_class("takeaway");
        body.append(&l);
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
            chip.set_tooltip_text(Some(&format!(
                "{name} ({}, {}): {}",
                ax.grade,
                fmt_signed(ax.score, 1, 0.05, ""),
                ax.summary
            )));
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
            ml.set_tooltip_text(Some(&format!(
                "Build archetype: {} | Slot leverage: {:.0}% | Weakest vector: {}",
                tr.archetype, tr.slot_leverage_pct, tr.weakest_vector
            )));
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
            if let Some(f) = eval.upgrade_focus.as_ref() {
                fl.set_tooltip_text(Some(&f.summary));
            }
            astrip.append(&fl);
        }

        if tr.mana_warning {
            let mw = Label::new(Some("⚠ Mana loop deficit: skill mana cost exceeds regen+leech"));
            mw.add_css_class("axis-mana-warn");
            mw.set_xalign(0.0);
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
        fl.set_tooltip_text(Some(&f.summary));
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
        if let Some(h) = sell_hint.filter(|s| !s.is_empty()) {
            sbox.set_tooltip_text(Some(h));
        }

        let orb = currency_orb_widget(p.fair_ex, p.divine_ex_rate, 20);
        orb.set_valign(Align::Center);
        sbox.append(&orb);
        if has_warn {
            let w = icon_widget(ICON_FIXER_WARN, 13);
            w.set_valign(Align::Center);
            w.set_tooltip_text(Some("Suspected price-fixer listings were filtered"));
            sbox.append(&w);
        }

        let sl = Label::new(Some(&format!("SELL! Worth {val_str} — don't vendor")));
        sl.set_xalign(0.0);
        sl.set_hexpand(true);
        sl.set_wrap(true);
        sl.set_max_width_chars(48);
        sl.add_css_class("price-sell-text");
        sbox.append(&sl);

        let inspect_btn = icon_button(ICON_PRICE, 12, "Price →");
        inspect_btn.add_css_class("hdr-btn");
        inspect_btn.add_css_class("price-sell-btn");
        inspect_btn.set_valign(Align::Center);
        inspect_btn.set_tooltip_text(Some("Pin HUD and inspect market comps & filters"));
        inspect_btn.connect_clicked(move |_| ui.open_price_tab_pinned());
        sbox.append(&inspect_btn);

        body.append(&sbox);
    }

    if compact {
        return;
    }

    // 3. Key changes: 2-column, max 6, colored by direction only
    let changes = key_changes(&eval.deltas);
    if !changes.is_empty() {
        body.append(&section_header("KEY CHANGES"));
        let g = Grid::new();
        g.set_column_homogeneous(true);
        g.set_column_spacing(18);
        g.set_row_spacing(1);
        for (i, (name, val, tone)) in changes.iter().take(6).enumerate() {
            let pair = GtkBox::new(Orientation::Horizontal, 6);
            let n = Label::new(Some(name));
            n.set_xalign(0.0);
            n.set_hexpand(true);
            n.add_css_class("chg-name");
            let v = Label::new(Some(val));
            v.set_xalign(1.0);
            v.add_css_class("chg-val");
            v.add_css_class(tone);
            pair.append(&n);
            pair.append(&v);
            g.attach(&pair, (i % 2) as i32, (i / 2) as i32, 1, 1);
        }
        body.append(&g);
    }

    // 4. Affixes ranked by importance (PoE rarity language)
    if !eval.ranked_affixes.is_empty() {
        body.append(&section_header("AFFIXES  ·  BY IMPORTANCE"));
        let abox = GtkBox::new(Orientation::Vertical, 1);
        append_affix_rows(&abox, &eval.ranked_affixes, Some(9));
        if eval.ranked_affixes.len() > 9 {
            let more = eval.ranked_affixes.len() - 9;
            let ml = Label::new(Some(&format!("+{more} more affixes in Breakdown")));
            ml.set_xalign(0.0);
            ml.add_css_class("affix-more");
            abox.append(&ml);
        }
        body.append(&abox);
    }

    // 4b. Cross-Build Meta Demand Strip (highlights combo-enablers & multi-build buyers)
    if let Some(demand) = item_demand.filter(|d| should_show_meta_demand(d)) {
        build_meta_demand_strip(body, demand, eval.decision.as_str());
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
        body.append(&gbox);
    }
}

pub(crate) fn build_waystone_body(body: &GtkBox, ws: &WaystoneReport, compact: bool) {
    if !ws.summary.is_empty() {
        let l = Label::new(Some(&format!("›  {}", ws.summary)));
        l.set_xalign(0.0);
        l.set_wrap(true);
        l.set_max_width_chars(64);
        l.add_css_class("takeaway");
        body.append(&l);
    }
    if compact {
        return;
    }

    let inner = GtkBox::new(Orientation::Vertical, 3);
    inner.append(&section_header("WAYSTONE MODS  ·  RISK ANALYSIS"));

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

            mbox.append(&row);
        }
        inner.append(&mbox);
    }

    wrap_scroll(body, &inner);
}

pub(crate) fn build_breakdown_body(body: &GtkBox, res: &ComparisonResult, eval: &SlotEvaluation) {
    let inner = GtkBox::new(Orientation::Vertical, 3);
    build_breakdown_tables(&inner, res, eval);
    if !eval.ranked_affixes.is_empty() {
        inner.append(&section_header("ALL AFFIXES"));
        let abox = GtkBox::new(Orientation::Vertical, 1);
        append_affix_rows(&abox, &eval.ranked_affixes, None);
        inner.append(&abox);
    }
    if !eval.advice.is_empty() {
        inner.append(&section_header("NOTES"));
        let abox = GtkBox::new(Orientation::Vertical, 2);
        abox.add_css_class("advice-box");
        for tip in &eval.advice {
            let l = Label::new(Some(&format!("•  {tip}")));
            l.set_xalign(0.0);
            l.set_wrap(true);
            l.set_max_width_chars(64);
            l.add_css_class("advice-text");
            abox.append(&l);
        }
        inner.append(&abox);
    }
    wrap_scroll(body, &inner);
}

fn build_breakdown_tables(body: &GtkBox, res: &ComparisonResult, eval: &SlotEvaluation) {
    let d = &eval.deltas;

    // Skills & Combo Table
    if !eval.skills.is_empty() {
        body.append(&section_header("SKILLS & COMBO DPS"));

        let box_w = GtkBox::new(Orientation::Vertical, 0);
        box_w.add_css_class("table-box");
        let g = new_table_grid();
        let mut row = 1;

        for sk in eval.skills.iter().take(5) {
            let label = if sk.is_main {
                format!("★ {}", sk.name)
            } else {
                sk.name.clone()
            };
            let cls = if sk.is_main { "main-skill" } else { "" };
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
            add_table_row(
                &g,
                row,
                &label,
                cls,
                &fmt_num(sk.base_dps),
                &fmt_num(sk.new_dps),
                &d_txt,
                d_cls,
            );
            row += 1;

            // Show significant DoT (Ignite / Bleed / Poison) sub-row
            if sk.base_dot_dps.max(sk.new_dot_dps) >= 5.0
                && (sk.new_dot_dps - sk.base_dot_dps).abs() >= 1.0
            {
                let dot_d = sk.new_dot_dps - sk.base_dot_dps;
                add_table_row(
                    &g,
                    row,
                    "  ↳ DoT / Ailment",
                    "",
                    &fmt_num(sk.base_dot_dps),
                    &fmt_num(sk.new_dot_dps),
                    &fmt_diff(dot_d, "", None),
                    diff_cls(dot_d, 0.5),
                );
                row += 1;
            }
        }

        if eval.skills.len() > 1 && (d.rotation_old_dps > 0.0 || d.rotation_new_dps > 0.0) {
            add_table_row(
                &g,
                row,
                "Σ Combo Total",
                "combo-row",
                &fmt_num(d.rotation_old_dps),
                &fmt_num(d.rotation_new_dps),
                &fmt_diff(d.rotation_dps_delta, "", Some(d.rotation_dps_pct)),
                diff_cls(d.rotation_dps_delta, 0.05),
            );
            row += 1;
        }

        // Key offensive secondary changes
        let hit_d = d.new_hit_chance - d.old_hit_chance;
        if hit_d.abs() >= 0.5 || (d.old_hit_chance > 0.0 && d.old_hit_chance < 85.0) {
            add_table_row(
                &g,
                row,
                "Hit Chance",
                "",
                &format!("{:.0}%", d.old_hit_chance),
                &format!("{:.0}%", d.new_hit_chance),
                &fmt_diff(hit_d, "%", None),
                if hit_d < -0.5 {
                    "diff-neg"
                } else if d.new_hit_chance < 80.0 && hit_d <= 0.0 {
                    "diff-warn"
                } else {
                    diff_cls(hit_d, 0.5)
                },
            );
            row += 1;
        }
        let spd_d = d.new_speed - d.old_speed;
        if spd_d.abs() >= 0.02 {
            add_table_row(
                &g,
                row,
                "Attack / Cast Rate",
                "",
                &format!("{:.2}/s", d.old_speed),
                &format!("{:.2}/s", d.new_speed),
                &fmt_signed(spd_d, 2, 0.005, "/s"),
                diff_cls(spd_d, 0.01),
            );
            row += 1;
        }
        let crit_d = d.new_crit - d.old_crit;
        if crit_d.abs() >= 0.2 {
            add_table_row(
                &g,
                row,
                "Crit Chance",
                "",
                &format!("{:.1}%", d.old_crit),
                &format!("{:.1}%", d.new_crit),
                &fmt_signed(crit_d, 1, 0.05, "%"),
                diff_cls(crit_d, 0.1),
            );
            row += 1;
        }
        let cm_d = d.new_crit_multi - d.old_crit_multi;
        if cm_d.abs() >= 1.0 {
            add_table_row(
                &g,
                row,
                "Crit Damage",
                "",
                &format!("{:.0}%", d.old_crit_multi),
                &format!("{:.0}%", d.new_crit_multi),
                &fmt_signed(cm_d, 0, 0.5, "%"),
                diff_cls(cm_d, 0.5),
            );
        }

        box_w.append(&g);
        body.append(&box_w);
    }

    // Defenses, Resists & Pinned Build Stats Table
    body.append(&section_header("DEFENSES, RESISTS & KEY STATS"));

    let dbox = GtkBox::new(Orientation::Vertical, 0);
    dbox.add_css_class("table-box");
    let dg = new_table_grid();
    let mut r = 1;

    let pinned = &res.pinned_stats;
    let is_pinned = |k: &str| pinned.iter().any(|p| p.eq_ignore_ascii_case(k));

    // Life (Core Rare Gold)
    add_table_row(
        &dg,
        r,
        "Max Life",
        if d.life.abs() >= 30.0 { "poe-unique" } else { "poe-rare" },
        &fmt_num(d.old_life),
        &fmt_num(d.new_life),
        &fmt_diff(d.life, "", None),
        diff_cls(d.life, 0.5),
    );
    r += 1;

    if d.es.abs() >= 1.0 || d.new_es > 0.0 || is_pinned("es") {
        add_table_row(
            &dg,
            r,
            "Energy Shield",
            if is_pinned("es") { "poe-unique" } else { "poe-rare" },
            &fmt_num(d.old_es),
            &fmt_num(d.new_es),
            &fmt_diff(d.es, "", None),
            diff_cls(d.es, 0.5),
        );
        r += 1;
    }

    if d.spirit.abs() >= 1.0 || (is_pinned("spirit") && d.new_spirit > 0.0) {
        add_table_row(
            &dg,
            r,
            "Spirit (Unres)",
            if is_pinned("spirit") || d.spirit.abs() >= 20.0 {
                "poe-unique"
            } else {
                "poe-rare"
            },
            &format!("{:.0} ({:.0})", d.old_spirit, d.old_spirit_unreserved),
            &format!("{:.0} ({:.0})", d.new_spirit, d.new_spirit_unreserved),
            &fmt_diff(d.spirit, "", None),
            if d.new_spirit_unreserved < 0.0 {
                "diff-neg"
            } else {
                diff_cls(d.spirit, 0.5)
            },
        );
        r += 1;
    }

    // Phys & Ele Max Hits
    let pm_d = d.new_phys_max - d.old_phys_max;
    if pm_d.abs() >= 1.0 {
        add_table_row(
            &dg,
            r,
            "Phys Max Hit",
            "poe-rare",
            &fmt_num(d.old_phys_max),
            &fmt_num(d.new_phys_max),
            &fmt_diff(pm_d, "", None),
            diff_cls(pm_d, 0.5),
        );
        r += 1;
    }
    let em_d = d.new_ele_max - d.old_ele_max;
    if em_d.abs() >= 1.0 {
        add_table_row(
            &dg,
            r,
            "Ele Max Hit (min)",
            "poe-rare",
            &fmt_num(d.old_ele_max),
            &fmt_num(d.new_ele_max),
            &fmt_diff(em_d, "", None),
            diff_cls(em_d, 0.5),
        );
        r += 1;
    }

    // Armour & Armour-vs-Ele
    if d.armour.abs() >= 1.0 || is_pinned("armour") {
        add_table_row(
            &dg,
            r,
            "Armour (PDR)",
            if is_pinned("armour") { "poe-unique" } else { "poe-rare" },
            &format!("{} ({:.0}%)", fmt_num(d.old_armour), d.old_pdr),
            &format!("{} ({:.0}%)", fmt_num(d.new_armour), d.new_pdr),
            &fmt_diff(d.armour, "", None),
            diff_cls(d.armour, 0.5),
        );
        r += 1;
    }
    let ea_d = d.new_ele_armour - d.old_ele_armour;
    if ea_d.abs() >= 1.0 || (is_pinned("ele_armour") && d.new_ele_armour > 0.0) {
        add_table_row(
            &dg,
            r,
            "Armour vs Ele",
            "poe-unique",
            &fmt_num(d.old_ele_armour),
            &fmt_num(d.new_ele_armour),
            &fmt_diff(ea_d, "", None),
            diff_cls(ea_d, 0.5),
        );
        r += 1;
    }
    if d.evasion.abs() >= 1.0 {
        add_table_row(
            &dg,
            r,
            "Evasion",
            "poe-magic",
            &fmt_num(d.old_evasion),
            &fmt_num(d.new_evasion),
            &fmt_diff(d.evasion, "", None),
            diff_cls(d.evasion, 0.5),
        );
        r += 1;
    }
    if d.block.abs() >= 0.5 || (is_pinned("block") && d.new_block > 0.0) {
        add_table_row(
            &dg,
            r,
            "Block Chance",
            if is_pinned("block") { "poe-unique" } else { "poe-rare" },
            &format!("{:.0}%", d.old_block),
            &format!("{:.0}%", d.new_block),
            &fmt_diff(d.block, "%", None),
            diff_cls(d.block, 0.5),
        );
        r += 1;
    }
    let def_d = d.new_deflect_chance - d.old_deflect_chance;
    if def_d.abs() >= 0.5 {
        add_table_row(
            &dg,
            r,
            "Deflect Chance",
            "poe-magic",
            &format!("{:.0}%", d.old_deflect_chance),
            &format!("{:.0}%", d.new_deflect_chance),
            &fmt_diff(def_d, "%", None),
            diff_cls(def_d, 0.5),
        );
        r += 1;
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
            add_table_row(
                &dg,
                r,
                lbl,
                if drops || (ov < old_cap && dv >= 20.0) {
                    "poe-unique"
                } else {
                    "poe-rare"
                },
                &format!("{ov:.0}%"),
                &new_s,
                &diff_s,
                if drops { "diff-warn" } else { diff_cls(dv, 0.5) },
            );
            r += 1;
        }
    }

    // Move Speed / Light Radius / Rarity
    if d.move_speed_pct.abs() >= 0.5 {
        add_table_row(
            &dg,
            r,
            "Move Speed",
            "poe-unique",
            &fmt_signed(d.old_ms_pct, 0, 0.5, "%"),
            &fmt_signed(d.new_ms_pct, 0, 0.5, "%"),
            &fmt_diff(d.move_speed_pct, "%", None),
            diff_cls(d.move_speed_pct, 0.5),
        );
        r += 1;
    }
    if d.light_radius_pct.abs() >= 0.5 || is_pinned("light_radius") {
        add_table_row(
            &dg,
            r,
            "Light Radius",
            if is_pinned("light_radius") {
                "poe-unique"
            } else {
                "poe-magic"
            },
            &format!("{:.0}%", d.old_light_radius_pct),
            &format!("{:.0}%", d.new_light_radius_pct),
            &fmt_diff(d.light_radius_pct, "%", None),
            diff_cls(d.light_radius_pct, 0.5),
        );
        r += 1;
    }
    let rar_d = d.new_rarity_pct - d.old_rarity_pct;
    if rar_d.abs() >= 1.0 {
        add_table_row(
            &dg,
            r,
            "Item Rarity",
            "poe-rare",
            &format!("{:.0}%", d.old_rarity_pct),
            &format!("{:.0}%", d.new_rarity_pct),
            &fmt_diff(rar_d, "%", None),
            diff_cls(rar_d, 0.5),
        );
        r += 1;
    }

    // Sustain changes
    let lr_d = d.new_life_regen - d.old_life_regen;
    if lr_d.abs() >= 1.0 {
        add_table_row(
            &dg,
            r,
            "Life Regen",
            "poe-magic",
            &format!("{:.1}/s", d.old_life_regen),
            &format!("{:.1}/s", d.new_life_regen),
            &fmt_signed(lr_d, 1, 0.05, "/s"),
            diff_cls(lr_d, 0.5),
        );
        r += 1;
    }
    let ll_d = d.new_life_leech - d.old_life_leech;
    if ll_d.abs() >= 1.0 {
        add_table_row(
            &dg,
            r,
            "Life Leech",
            "poe-magic",
            &format!("{:.1}/s", d.old_life_leech),
            &format!("{:.1}/s", d.new_life_leech),
            &fmt_signed(ll_d, 1, 0.05, "/s"),
            diff_cls(ll_d, 0.5),
        );
        r += 1;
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
            add_table_row(
                &dg,
                r,
                lbl,
                if breaks { "poe-unique" } else { "poe-magic" },
                &format!("{ov:.0}"),
                &format!("{nv:.0}"),
                &diff_s,
                if breaks { "diff-neg" } else { diff_cls(dv, 0.5) },
            );
            r += 1;
        }
    }

    dbox.append(&dg);
    body.append(&dbox);
}

fn add_pob_section(
    container: &GtkBox,
    title: &str,
    rows: Vec<(String, String, String, String, &'static str)>,
) {
    container.append(&section_header(title));

    let box_w = GtkBox::new(Orientation::Vertical, 0);
    box_w.add_css_class("table-box");
    let g = new_table_grid();
    for (i, (name, now_s, new_s, diff_s, cls)) in rows.into_iter().enumerate() {
        add_table_row(&g, (i + 1) as i32, &name, "", &now_s, &new_s, &diff_s, cls);
    }
    box_w.append(&g);
    container.append(&box_w);
}

pub(crate) fn build_full_pob_body(body: &GtkBox, eval: &SlotEvaluation) {
    let d: &StatDeltas = &eval.deltas;
    let inner = GtkBox::new(Orientation::Vertical, 6);

    // 1. Offense
    let off_rows = vec![
        (
            format!("Primary DPS ({})", d.dps_key),
            fmt_num(d.old_dps),
            fmt_num(d.new_dps),
            fmt_diff(d.dps_delta, "", Some(d.dps_pct)),
            diff_cls(d.dps_delta, 0.05),
        ),
        (
            "Combo Total DPS".into(),
            fmt_num(d.rotation_old_dps),
            fmt_num(d.rotation_new_dps),
            fmt_diff(d.rotation_dps_delta, "", Some(d.rotation_dps_pct)),
            diff_cls(d.rotation_dps_delta, 0.05),
        ),
        (
            "Average Hit".into(),
            fmt_num(d.old_avg_hit),
            fmt_num(d.new_avg_hit),
            fmt_diff(d.new_avg_hit - d.old_avg_hit, "", None),
            diff_cls(d.new_avg_hit - d.old_avg_hit, 0.1),
        ),
        (
            "Total DoT DPS".into(),
            fmt_num(d.old_dot_dps),
            fmt_num(d.new_dot_dps),
            fmt_diff(d.new_dot_dps - d.old_dot_dps, "", None),
            diff_cls(d.new_dot_dps - d.old_dot_dps, 0.1),
        ),
        (
            "Attack / Cast Rate".into(),
            format!("{:.2}/s", d.old_speed),
            format!("{:.2}/s", d.new_speed),
            fmt_signed(d.new_speed - d.old_speed, 2, 0.005, "/s"),
            diff_cls(d.new_speed - d.old_speed, 0.01),
        ),
        (
            "Hit Chance".into(),
            format!("{:.1}%", d.old_hit_chance),
            format!("{:.1}%", d.new_hit_chance),
            fmt_signed(d.new_hit_chance - d.old_hit_chance, 1, 0.05, "%"),
            diff_cls(d.new_hit_chance - d.old_hit_chance, 0.1),
        ),
        (
            "Crit Chance / Multi".into(),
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
            "Area of Effect".into(),
            format!("{:.0}%", d.old_aoe_mod),
            format!("{:.0}%", d.new_aoe_mod),
            fmt_signed(d.new_aoe_mod - d.old_aoe_mod, 0, 0.5, "%"),
            diff_cls(d.new_aoe_mod - d.old_aoe_mod, 0.5),
        ),
        (
            "Mana Cost".into(),
            format!("{:.0}", d.old_mana_cost),
            format!("{:.0}", d.new_mana_cost),
            fmt_signed(d.new_mana_cost - d.old_mana_cost, 0, 0.5, ""),
            diff_cls(d.old_mana_cost - d.new_mana_cost, 0.5),
        ),
    ];
    add_pob_section(&inner, "OFFENSE & SKILL MECHANICS", off_rows);

    // 2. Pools & Resources
    let pool_rows = vec![
        (
            "Life".into(),
            fmt_num(d.old_life),
            fmt_num(d.new_life),
            fmt_diff(d.life, "", None),
            diff_cls(d.life, 0.5),
        ),
        (
            "Energy Shield".into(),
            fmt_num(d.old_es),
            fmt_num(d.new_es),
            fmt_diff(d.es, "", None),
            diff_cls(d.es, 0.5),
        ),
        (
            "Mana".into(),
            fmt_num(d.old_mana),
            fmt_num(d.new_mana),
            fmt_diff(d.mana, "", None),
            diff_cls(d.mana, 0.5),
        ),
        (
            "Spirit (Unreserved)".into(),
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
    add_pob_section(&inner, "POOLS & RESOURCES", pool_rows);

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
    let def_rows = vec![
        (
            "Total EHP".into(),
            fmt_inf(d.old_ehp, d.old_ehp_inf),
            fmt_inf(d.new_ehp, d.new_ehp_inf),
            ehp_diff_s,
            ehp_cls,
        ),
        (
            "Phys Max Hit".into(),
            fmt_num(d.old_phys_max),
            fmt_num(d.new_phys_max),
            fmt_diff(d.new_phys_max - d.old_phys_max, "", None),
            diff_cls(d.new_phys_max - d.old_phys_max, 0.5),
        ),
        (
            "Fire Max Hit".into(),
            fmt_num(d.old_fire_max),
            fmt_num(d.new_fire_max),
            fmt_diff(d.new_fire_max - d.old_fire_max, "", None),
            diff_cls(d.new_fire_max - d.old_fire_max, 0.5),
        ),
        (
            "Cold Max Hit".into(),
            fmt_num(d.old_cold_max),
            fmt_num(d.new_cold_max),
            fmt_diff(d.new_cold_max - d.old_cold_max, "", None),
            diff_cls(d.new_cold_max - d.old_cold_max, 0.5),
        ),
        (
            "Light Max Hit".into(),
            fmt_num(d.old_light_max),
            fmt_num(d.new_light_max),
            fmt_diff(d.new_light_max - d.old_light_max, "", None),
            diff_cls(d.new_light_max - d.old_light_max, 0.5),
        ),
        (
            "Chaos Max Hit".into(),
            fmt_inf(d.old_chaos_max, d.old_chaos_max_hit_inf),
            fmt_inf(d.new_chaos_max, d.new_chaos_max_hit_inf),
            chaos_diff_s,
            chaos_cls,
        ),
        (
            "Armour (PDR)".into(),
            format!("{} ({:.0}%)", fmt_num(d.old_armour), d.old_pdr),
            format!("{} ({:.0}%)", fmt_num(d.new_armour), d.new_pdr),
            fmt_diff(d.armour, "", None),
            diff_cls(d.armour, 0.5),
        ),
        (
            "Armour vs Ele".into(),
            fmt_num(d.old_ele_armour),
            fmt_num(d.new_ele_armour),
            fmt_diff(d.new_ele_armour - d.old_ele_armour, "", None),
            diff_cls(d.new_ele_armour - d.old_ele_armour, 0.5),
        ),
        (
            "Evasion (Evade%)".into(),
            format!("{} ({:.0}%)", fmt_num(d.old_evasion), d.old_evade_chance),
            format!("{} ({:.0}%)", fmt_num(d.new_evasion), d.new_evade_chance),
            fmt_diff(d.evasion, "", None),
            diff_cls(d.evasion, 0.5),
        ),
        (
            "Block / Deflect".into(),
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
            "Stun / Ailment Thr".into(),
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
    add_pob_section(&inner, "MITIGATION, MAX HITS & THRESHOLDS", def_rows);

    // 4. Resists & Sustain
    let res_rows = vec![
        (
            "Fire Resist".into(),
            format!("{:.0}%", d.old_fire_res),
            format!("{:.0}% (+{:.0})", d.new_fire_res, d.new_fire_overcap),
            fmt_diff(d.fire_res, "%", None),
            diff_cls(d.fire_res, 0.5),
        ),
        (
            "Cold Resist".into(),
            format!("{:.0}%", d.old_cold_res),
            format!("{:.0}% (+{:.0})", d.new_cold_res, d.new_cold_overcap),
            fmt_diff(d.cold_res, "%", None),
            diff_cls(d.cold_res, 0.5),
        ),
        (
            "Lightning Resist".into(),
            format!("{:.0}%", d.old_light_res),
            format!("{:.0}% (+{:.0})", d.new_light_res, d.new_light_overcap),
            fmt_diff(d.light_res, "%", None),
            diff_cls(d.light_res, 0.5),
        ),
        (
            "Chaos Resist".into(),
            format!("{:.0}%", d.old_chaos_res),
            format!("{:.0}% (+{:.0})", d.new_chaos_res, d.new_chaos_overcap),
            fmt_diff(d.chaos_res, "%", None),
            diff_cls(d.chaos_res, 0.5),
        ),
        (
            "Life Regen / Leech".into(),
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
            "Life On Hit / Recoup".into(),
            format!("{:.1} / {:.0}%", d.old_life_on_hit, d.old_life_recoup),
            format!("{:.1} / {:.0}%", d.new_life_on_hit, d.new_life_recoup),
            fmt_signed(d.new_life_on_hit - d.old_life_on_hit, 1, 0.05, ""),
            diff_cls(d.new_life_on_hit - d.old_life_on_hit, 0.2),
        ),
        (
            "Mana Regen / Leech".into(),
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
    add_pob_section(&inner, "RESISTANCES (OVERCAP) & RECOVERY", res_rows);

    // 5. Attributes & Utility
    let util_rows = vec![
        (
            "Strength (Req)".into(),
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
            "Dexterity (Req)".into(),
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
            "Intelligence (Req)".into(),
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
            "Move Speed".into(),
            fmt_signed(d.old_ms_pct, 0, 0.5, "%"),
            fmt_signed(d.new_ms_pct, 0, 0.5, "%"),
            fmt_diff(d.move_speed_pct, "%", None),
            diff_cls(d.move_speed_pct, 0.5),
        ),
        (
            "Light Radius".into(),
            format!("{:.0}%", d.old_light_radius_pct),
            format!("{:.0}%", d.new_light_radius_pct),
            fmt_diff(d.light_radius_pct, "%", None),
            diff_cls(d.light_radius_pct, 0.5),
        ),
        (
            "Item Rarity".into(),
            format!("{:.0}%", d.old_rarity_pct),
            format!("{:.0}%", d.new_rarity_pct),
            fmt_diff(d.new_rarity_pct - d.old_rarity_pct, "%", None),
            diff_cls(d.new_rarity_pct - d.old_rarity_pct, 0.5),
        ),
        (
            "Presence Radius".into(),
            format!("{:.1}m", d.old_presence_m),
            format!("{:.1}m", d.new_presence_m),
            fmt_signed(d.new_presence_m - d.old_presence_m, 1, 0.05, "m"),
            diff_cls(d.new_presence_m - d.old_presence_m, 0.1),
        ),
    ];
    add_pob_section(&inner, "ATTRIBUTES & UTILITY", util_rows);
    wrap_scroll(body, &inner);
}

fn append_optimization_tip_group(inner: &GtkBox, title: &str, tips: &[OptimizationTip]) {
    if tips.is_empty() {
        return;
    }
    inner.append(&section_header(title));
    let mut ordered: Vec<&OptimizationTip> = tips.iter().collect();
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
        tbox.append(&row);
    }
    inner.append(&tbox);
}

fn build_archetype_section(inner: &GtkBox, rep: &BuildArchetypeReport) -> bool {
    let Some(primary) = &rep.primary else {
        return false;
    };

    inner.append(&section_header("DETECTED ARCHETYPE & COMBOS"));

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

    let mut btip = Vec::new();
    if !primary.matched_skills.is_empty() {
        btip.push(format!("Matched skills: {}", primary.matched_skills.join(", ")));
    }
    if !primary.matched_uniques.is_empty() {
        btip.push(format!("Key uniques: {}", primary.matched_uniques.join(", ")));
    }
    if !primary.matched_keystones.is_empty() {
        btip.push(format!("Keystones: {}", primary.matched_keystones.join(", ")));
    }
    if rep.candidates.len() > 1 {
        let alts: Vec<String> = rep
            .candidates
            .iter()
            .skip(1)
            .map(|c| format!("{} ({:.0}%)", c.name, c.confidence))
            .collect();
        btip.push(format!("Other candidates: {}", alts.join(" · ")));
    }
    if !btip.is_empty() {
        banner.set_tooltip_text(Some(&btip.join("\n")));
    }
    inner.append(&banner);

    // 2. Skill Combo Matrix
    if !rep.combos.is_empty() {
        inner.append(&section_header("SKILL COMBO MATRIX"));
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
            cbox.append(&card);
        }
        inner.append(&cbox);
    }

    // 3. Weapon Set 1 vs Set 2 Audit
    if let Some(wsa) = &rep.weapon_set_audit {
        inner.append(&section_header("WEAPON SET 1 ↔ SET 2"));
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
        inner.append(&wbox);
    }

    // 4. Stacked Optimization Tips (AoE Clear · Single-Target Boss · Defense / Sustain)
    append_optimization_tip_group(inner, "AOE CLEAR OPTIMIZATION", &rep.aoe_clear_tips);
    append_optimization_tip_group(inner, "SINGLE-TARGET BOSSING", &rep.single_target_tips);
    append_optimization_tip_group(inner, "DEFENSE & SUSTAIN", &rep.defense_sustain_tips);

    true
}

pub(crate) fn build_guide_body(
    body: &GtkBox,
    res: &ComparisonResult,
    eval: &SlotEvaluation,
    ui: OverlayUi,
) {
    let has_arch = res
        .archetype_report
        .as_ref()
        .is_some_and(|r| r.primary.is_some());
    if !has_arch && res.guide_progress.is_none() {
        let box_w = GtkBox::new(Orientation::Vertical, 4);
        box_w.add_css_class("advice-box");
        let l = Label::new(Some(
            "No build guide linked to this profile yet.\nRun: poe2-pob-overlay set-guide <maxroll / pobb.in / poe.ninja / .build / .xml>",
        ));
        l.set_xalign(0.0);
        l.set_wrap(true);
        l.add_css_class("advice-text");
        box_w.append(&l);
        body.append(&box_w);
        return;
    }

    let inner = GtkBox::new(Orientation::Vertical, 6);

    let showed_arch = res
        .archetype_report
        .as_ref()
        .is_some_and(|rep| build_archetype_section(&inner, rep));

    let Some(gp) = &res.guide_progress else {
        let hint = Label::new(Some(
            "Optional: link a build guide via poe2-pob-overlay set-guide <maxroll / pobb.in / .xml>",
        ));
        hint.set_xalign(0.0);
        hint.set_wrap(true);
        hint.set_max_width_chars(60);
        hint.add_css_class("subtitle");
        inner.append(&hint);
        wrap_scroll(body, &inner);
        return;
    };

    if showed_arch {
        inner.append(&rule());
        inner.append(&section_header("LINKED BUILD GUIDE"));
    }

    // Guide header & wrapping Stage Selector Pills (FlowBox so 6+ stages never widen HUD)
    let ghdr = Label::new(Some(&format!(
        "{} ({})  ·  Passives {}/{}",
        gp.guide_title, gp.provider, gp.allocated_in_stage, gp.total_in_stage
    )));
    ghdr.set_xalign(0.0);
    ghdr.set_wrap(true);
    ghdr.set_max_width_chars(62);
    ghdr.add_css_class("subtitle");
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

        let slots_vec: Vec<String> = res.slots.iter().map(|s| s.slot.clone()).collect();
        let raw_item = res.candidate_raw.clone();
        for (i, sname) in gp.stage_names.iter().enumerate() {
            let b = Button::with_label(sname);
            b.add_css_class("slot-tab");
            if i == gp.active_stage_index {
                b.add_css_class("active");
            }
            let ui_c = ui.clone();
            let slots_c = slots_vec.clone();
            let raw_c = raw_item.clone();
            b.connect_clicked(move |_| {
                ui_c.request_guide_stage(i, slots_c.clone(), raw_c.clone());
            });
            flow.insert(&b, -1);
        }
        inner.append(&flow);
    }

    // Current Slot Target Affixes
    if let Some(gm) = &eval.guide_match {
        inner.append(&section_header(&format!(
            "TARGET AFFIXES FOR {} ({}% MATCH)",
            eval.slot.to_uppercase(),
            gm.match_pct
        )));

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
        inner.append(&abox);
    }

    // Next Passive Nodes
    inner.append(&section_header("NEXT PASSIVE NODES TO ALLOCATE"));

    let nbox = GtkBox::new(Orientation::Vertical, 4);
    nbox.add_css_class("table-box");
    if gp.next_nodes.is_empty() {
        let done = Label::new(Some("✓ All passive nodes for this stage are allocated!"));
        done.set_xalign(0.0);
        done.add_css_class("diff-pos");
        nbox.append(&done);
    } else {
        for (i, node) in gp.next_nodes.iter().enumerate() {
            let (icon, cls) = match node.node_type.as_str() {
                "Keystone" => ("★", "node-keystone"),
                "Notable" | "Ascendancy" => ("◆", "node-notable"),
                _ => ("•", "node-small"),
            };
            let title = Label::new(Some(&format!("{}. {icon} {}", i + 1, node.name)));
            title.set_xalign(0.0);
            title.add_css_class(cls);
            nbox.append(&title);
            if !node.stats.is_empty() {
                let st = Label::new(Some(&format!("    {}", node.stats.join(" · "))));
                st.set_xalign(0.0);
                st.set_wrap(true);
                st.set_max_width_chars(60);
                st.add_css_class("node-stat");
                nbox.append(&st);
            }
        }
    }
    inner.append(&nbox);

    // Skill & Support Gem Checklist
    if !gp.skill_groups.is_empty() {
        inner.append(&section_header("SKILL & SUPPORT CHECKLIST"));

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
            skbox.append(&l);
        }
        inner.append(&skbox);
    }

    wrap_scroll(body, &inner);
}

#[derive(Clone)]
pub(crate) struct PriceDraft {
    pub(crate) filters: Vec<PriceFilterSpec>,
    pub filters_edited: bool,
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
fn kpi_with_orb(kpi: &GtkBox, ex: f64, divine_ex_rate: f64) {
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
    let img = currency_orb_widget(ex, divine_ex_rate, 20);
    img.set_valign(Align::Center);
    row.append(&img);
    row.append(&value);
    kpi.insert_child_after(&row, Some(&caption));
}

/// Compact top KPI strip used on Price-Only Market Cards (Currency / Runes / Essences / Uniques).
pub(crate) fn build_price_kpis(container: &GtkBox, p: &PriceEstimate) {
    if p.loading {
        let sub = if p.league.is_empty() {
            "searching market"
        } else {
            &p.league
        };
        container.append(&make_kpi("MARKET", "Pricing…", sub, "", true));
        return;
    }

    if !p.ok {
        let sub = if p.source.is_empty() {
            "check trade"
        } else {
            &p.source
        };
        container.append(&make_kpi("VALUATION", "No match", sub, "warn", true));
        return;
    }

    let rate = p.divine_ex_rate;
    let spread = has_price_spread(p.quick_sell_ex, p.fair_ex, p.patient_ex, rate);
    let has_stack = p.stack_size.is_some_and(|s| s > 1);

    if spread {
        let q25 = p.quick_sell_ex;
        let q75 = p.patient_ex;
        container.append(&make_kpi(
            "QUICK-SELL",
            &format_price_ex(q25, rate),
            &price_alt_or_fallback(q25, rate, "Q25"),
            "",
            true,
        ));
        let fair_box = make_kpi(
            "FAIR VALUE",
            &format!("~{}", format_price_ex(p.fair_ex, rate)),
            &price_alt_or_fallback(p.fair_ex, rate, "Q50"),
            "price-fair-val",
            false,
        );
        fair_box.add_css_class("price-kpi-fair");
        kpi_with_orb(&fair_box, p.fair_ex, rate);
        container.append(&fair_box);
        container.append(&make_kpi(
            "PATIENT",
            &format_price_ex(q75, rate),
            &price_alt_or_fallback(q75, rate, "Q75"),
            "",
            false,
        ));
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
        kpi_with_orb(&fair_box, p.fair_ex, rate);
        container.append(&fair_box);

        if let Some(stack) = p.stack_size
            && stack > 1
        {
            let total_ex = p.fair_ex * stack as f64;
            container.append(&make_kpi(
                &format!("STACK ({stack}×)"),
                &format!("≈ {}", format_price_ex(total_ex, rate)),
                &price_alt_or_fallback(total_ex, rate, "stack total"),
                "pos",
                false,
            ));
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
        container.append(&make_kpi(
            "7D TREND",
            &fmt_pct(trend),
            "7-day change",
            t_tone,
            false,
        ));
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
        container.append(&make_kpi("SOURCE", &val, sub, tone, false));
    } else if !p.trend_7d_pct.is_some_and(f64::is_finite) {
        if let Some(stack) = p.stack_size
            && stack > 1
        {
            let total_ex = p.fair_ex * stack as f64;
            container.append(&make_kpi(
                &format!("STACK ({stack}×)"),
                &format!("≈ {}", format_price_ex(total_ex, rate)),
                &price_alt_or_fallback(total_ex, rate, "stack total"),
                "pos",
                false,
            ));
        } else if p.confidence_pct > 0 {
            let src = if p.source.is_empty() {
                "trade"
            } else {
                &p.source
            };
            container.append(&make_kpi(
                "CONFIDENCE",
                &format!("{} {}%", short_confidence(&p.confidence), p.confidence_pct),
                src,
                confidence_kpi_tone(&p.confidence),
                false,
            ));
        }
    }
}

fn build_comps_section(container: &GtkBox, comps: &[ComparableListing], rate: f64) {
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

    container.append(&section_header("TOP COMPARABLE LISTINGS"));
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
            let ic = icon_widget(icon, 12);
            ic.set_valign(Align::Center);
            ic.set_tooltip_text(Some("Instant Buyout listing"));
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

        list_box.append(&row);
    }

    container.append(&list_box);
}

/// Interactive `💰 Price` tab body with valuation KPIs, trust/anti-fixer banner,
/// distribution histogram, toggleable mod filters, Re-price / Open on Trade actions, and comps.
/// Returns `true` ONLY when editable `min_entry` widgets were actually constructed.
pub(crate) fn build_price_body(
    body: &GtkBox,
    res: &ComparisonResult,
    ui: OverlayUi,
    draft_store: Rc<RefCell<Option<(String, PriceDraft)>>>,
    show_headline_kpis: bool,
    compact: bool,
) -> bool {
    let Some(p) = &res.price else {
        let box_w = GtkBox::new(Orientation::Vertical, 6);
        box_w.add_css_class("advice-box");
        let l = Label::new(Some("No market valuation loaded for this item yet."));
        l.set_xalign(0.0);
        l.set_wrap(true);
        l.add_css_class("advice-text");
        box_w.append(&l);

        let fetch_btn = icon_button(ICON_SYNC, 12, "Check Price");
        fetch_btn.add_css_class("equip-btn");
        fetch_btn.add_css_class("price-action-btn");
        fetch_btn.add_css_class("trade-btn");
        fetch_btn.set_halign(Align::Start);
        let raw_c = res.candidate_raw.clone();
        fetch_btn.connect_clicked(move |_| {
            ui.request_price_item(raw_c.clone(), PriceQueryOptions::default(), false);
        });
        box_w.append(&fetch_btn);
        body.append(&box_w);
        return false;
    };

    // 1. Clean loading state showing pre-selected mod filters being queried
    if p.loading {
        let inner = GtkBox::new(Orientation::Vertical, 4);
        let lbox = GtkBox::new(Orientation::Vertical, 2);
        lbox.add_css_class("price-loading-box");
        let headline = if res.price_only {
            "⏳ Checking PoE 2 Market prices…"
        } else {
            "⏳ Searching PoE 2 Trade comparables…"
        };
        let ll = Label::new(Some(headline));
        ll.add_css_class("price-loading-text");
        ll.set_xalign(0.0);
        lbox.append(&ll);
        if !p.league.is_empty() {
            let lg = Label::new(Some(&format!("League: {}", p.league)));
            lg.add_css_class("subtitle");
            lg.set_xalign(0.0);
            lbox.append(&lg);
        }
        inner.append(&lbox);

        let enabled_filters: Vec<&PriceFilterSpec> =
            p.active_filters.iter().filter(|f| f.enabled).collect();
        if !enabled_filters.is_empty() {
            inner.append(&section_header("QUERYING MOD FILTERS"));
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
                flow.insert(&chip, -1);
            }
            inner.append(&flow);
        }

        if let Some(url) = p
            .trade_url
            .as_deref()
            .map(str::trim)
            .filter(|u| !u.is_empty())
        {
            let row = GtkBox::new(Orientation::Horizontal, 6);
            row.add_css_class("price-actions-row");
            let trade_btn = icon_button(ICON_TRADE_EXT, 12, "Open on Trade");
            trade_btn.add_css_class("equip-btn");
            trade_btn.add_css_class("price-trade-btn");
            trade_btn.add_css_class("trade-btn");
            let url_owned = url.to_string();
            trade_btn.connect_clicked(move |_| ui.request_open_url(url_owned.clone()));
            row.append(&trade_btn);
            inner.append(&row);
        }

        body.append(&inner);
        return false;
    }

    let inner = GtkBox::new(Orientation::Vertical, 4);
    let rate = p.divine_ex_rate;

    // 2. Headline Valuation Strip (3 KPI cards: Quick-Sell Q25 · Fair Value Q50 · Patient Q75)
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

        let kpi_row = GtkBox::new(Orientation::Horizontal, 0);
        kpi_row.add_css_class("price-kpi-strip");
        kpi_row.set_homogeneous(true);

        kpi_row.append(&make_kpi(
            "QUICK-SELL (Q25)",
            &format_price_ex(q25, rate),
            &price_alt_or_fallback(q25, rate, "25th pct"),
            "",
            true,
        ));
        let fair_kpi = make_kpi(
            "FAIR VALUE (Q50)",
            &format!("~{}", format_price_ex(p.fair_ex, rate)),
            &price_alt_or_fallback(p.fair_ex, rate, "median"),
            "price-fair-val",
            false,
        );
        fair_kpi.add_css_class("price-kpi-fair");
        kpi_with_orb(&fair_kpi, p.fair_ex, rate);
        kpi_row.append(&fair_kpi);
        kpi_row.append(&make_kpi(
            "PATIENT (Q75)",
            &format_price_ex(q75, rate),
            &price_alt_or_fallback(q75, rate, "75th pct"),
            "",
            false,
        ));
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
                sub_row.append(&sl);
            }

            if let Some(trend) = p.trend_7d_pct
                && trend.is_finite()
            {
                let tl = Label::new(Some(&format!("7d {}", fmt_pct(trend))));
                tl.add_css_class(diff_cls(trend, 0.5));
                sub_row.append(&tl);
            }

            let sp = GtkBox::new(Orientation::Horizontal, 0);
            sp.set_hexpand(true);
            sub_row.append(&sp);

            if has_rate {
                let rl = Label::new(Some(&format!("1 Div ≈ {:.0} Ex", rate.round())));
                rl.add_css_class("subtitle");
                sub_row.append(&rl);
            }

            inner.append(&sub_row);
        }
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
        mchip.set_tooltip_text(Some(&build_meta_demand_tooltip(demand)));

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
    if p.ok || p.confidence_pct > 0 {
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

    let source_summary = if p.comp_count > 0 {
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
        let sigil = icon_widget(ICON_FIXER_WARN, 15);
        sigil.set_valign(Align::Start);
        wbox.append(&sigil);
        let msg = warn.trim_start_matches(['⚠', '\u{fe0f}', ' ']).trim();
        let wl = Label::new(Some(if msg.is_empty() { warn } else { msg }));
        wl.add_css_class("price-warn-text");
        wl.set_xalign(0.0);
        wl.set_wrap(true);
        wl.set_max_width_chars(60);
        wbox.append(&wl);
        inner.append(&wbox);
    }

    if let Some(err) = p
        .error
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let ebox = GtkBox::new(Orientation::Horizontal, 4);
        ebox.add_css_class("price-err-banner");
        let el = Label::new(Some(err));
        el.add_css_class("price-err-text");
        el.set_xalign(0.0);
        el.set_wrap(true);
        el.set_max_width_chars(60);
        ebox.append(&el);
        inner.append(&ebox);
    }

    // 4. Price Distribution Histogram
    if !compact && !p.histogram.is_empty() {
        inner.append(&section_header("PRICE DISTRIBUTION"));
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
            if p.ok && p.fair_ex > 0.0 && (bucket.min_ex..=bucket.max_ex).contains(&p.fair_ex) {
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

            hbox.append(&row);
        }
        inner.append(&hbox);
    }

    // 5. Interactive Search Criteria Editor (mod filter pills + option toggles + roll floor)
    // Persist unsaved edits across re-renders (Sell: strictness click, Ring 1/2 switch, SyncDone)
    // as long as the displayed candidate_raw has not changed.
    let draft_snap: PriceDraft = {
        let mut store = draft_store.borrow_mut();
        let reuse = store.as_ref().is_some_and(|(raw, d)| {
            *raw == res.candidate_raw && d.filters.len() == p.active_filters.len()
        });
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
        inner.append(&section_header("SEARCH CRITERIA"));

        let syncing_entries = Rc::new(Cell::new(false));
        let mut filter_entries: Vec<Entry> = Vec::with_capacity(draft_snap.filters.len());
        if !draft_snap.filters.is_empty() {
            let filter_scroll = ScrolledWindow::new();
            filter_scroll.add_css_class("filter-scroll");
            filter_scroll.set_policy(PolicyType::Never, PolicyType::Automatic);
            filter_scroll.set_propagate_natural_height(true);
            filter_scroll.set_max_content_height(170);

            let filter_list = GtkBox::new(Orientation::Vertical, 2);
            filter_list.add_css_class("filter-list");

            for (i, spec) in draft_snap.filters.iter().enumerate() {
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
                toggle_btn.set_tooltip_text(Some("Toggle modifier in Trade search"));

                let mod_lbl = Label::new(Some(&spec.label));
                mod_lbl.add_css_class("filter-mod-lbl");
                mod_lbl.set_xalign(0.0);
                mod_lbl.set_hexpand(true);
                mod_lbl.set_valign(Align::Center);
                mod_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
                mod_lbl.set_max_width_chars(34);
                let row_tip = match format_item_roll_suffix(spec) {
                    Some(roll) => format!("{} {roll} — toggle or edit min roll", spec.label),
                    None => format!("{} — toggle modifier in Trade search", spec.label),
                };
                mod_lbl.set_tooltip_text(Some(&row_tip));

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
                min_entry.set_tooltip_text(Some(
                    "Minimum roll value (blank = any roll; press Enter to Re-price)",
                ));
                row.append(&min_entry);

                // Downgrade sibling/ancestor widget handles to WeakRef to guarantee zero
                // GObject reference cycles across Price tab re-renders.
                let weak_row = row.downgrade();
                {
                    let draft_c = Rc::clone(&draft_store);
                    let raw_c = res.candidate_raw.clone();
                    let row_w = weak_row.clone();
                    toggle_btn.connect_clicked(move |b| {
                        let new_enabled = {
                            let mut guard = draft_c.borrow_mut();
                            if let Some((stored_raw, d)) = guard.as_mut()
                                && *stored_raw == raw_c
                            {
                                apply_draft_filter_toggle(d, i)
                            } else {
                                None
                            }
                        };
                        if let Some(enabled) = new_enabled {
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
                                apply_draft_min_entry_edit(d, i, txt.as_str())
                            } else {
                                None
                            }
                        };
                        match edit_res {
                            Some(Ok(auto_enabled)) => {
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
                                }
                            }
                            Some(Err(())) => {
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
                filter_entries.push(min_entry);
                built_editable_entries = true;
            }

            filter_scroll.set_child(Some(&filter_list));
            inner.append(&filter_scroll);
        }

        // Compact option toggles row: Same Base · Instant Only · Corrupted · Roll 65%/75%/85%
        let opt_row = GtkBox::new(Orientation::Horizontal, 4);
        opt_row.add_css_class("price-opt-row");

        let base_btn = Button::with_label("Same Base");
        base_btn.add_css_class("filter-pill");
        if draft_snap.same_base {
            base_btn.add_css_class("filter-pill-on");
        }
        base_btn.set_tooltip_text(Some("Restrict comparables to the exact same base item"));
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
        inst_btn.set_tooltip_text(Some("Only include Instant Buyout (⚡) listings"));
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
        corr_btn.set_tooltip_text(Some("Match item's corrupted state in Trade query"));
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
            rb.set_tooltip_text(Some("Minimum roll floor % applied to numeric mod filters"));
            opt_row.append(&rb);
            roll_btns.push((ratio, rb));
        }

        // Downgrade widget handles to WeakRef before moving into signal closures so buttons
        // never create GObject strong reference cycles across Price tab re-renders.
        let weak_entries: Vec<glib::WeakRef<Entry>> =
            filter_entries.iter().map(ObjectExt::downgrade).collect();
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
                    if let Some(entry) = entries_c.get(fi).and_then(glib::WeakRef::upgrade) {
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

    // 6. Action buttons row (Re-price / Retry + Open on Trade)
    let act_row = GtkBox::new(Orientation::Horizontal, 6);
    act_row.add_css_class("price-actions-row");

    let reprice_lbl = if p.error.is_some() || !p.ok {
        "Retry"
    } else {
        "Re-price"
    };
    let reprice_btn = icon_button(ICON_SYNC, 12, reprice_lbl);
    reprice_btn.add_css_class("equip-btn");
    reprice_btn.add_css_class("price-action-btn");
    reprice_btn.add_css_class("trade-btn");
    reprice_btn.set_tooltip_text(Some("Re-query PoE 2 Trade using the selected filters & options"));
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
        let trade_btn = icon_button(ICON_TRADE_EXT, 12, "Open on Trade");
        trade_btn.add_css_class("equip-btn");
        trade_btn.add_css_class("price-trade-btn");
        trade_btn.add_css_class("trade-btn");
        trade_btn.set_tooltip_text(Some("Open this search on pathofexile.com/trade2"));
        let url_owned = url.to_string();
        let ui_open = ui.clone();
        trade_btn.connect_clicked(move |_| ui_open.request_open_url(url_owned.clone()));
        act_row.append(&trade_btn);
    }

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
        let tip = match res.sell_hint.as_deref().filter(|s| !s.is_empty()) {
            Some(h) => format!(
                "{h} — click to cycle SELL! strictness (Relaxed → Balanced → Strict → Uber)"
            ),
            None => "Click to cycle wealth-calibrated SELL! strictness (Relaxed → Balanced → Strict → Uber)".to_string(),
        };
        strict_btn.set_tooltip_text(Some(&tip));
        strict_btn.connect_clicked(move |_| ui.request_cycle_sell_strictness());
        act_row.append(&strict_btn);
    }
    inner.append(&act_row);

    // 7. Top Comparable Listings Table
    if !compact && !p.comps.is_empty() {
        build_comps_section(&inner, &p.comps, rate);
    }

    if compact {
        body.append(&inner);
    } else {
        wrap_scroll(body, &inner);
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
            "[Radiant Grief]"
        );
        assert_eq!(
            format_buyer_affix_tags(&[
                "pdps".to_string(),
                "melee_lvls".to_string(),
                "atk_spd".to_string()
            ]),
            "[Physical DPS, +Melee Skill Levels]"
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
}
