use super::{
    append_affix_rows, attach_skill_row_tooltip, attach_stat_row_tooltip, format_weapon_set_role,
};
use crate::pob::archetypes::{BuildArchetypeReport, ComboState, OptimizationTip};
use crate::types::{
    ArchetypeMatch, ComboStatus, ComparisonResult, SlotEvaluation, StatDeltas, WeaponSetAudit,
};
use crate::ui::OverlayUi;
use crate::ui::format::{
    StatTable, add_table_row, diff_cls, drops_res_cap, fmt_diff, fmt_inf, fmt_num, fmt_signed,
    new_table_grid, res_cap, section_header_with_tip, wrap_scroll_scaled,
};
use crate::ui::tooltip::TooltipManager;
use crate::ui::tooltip_content::{
    RichTooltip, explain_archetype_banner, explain_combo_card, explain_opt_tip,
    explain_weapon_set_audit,
};
use gtk4::prelude::*;
use gtk4::{Align, Box as GtkBox, Label, Orientation};
use std::borrow::Cow;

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
            let has_sym = tip.starts_with(['✓', '⚠', '✕', '⚔', '🛡', '✦', '⚒', '★', '◈', '•']);
            let row_txt = if has_sym {
                tip.clone()
            } else {
                format!("•  {tip}")
            };
            let detail_txt = if has_sym {
                tip.clone()
            } else {
                format!("• {tip}")
            };
            let l = Label::new(Some(&row_txt));
            l.set_xalign(0.0);
            l.set_wrap(true);
            l.set_max_width_chars(64);
            l.add_css_class("advice-text");
            tips.attach(
                &l,
                RichTooltip::new(
                    "PoB 2 Evaluation Note",
                    "build",
                    "Takeaway from simulating this swap on your active character.",
                )
                .section("Details", detail_txt)
                .keywords(&["verdict_tiers", "combo_dps", "ehp", "max_hit"]),
            );
            abox.append(&l);
        }
        inner.append(&abox);
    }
    wrap_scroll_scaled(body, &inner, scroll_max_h);
}

type PobRow = (Cow<'static, str>, String, String, String, &'static str);

fn is_pinned_stat(pinned: &[String], key: &str) -> bool {
    pinned.iter().any(|p| p.eq_ignore_ascii_case(key))
}

fn add_def_row(
    dg: &StatTable,
    lbl: &'static str,
    name_cls: &str,
    vals: [String; 3],
    diff_c: &str,
    tips: &TooltipManager,
) {
    let [now_s, new_s, diff_s] = vals;
    let (row_box, _) = add_table_row(dg, lbl, name_cls, &now_s, &new_s, &diff_s, diff_c);
    attach_stat_row_tooltip(&row_box, tips, Cow::Borrowed(lbl), now_s, new_s);
}

