use crate::types::{ComparisonResult, RankedAffix, SlotEvaluation, StatDeltas, WaystoneReport};
use crate::ui::OverlayUi;
use crate::ui::format::{
    add_table_row, clean_zero, diff_cls, drops_res_cap, fmt_diff, fmt_inf, fmt_num, fmt_pct,
    key_changes, make_kpi, new_table_grid, res_cap, section_header, wrap_scroll,
};
use gtk4::prelude::*;
use gtk4::{Align, Box as GtkBox, Button, FlowBox, Grid, Label, Orientation, SelectionMode};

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
        kind_l.set_xalign(0.0);
        kind_l.set_valign(Align::Center);
        row_w.append(&kind_l);

        if let Some(t) = af.mod_tier {
            let tier_l = Label::new(Some(&format!("T{t}")));
            tier_l.add_css_class("affix-tier");
            tier_l.add_css_class(&tier_cls);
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

pub(crate) fn build_summary_body(body: &GtkBox, eval: &SlotEvaluation, compact: bool) {
    // 1. One-line takeaway (the headline advice)
    if let Some(first) = eval.advice.first() {
        let l = Label::new(Some(&format!("›  {first}")));
        l.set_xalign(0.0);
        l.set_wrap(true);
        l.set_max_width_chars(64);
        l.add_css_class("takeaway");
        body.append(&l);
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
        let pbox = GtkBox::new(Orientation::Horizontal, 4);
        pbox.add_css_class("potential-box");
        let pl = Label::new(Some(&format!(
            "✦ Potential ({}): {}",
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
                &format!("{spd_d:+.2}/s"),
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
                &format!("{crit_d:+.1}%"),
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
                &format!("{cm_d:+.0}%"),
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
            &format!("{:+.0}%", d.old_ms_pct),
            &format!("{:+.0}%", d.new_ms_pct),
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
            &format!("{lr_d:+.1}/s"),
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
            &format!("{ll_d:+.1}/s"),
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
            format!("{:+.2}/s", d.new_speed - d.old_speed),
            diff_cls(d.new_speed - d.old_speed, 0.01),
        ),
        (
            "Hit Chance".into(),
            format!("{:.1}%", d.old_hit_chance),
            format!("{:.1}%", d.new_hit_chance),
            format!("{:+.1}%", d.new_hit_chance - d.old_hit_chance),
            diff_cls(d.new_hit_chance - d.old_hit_chance, 0.1),
        ),
        (
            "Crit Chance / Multi".into(),
            format!("{:.1}% / {:.0}%", d.old_crit, d.old_crit_multi),
            format!("{:.1}% / {:.0}%", d.new_crit, d.new_crit_multi),
            format!(
                "{:+.1}% / {:+.0}%",
                d.new_crit - d.old_crit,
                d.new_crit_multi - d.old_crit_multi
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
            format!("{:+.0}%", d.new_aoe_mod - d.old_aoe_mod),
            diff_cls(d.new_aoe_mod - d.old_aoe_mod, 0.5),
        ),
        (
            "Mana Cost".into(),
            format!("{:.0}", d.old_mana_cost),
            format!("{:.0}", d.new_mana_cost),
            format!("{:+.0}", d.new_mana_cost - d.old_mana_cost),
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
                "{:+.0}% / {:+.0}%",
                d.block,
                d.new_deflect_chance - d.old_deflect_chance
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
            format!(
                "{:+.1}/s",
                (d.new_life_regen - d.old_life_regen) + (d.new_life_leech - d.old_life_leech)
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
            format!("{:+.1}", d.new_life_on_hit - d.old_life_on_hit),
            diff_cls(d.new_life_on_hit - d.old_life_on_hit, 0.2),
        ),
        (
            "Mana Regen / Leech".into(),
            format!("{:.1} / {:.1}", d.old_mana_regen, d.old_mana_leech),
            format!("{:.1} / {:.1}", d.new_mana_regen, d.new_mana_leech),
            format!(
                "{:+.1}/s",
                (d.new_mana_regen - d.old_mana_regen) + (d.new_mana_leech - d.old_mana_leech)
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
            format!("{:+.0}%", d.old_ms_pct),
            format!("{:+.0}%", d.new_ms_pct),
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
            format!("{:+.1}m", d.new_presence_m - d.old_presence_m),
            diff_cls(d.new_presence_m - d.old_presence_m, 0.1),
        ),
    ];
    add_pob_section(&inner, "ATTRIBUTES & UTILITY", util_rows);
    wrap_scroll(body, &inner);
}

pub(crate) fn build_guide_body(
    body: &GtkBox,
    res: &ComparisonResult,
    eval: &SlotEvaluation,
    ui: OverlayUi,
) {
    let Some(gp) = &res.guide_progress else {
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
    };

    let inner = GtkBox::new(Orientation::Vertical, 6);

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