fn append_offensive_secondary_rows(g: &StatTable, d: &StatDeltas, tips: &TooltipManager) {
    let hit_d = d.new_hit_chance - d.old_hit_chance;
    if hit_d.abs() >= 0.5 || (d.old_hit_chance > 0.0 && d.old_hit_chance < 85.0) {
        let b_s = format!("{:.0}%", d.old_hit_chance);
        let n_s = format!("{:.0}%", d.new_hit_chance);
        let (row_box, _) = add_table_row(
            g,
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
        attach_stat_row_tooltip(&row_box, tips, Cow::Borrowed("Hit Chance"), b_s, n_s);
    }

    let spd_d = d.new_speed - d.old_speed;
    if spd_d.abs() >= 0.02 {
        let b_s = format!("{:.2}/s", d.old_speed);
        let n_s = format!("{:.2}/s", d.new_speed);
        let (row_box, _) = add_table_row(
            g,
            "Attack / Cast Rate",
            "",
            &b_s,
            &n_s,
            &fmt_signed(spd_d, 2, 0.005, "/s"),
            diff_cls(spd_d, 0.01),
        );
        attach_stat_row_tooltip(
            &row_box,
            tips,
            Cow::Borrowed("Attack / Cast Rate"),
            b_s,
            n_s,
        );
    }

    let crit_d = d.new_crit - d.old_crit;
    if crit_d.abs() >= 0.2 {
        let b_s = format!("{:.1}%", d.old_crit);
        let n_s = format!("{:.1}%", d.new_crit);
        let (row_box, _) = add_table_row(
            g,
            "Crit Chance",
            "",
            &b_s,
            &n_s,
            &fmt_signed(crit_d, 1, 0.05, "%"),
            diff_cls(crit_d, 0.1),
        );
        attach_stat_row_tooltip(&row_box, tips, Cow::Borrowed("Crit Chance"), b_s, n_s);
    }

    let cm_d = d.new_crit_multi - d.old_crit_multi;
    if cm_d.abs() >= 1.0 {
        let b_s = format!("{:.0}%", d.old_crit_multi);
        let n_s = format!("{:.0}%", d.new_crit_multi);
        let (row_box, _) = add_table_row(
            g,
            "Crit Damage",
            "",
            &b_s,
            &n_s,
            &fmt_signed(cm_d, 0, 0.5, "%"),
            diff_cls(cm_d, 0.5),
        );
        attach_stat_row_tooltip(&row_box, tips, Cow::Borrowed("Crit Damage"), b_s, n_s);
    }
}

fn append_skills_breakdown_table(
    body: &GtkBox,
    res: &ComparisonResult,
    eval: &SlotEvaluation,
    ui: &OverlayUi,
    tips: &TooltipManager,
) {
    if eval.skills.is_empty() {
        return;
    }
    let d = &eval.deltas;
    body.append(&section_header_with_tip("SKILLS & COMBO DPS", tips));

    let box_w = GtkBox::new(Orientation::Vertical, 0);
    box_w.add_css_class("table-box");
    let g = new_table_grid(tips);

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
        let (row_box, name_lbl) = add_table_row(
            &g,
            &label,
            cls,
            &fmt_num(sk.base_dps),
            &fmt_num(sk.new_dps),
            &d_txt,
            d_cls,
        );
        name_lbl.set_cursor_from_name(Some("pointer"));
        {
            let click = gtk4::GestureClick::new();
            let ui_c = ui.clone();
            let skill_name = sk.name.clone();
            let next_inc = !sk.in_rotation;
            let cand = res.candidate_raw.clone();
            click.connect_released(move |_, _, _, _| {
                ui_c.request_toggle_rotation_skill(skill_name.clone(), next_inc, cand.clone());
            });
            name_lbl.add_controller(click);
        }
        attach_skill_row_tooltip(&row_box, tips, sk);

        // Show significant DoT (Ignite / Bleed / Poison) sub-row
        if sk.base_dot_dps.max(sk.new_dot_dps) >= 5.0
            && (sk.new_dot_dps - sk.base_dot_dps).abs() >= 1.0
        {
            let dot_d = sk.new_dot_dps - sk.base_dot_dps;
            let b_s = fmt_num(sk.base_dot_dps);
            let n_s = fmt_num(sk.new_dot_dps);
            let (row_box, _) = add_table_row(
                &g,
                "  ↳ DoT / Ailment",
                "",
                &b_s,
                &n_s,
                &fmt_diff(dot_d, "", None),
                diff_cls(dot_d, 0.5),
            );
            attach_stat_row_tooltip(&row_box, tips, Cow::Borrowed("DoT / Ailment"), b_s, n_s);
        }
    }

    if eval.skills.len() > 1 && (d.rotation_old_dps > 0.0 || d.rotation_new_dps > 0.0) {
        let b_s = fmt_num(d.rotation_old_dps);
        let n_s = fmt_num(d.rotation_new_dps);
        let (row_box, _) = add_table_row(
            &g,
            "Σ Combo Total",
            "combo-row",
            &b_s,
            &n_s,
            &fmt_diff(d.rotation_dps_delta, "", Some(d.rotation_dps_pct)),
            diff_cls(d.rotation_dps_delta, 0.05),
        );
        attach_stat_row_tooltip(&row_box, tips, Cow::Borrowed("Combo Total DPS"), b_s, n_s);
    }

    append_offensive_secondary_rows(&g, d, tips);
    box_w.append(&g.container);
    body.append(&box_w);
}

fn append_pool_and_max_hit_rows(
    dg: &StatTable,
    d: &StatDeltas,
    pinned: &[String],
    tips: &TooltipManager,
) {
    // Life (Core Rare Gold)
    add_def_row(
        dg,
        "Max Life",
        if d.life.abs() >= 30.0 {
            "poe-unique"
        } else {
            "poe-rare"
        },
        [
            fmt_num(d.old_life),
            fmt_num(d.new_life),
            fmt_diff(d.life, "", None),
        ],
        diff_cls(d.life, 0.5),
        tips,
    );

    if d.es.abs() >= 1.0 || d.new_es > 0.0 || is_pinned_stat(pinned, "es") {
        add_def_row(
            dg,
            "Energy Shield",
            if is_pinned_stat(pinned, "es") {
                "poe-unique"
            } else {
                "poe-rare"
            },
            [
                fmt_num(d.old_es),
                fmt_num(d.new_es),
                fmt_diff(d.es, "", None),
            ],
            diff_cls(d.es, 0.5),
            tips,
        );
    }

    let spirit_unres_d = d.new_spirit_unreserved - d.old_spirit_unreserved;
    if d.spirit.abs() >= 1.0
        || spirit_unres_d.abs() >= 1.0
        || d.new_spirit_unreserved < 0.0
        || (is_pinned_stat(pinned, "spirit") && d.new_spirit > 0.0)
    {
        let diff_s = if d.spirit.abs() >= 1.0 || spirit_unres_d.abs() < 1.0 {
            fmt_diff(d.spirit, "", None)
        } else {
            format!("{} unres", fmt_diff(spirit_unres_d, "", None))
        };
        let spirit_cls = if d.new_spirit_unreserved < 0.0 {
            if d.new_spirit_unreserved > d.old_spirit_unreserved + 0.5 {
                "diff-warn"
            } else {
                "diff-neg"
            }
        } else if d.spirit.abs() >= 0.5 {
            diff_cls(d.spirit, 0.5)
        } else {
            diff_cls(spirit_unres_d, 0.5)
        };
        add_def_row(
            dg,
            "Spirit (Unres)",
            if is_pinned_stat(pinned, "spirit")
                || d.spirit.abs() >= 20.0
                || d.new_spirit_unreserved < 0.0
            {
                "poe-unique"
            } else {
                "poe-rare"
            },
            [
                format!("{:.0} ({:.0})", d.old_spirit, d.old_spirit_unreserved),
                format!("{:.0} ({:.0})", d.new_spirit, d.new_spirit_unreserved),
                diff_s,
            ],
            spirit_cls,
            tips,
        );
    }

    let pm_d = d.new_phys_max - d.old_phys_max;
    if pm_d.abs() >= 1.0 {
        add_def_row(
            dg,
            "Phys Max Hit",
            "poe-rare",
            [
                fmt_num(d.old_phys_max),
                fmt_num(d.new_phys_max),
                fmt_diff(pm_d, "", None),
            ],
            diff_cls(pm_d, 0.5),
            tips,
        );
    }
    let em_d = d.new_ele_max - d.old_ele_max;
    if em_d.abs() >= 1.0 {
        add_def_row(
            dg,
            "Ele Max Hit (min)",
            "poe-rare",
            [
                fmt_num(d.old_ele_max),
                fmt_num(d.new_ele_max),
                fmt_diff(em_d, "", None),
            ],
            diff_cls(em_d, 0.5),
            tips,
        );
    }
}

fn append_mitigation_rows(
    dg: &StatTable,
    d: &StatDeltas,
    pinned: &[String],
    tips: &TooltipManager,
) {
    if d.armour.abs() >= 1.0 || is_pinned_stat(pinned, "armour") {
        add_def_row(
            dg,
            "Armour (PDR)",
            if is_pinned_stat(pinned, "armour") {
                "poe-unique"
            } else {
                "poe-rare"
            },
            [
                format!("{} ({:.0}%)", fmt_num(d.old_armour), d.old_pdr),
                format!("{} ({:.0}%)", fmt_num(d.new_armour), d.new_pdr),
                fmt_diff(d.armour, "", None),
            ],
            diff_cls(d.armour, 0.5),
            tips,
        );
    }
    let ea_d = d.new_ele_armour - d.old_ele_armour;
    if ea_d.abs() >= 1.0 || (is_pinned_stat(pinned, "ele_armour") && d.new_ele_armour > 0.0) {
        add_def_row(
            dg,
            "Armour vs Ele",
            "poe-unique",
            [
                fmt_num(d.old_ele_armour),
                fmt_num(d.new_ele_armour),
                fmt_diff(ea_d, "", None),
            ],
            diff_cls(ea_d, 0.5),
            tips,
        );
    }
    if d.evasion.abs() >= 1.0 {
        add_def_row(
            dg,
            "Evasion",
            "poe-magic",
            [
                fmt_num(d.old_evasion),
                fmt_num(d.new_evasion),
                fmt_diff(d.evasion, "", None),
            ],
            diff_cls(d.evasion, 0.5),
            tips,
        );
    }
    if d.block.abs() >= 0.5 || (is_pinned_stat(pinned, "block") && d.new_block > 0.0) {
        add_def_row(
            dg,
            "Block Chance",
            if is_pinned_stat(pinned, "block") {
                "poe-unique"
            } else {
                "poe-rare"
            },
            [
                format!("{:.0}%", d.old_block),
                format!("{:.0}%", d.new_block),
                fmt_diff(d.block, "%", None),
            ],
            diff_cls(d.block, 0.5),
            tips,
        );
    }
    let def_d = d.new_deflect_chance - d.old_deflect_chance;
    if def_d.abs() >= 0.5 {
        add_def_row(
            dg,
            "Deflect Chance",
            "poe-magic",
            [
                format!("{:.0}%", d.old_deflect_chance),
                format!("{:.0}%", d.new_deflect_chance),
                fmt_diff(def_d, "%", None),
            ],
            diff_cls(def_d, 0.5),
            tips,
        );
    }
}

fn append_resist_rows(dg: &StatTable, d: &StatDeltas, tips: &TooltipManager) {
    for (lbl, ov, nv, dv, oc, old_max, new_max) in [
        (
            "Fire Resist",
            d.old_fire_res,
            d.new_fire_res,
            d.fire_res,
            d.new_fire_overcap,
            d.fire_res_max_old,
            d.fire_res_max_new,
        ),
        (
            "Cold Resist",
            d.old_cold_res,
            d.new_cold_res,
            d.cold_res,
            d.new_cold_overcap,
            d.cold_res_max_old,
            d.cold_res_max_new,
        ),
        (
            "Light Resist",
            d.old_light_res,
            d.new_light_res,
            d.light_res,
            d.new_light_overcap,
            d.light_res_max_old,
            d.light_res_max_new,
        ),
        (
            "Chaos Resist",
            d.old_chaos_res,
            d.new_chaos_res,
            d.chaos_res,
            d.new_chaos_overcap,
            d.chaos_res_max_old,
            d.chaos_res_max_new,
        ),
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
                dg,
                lbl,
                if drops || (ov < old_cap && dv >= 20.0) {
                    "poe-unique"
                } else {
                    "poe-rare"
                },
                [format!("{ov:.0}%"), new_s, diff_s],
                if drops {
                    "diff-warn"
                } else {
                    diff_cls(dv, 0.5)
                },
                tips,
            );
        }
    }
}

fn append_utility_rows(dg: &StatTable, d: &StatDeltas, pinned: &[String], tips: &TooltipManager) {
    if d.move_speed_pct.abs() >= 0.5 {
        add_def_row(
            dg,
            "Move Speed",
            "poe-unique",
            [
                fmt_signed(d.old_ms_pct, 0, 0.5, "%"),
                fmt_signed(d.new_ms_pct, 0, 0.5, "%"),
                fmt_diff(d.move_speed_pct, "%", None),
            ],
            diff_cls(d.move_speed_pct, 0.5),
            tips,
        );
    }
    if d.light_radius_pct.abs() >= 0.5 || is_pinned_stat(pinned, "light_radius") {
        add_def_row(
            dg,
            "Light Radius",
            if is_pinned_stat(pinned, "light_radius") {
                "poe-unique"
            } else {
                "poe-magic"
            },
            [
                format!("{:.0}%", d.old_light_radius_pct),
                format!("{:.0}%", d.new_light_radius_pct),
                fmt_diff(d.light_radius_pct, "%", None),
            ],
            diff_cls(d.light_radius_pct, 0.5),
            tips,
        );
    }
    let rar_d = d.new_rarity_pct - d.old_rarity_pct;
    if rar_d.abs() >= 1.0 {
        add_def_row(
            dg,
            "Item Rarity",
            "poe-rare",
            [
                format!("{:.0}%", d.old_rarity_pct),
                format!("{:.0}%", d.new_rarity_pct),
                fmt_diff(rar_d, "%", None),
            ],
            diff_cls(rar_d, 0.5),
            tips,
        );
    }
}

fn append_sustain_and_attribute_rows(dg: &StatTable, d: &StatDeltas, tips: &TooltipManager) {
    let lr_d = d.new_life_regen - d.old_life_regen;
    if lr_d.abs() >= 1.0 {
        add_def_row(
            dg,
            "Life Regen",
            "poe-magic",
            [
                format!("{:.1}/s", d.old_life_regen),
                format!("{:.1}/s", d.new_life_regen),
                fmt_signed(lr_d, 1, 0.05, "/s"),
            ],
            diff_cls(lr_d, 0.5),
            tips,
        );
    }
    let ll_d = d.new_life_leech - d.old_life_leech;
    if ll_d.abs() >= 1.0 {
        add_def_row(
            dg,
            "Life Leech",
            "poe-magic",
            [
                format!("{:.1}/s", d.old_life_leech),
                format!("{:.1}/s", d.new_life_leech),
                fmt_signed(ll_d, 1, 0.05, "/s"),
            ],
            diff_cls(ll_d, 0.5),
            tips,
        );
    }

    for (lbl, ov, nv, dv, breq) in [
        (
            "Strength",
            d.old_str,
            d.new_str,
            d.str_delta,
            d.build_req_str,
        ),
        (
            "Dexterity",
            d.old_dex,
            d.new_dex,
            d.dex_delta,
            d.build_req_dex,
        ),
        (
            "Intelligence",
            d.old_int,
            d.new_int,
            d.int_delta,
            d.build_req_int,
        ),
    ] {
        if dv.abs() >= 1.0 || (breq > 0.0 && nv < breq) {
            let breaks = breq > 0.0 && nv < breq;
            let diff_s = if breaks {
                format!("{} ⚠(<{:.0})", fmt_diff(dv, "", None), breq)
            } else {
                fmt_diff(dv, "", None)
            };
            add_def_row(
                dg,
                lbl,
                if breaks { "poe-unique" } else { "poe-magic" },
                [format!("{ov:.0}"), format!("{nv:.0}"), diff_s],
                if breaks {
                    if dv > 0.5 { "diff-warn" } else { "diff-neg" }
                } else {
                    diff_cls(dv, 0.5)
                },
                tips,
            );
        }
    }
}

fn append_defenses_breakdown_table(
    body: &GtkBox,
    res: &ComparisonResult,
    eval: &SlotEvaluation,
    tips: &TooltipManager,
) {
    body.append(&section_header_with_tip(
        "DEFENSES, RESISTS & KEY STATS",
        tips,
    ));

    let dbox = GtkBox::new(Orientation::Vertical, 0);
    dbox.add_css_class("table-box");
    let dg = new_table_grid(tips);
    let d = &eval.deltas;
    let pinned = &res.pinned_stats;

    append_pool_and_max_hit_rows(&dg, d, pinned, tips);
    append_mitigation_rows(&dg, d, pinned, tips);
    append_resist_rows(&dg, d, tips);
    append_utility_rows(&dg, d, pinned, tips);
    append_sustain_and_attribute_rows(&dg, d, tips);

    dbox.append(&dg.container);
    body.append(&dbox);
}

fn build_breakdown_tables(
    body: &GtkBox,
    res: &ComparisonResult,
    eval: &SlotEvaluation,
    ui: OverlayUi,
    tips: &TooltipManager,
) {
    append_skills_breakdown_table(body, res, eval, &ui, tips);
    append_defenses_breakdown_table(body, res, eval, tips);
}

fn add_pob_section<I>(container: &GtkBox, title: &str, rows: I, tips: &TooltipManager)
where
    I: IntoIterator<Item = PobRow>,
{
    container.append(&section_header_with_tip(title, tips));

    let box_w = GtkBox::new(Orientation::Vertical, 0);
    box_w.add_css_class("table-box");
    let g = new_table_grid(tips);
    for (name, now_s, new_s, diff_s, cls) in rows {
        let (row_box, _) = add_table_row(&g, &name, "", &now_s, &new_s, &diff_s, cls);
        attach_stat_row_tooltip(&row_box, tips, name, now_s, new_s);
    }
    box_w.append(&g.container);
    container.append(&box_w);
}

fn format_inf_delta(
    old_inf: bool,
    new_inf: bool,
    delta: f64,
    pct: Option<f64>,
    thresh: f64,
) -> (String, &'static str) {
    if new_inf && !old_inf {
        ("+∞".to_string(), "diff-pos")
    } else if old_inf && !new_inf {
        ("-∞".to_string(), "diff-neg")
    } else if old_inf && new_inf {
        ("0".to_string(), "diff-zero")
    } else {
        (fmt_diff(delta, "", pct), diff_cls(delta, thresh))
    }
}

fn build_full_pob_offense_rows(d: &StatDeltas) -> [PobRow; 9] {
    [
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
    ]
}

fn build_full_pob_pool_rows(d: &StatDeltas) -> [PobRow; 4] {
    let spirit_unres_d = d.new_spirit_unreserved - d.old_spirit_unreserved;
    [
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
            if d.spirit.abs() >= 1.0 || spirit_unres_d.abs() < 1.0 {
                fmt_diff(d.spirit, "", None)
            } else {
                format!("{} unres", fmt_diff(spirit_unres_d, "", None))
            },
            if d.new_spirit_unreserved < 0.0 {
                if d.new_spirit_unreserved > d.old_spirit_unreserved + 0.5 {
                    "diff-warn"
                } else {
                    "diff-neg"
                }
            } else if d.spirit.abs() >= 0.5 {
                diff_cls(d.spirit, 0.5)
            } else {
                diff_cls(spirit_unres_d, 0.5)
            },
        ),
    ]
}

fn build_full_pob_mitigation_rows(d: &StatDeltas) -> [PobRow; 11] {
    let (ehp_diff_s, ehp_cls) =
        format_inf_delta(d.old_ehp_inf, d.new_ehp_inf, d.ehp, Some(d.ehp_pct), 1.0);
    let (chaos_diff_s, chaos_cls) = format_inf_delta(
        d.old_chaos_max_hit_inf,
        d.new_chaos_max_hit_inf,
        d.new_chaos_max - d.old_chaos_max,
        None,
        0.5,
    );
    let stun_d = d.new_stun_thresh - d.old_stun_thresh;
    let ail_d = d.new_ailment_thresh - d.old_ailment_thresh;

    [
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
            format!(
                "{} / {}",
                fmt_diff(stun_d, "", None),
                fmt_diff(ail_d, "", None)
            ),
            diff_cls(stun_d + ail_d, 0.5),
        ),
    ]
}

fn build_full_pob_resist_recovery_rows(d: &StatDeltas) -> [PobRow; 7] {
    let life_sustain_d =
        (d.new_life_regen - d.old_life_regen) + (d.new_life_leech - d.old_life_leech);
    let loh_d = d.new_life_on_hit - d.old_life_on_hit;
    let rec_d = d.new_life_recoup - d.old_life_recoup;
    let mana_sustain_d =
        (d.new_mana_regen - d.old_mana_regen) + (d.new_mana_leech - d.old_mana_leech);

    [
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
            fmt_signed(life_sustain_d, 1, 0.05, "/s"),
            diff_cls(life_sustain_d, 0.2),
        ),
        (
            Cow::Borrowed("Life On Hit / Recoup"),
            format!("{:.1} / {:.0}%", d.old_life_on_hit, d.old_life_recoup),
            format!("{:.1} / {:.0}%", d.new_life_on_hit, d.new_life_recoup),
            format!(
                "{} / {}",
                fmt_signed(loh_d, 1, 0.05, ""),
                fmt_signed(rec_d, 0, 0.5, "%")
            ),
            diff_cls(loh_d + rec_d, 0.2),
        ),
        (
            Cow::Borrowed("Mana Regen / Leech"),
            format!("{:.1} / {:.1}", d.old_mana_regen, d.old_mana_leech),
            format!("{:.1} / {:.1}", d.new_mana_regen, d.new_mana_leech),
            fmt_signed(mana_sustain_d, 1, 0.05, "/s"),
            diff_cls(mana_sustain_d, 0.2),
        ),
    ]
}

fn attribute_req_diff_class(new_val: f64, req: f64, delta: f64) -> &'static str {
    if req > 0.0 && new_val < req {
        if delta > 0.5 { "diff-warn" } else { "diff-neg" }
    } else {
        diff_cls(delta, 0.5)
    }
}

fn build_full_pob_attribute_utility_rows(d: &StatDeltas) -> [PobRow; 7] {
    [
        (
            Cow::Borrowed("Strength (Req)"),
            format!("{:.0}", d.old_str),
            format!("{:.0} ({:.0})", d.new_str, d.build_req_str),
            fmt_diff(d.str_delta, "", None),
            attribute_req_diff_class(d.new_str, d.build_req_str, d.str_delta),
        ),
        (
            Cow::Borrowed("Dexterity (Req)"),
            format!("{:.0}", d.old_dex),
            format!("{:.0} ({:.0})", d.new_dex, d.build_req_dex),
            fmt_diff(d.dex_delta, "", None),
            attribute_req_diff_class(d.new_dex, d.build_req_dex, d.dex_delta),
        ),
        (
            Cow::Borrowed("Intelligence (Req)"),
            format!("{:.0}", d.old_int),
            format!("{:.0} ({:.0})", d.new_int, d.build_req_int),
            fmt_diff(d.int_delta, "", None),
            attribute_req_diff_class(d.new_int, d.build_req_int, d.int_delta),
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
    ]
}

pub(crate) fn build_full_pob_body(
    body: &GtkBox,
    eval: &SlotEvaluation,
    tips: &TooltipManager,
    scroll_max_h: i32,
) {
    let d: &StatDeltas = &eval.deltas;
    let inner = GtkBox::new(Orientation::Vertical, 6);

    add_pob_section(
        &inner,
        "OFFENSE & SKILL MECHANICS",
        build_full_pob_offense_rows(d),
        tips,
    );
    add_pob_section(
        &inner,
        "POOLS & RESOURCES",
        build_full_pob_pool_rows(d),
        tips,
    );
    add_pob_section(
        &inner,
        "MITIGATION, MAX HITS & THRESHOLDS",
        build_full_pob_mitigation_rows(d),
        tips,
    );
    add_pob_section(
        &inner,
        "RESISTANCES (OVERCAP) & RECOVERY",
        build_full_pob_resist_recovery_rows(d),
        tips,
    );
    add_pob_section(
        &inner,
        "ATTRIBUTES & UTILITY",
        build_full_pob_attribute_utility_rows(d),
        tips,
    );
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

fn append_archetype_banner(
    inner: &GtkBox,
    rep: &BuildArchetypeReport,
    primary: &ArchetypeMatch,
    tips: &TooltipManager,
) {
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
}

fn append_skill_combo_matrix(inner: &GtkBox, combos: &[ComboStatus], tips: &TooltipManager) {
    if combos.is_empty() {
        return;
    }
    inner.append(&section_header_with_tip("SKILL COMBO MATRIX", tips));
    let cbox = GtkBox::new(Orientation::Vertical, 3);
    for combo in combos {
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

fn append_weapon_set_audit_card(inner: &GtkBox, wsa: &WeaponSetAudit, tips: &TooltipManager) {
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

pub(super) fn build_archetype_section(
    inner: &GtkBox,
    rep: &BuildArchetypeReport,
    tips: &TooltipManager,
) -> bool {
    let Some(primary) = &rep.primary else {
        return false;
    };

    inner.append(&section_header_with_tip(
        "DETECTED ARCHETYPE & COMBOS",
        tips,
    ));

    append_archetype_banner(inner, rep, primary, tips);
    append_skill_combo_matrix(inner, &rep.combos, tips);
    if let Some(wsa) = &rep.weapon_set_audit {
        append_weapon_set_audit_card(inner, wsa, tips);
    }

    append_optimization_tip_group(inner, "AOE CLEAR OPTIMIZATION", &rep.aoe_clear_tips, tips);
    append_optimization_tip_group(
        inner,
        "SINGLE-TARGET BOSSING",
        &rep.single_target_tips,
        tips,
    );
    append_optimization_tip_group(inner, "DEFENSE & SUSTAIN", &rep.defense_sustain_tips, tips);

    true
}
