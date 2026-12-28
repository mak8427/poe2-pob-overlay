use super::next_moves::build_next_moves_section;
use super::risk_format::{
    compact_craft_needs_status_bar, compact_pre_vaal_should_show, format_compact_craft_status,
    format_compact_delta, format_headline_delta, rank_mod_risks, short_prelock_pill_text,
    slot_short_code,
};
use super::state::{CraftEvalContext, CraftMoveGoal, CraftSubTab, PinnedCraftPlan};
use super::{craft_section_header, wrap_craft_scroll_scaled};
use crate::craft::{
    CraftProgressOutcome, DeterministicCraftReport, FractureOutcome, ItemRarity, PreLockCheckItem,
    SafetySeverity, SafetyWarning, WhittlingAssessment,
};
use crate::ui::OverlayUi;
use crate::ui::format::{fmt_num, fmt_pct, format_price_ex};
use crate::ui::tooltip::TooltipManager;
use crate::ui::tooltip_content::{
    RichTooltip, explain_compact_plan_tracker, explain_craft_expand_button, explain_fracture_odds,
    explain_mod_risk_row_with_status, explain_pre_lock_item, explain_safety_warning,
    explain_whittling_requires_rare, explain_whittling_target,
};
use gtk4::pango::EllipsizeMode;
use gtk4::prelude::*;
use gtk4::{Align, Box as GtkBox, Button, Label, Orientation};

pub(super) fn build_safety_warnings(
    container: &GtkBox,
    warnings: &[SafetyWarning],
    tips: &TooltipManager,
) {
    for w in warnings {
        let strip = GtkBox::new(Orientation::Vertical, 1);
        strip.add_css_class("craft-strip");
        match w.severity {
            SafetySeverity::Critical => strip.add_css_class("danger"),
            SafetySeverity::Warn => strip.add_css_class("warn"),
            SafetySeverity::Info => {}
        }

        let icon = match w.severity {
            SafetySeverity::Critical => "✕",
            SafetySeverity::Warn => "⚠",
            SafetySeverity::Info => "✦",
        };
        let title_l = Label::new(Some(&format!("{icon} {}", w.title)));
        title_l.set_xalign(0.0);
        title_l.set_wrap(true);
        title_l.set_max_width_chars(46);
        title_l.add_css_class("blocker");
        if w.severity == SafetySeverity::Critical {
            title_l.add_css_class("hard");
        }
        strip.append(&title_l);

        if !w.detail.trim().is_empty() {
            let det = Label::new(Some(w.detail.trim()));
            det.set_xalign(0.0);
            det.set_wrap(true);
            det.set_max_width_chars(48);
            det.add_css_class("advice-text");
            strip.append(&det);
        }

        let t_owned = w.title.clone();
        let d_owned = w.detail.clone();
        tips.attach_dynamic(&strip, move || {
            Some(explain_safety_warning(&t_owned, &d_owned))
        });
        container.append(&strip);
    }
}

fn format_whittling_tip_line(assess: &WhittlingAssessment) -> String {
    if assess.blocked_by_unrevealed_desecrated {
        "⚠ Unrevealed Desecrated mod desyncs PoE 2's orange Whittling highlight.".to_string()
    } else if assess.is_ambiguous {
        assess
            .warning
            .as_deref()
            .map(|w| format!("⚠ {w}"))
            .unwrap_or_else(|| {
                "⚠ Press **Alt+Ctrl+C** in game to verify each mod's exact level.".to_string()
            })
    } else if assess.is_tie && !assess.target_lines.is_empty() {
        let ilv_tag = assess
            .target_ilvl
            .map(|l| format!(" at **iLv {l}**"))
            .unwrap_or_default();
        let mods_joined = assess
            .target_lines
            .iter()
            .map(|m| format!("**{m}**"))
            .collect::<Vec<_>>()
            .join(" or ");
        let n = assess.target_lines.len();
        let odds_lbl = if n == 2 {
            "50/50 tie".to_string()
        } else {
            format!("1-in-{n} tie")
        };
        format!("⚠ **{odds_lbl}**{ilv_tag}: removes {mods_joined} at random.")
    } else if let Some(first) = assess.target_lines.first() {
        let ilv_tag = assess
            .target_ilvl
            .map(|l| format!(" (**iLv {l}**)"))
            .unwrap_or_default();
        format!("⚒ Removes **{first}**{ilv_tag}.")
    } else if !assess.summary.trim().is_empty() {
        format!("• {}", assess.summary.trim())
    } else {
        String::new()
    }
}

pub(super) fn build_whittling_unavailable_tooltip(
    report: &DeterministicCraftReport,
) -> RichTooltip {
    if !report.craftable && report.item.rarity == ItemRarity::Rare {
        RichTooltip::new(
            "Omen of Whittling (Item Locked)",
            "mechanic",
            format!(
                "This item is **{}** and cannot use Chaos Orbs or [[whittling|Omen of Whittling]].",
                report.status_label
            ),
        )
        .badge("Locked")
        .section(
            "Why Blocked",
            "✕ [[corrupted|Corrupted]], [[sanctified|Sanctified]], and Mirrored items permanently lock crafting currency.",
        )
        .keywords(&["whittling", "corrupted", "sanctified"])
    } else {
        let rar_lbl = match report.item.rarity {
            ItemRarity::Magic => "Magic (blue)",
            ItemRarity::Normal => "Normal (white)",
            ItemRarity::Unique | ItemRarity::Relic => "Unique",
            _ => "non-Rare",
        };
        explain_whittling_requires_rare(rar_lbl)
    }
}

fn attach_fracture_tooltip(
    widget: &impl IsA<gtk4::Widget>,
    f: &FractureOutcome,
    tips: &TooltipManager,
) {
    let denom = f.fracturable_mod_indices.len();
    let eligible = f.eligible;
    let trick = f.uses_unrevealed_desecrated_trick;
    let detail = f.summary.clone();
    tips.attach_dynamic(widget, move || {
        Some(explain_fracture_odds(eligible, denom, trick, &detail))
    });
}

/// Combined 2-Column `Whittling | Fracture` Hairline Strip for Compact Craft (`~38px`).
/// When `inline_bench_ui` is `Some`, docks the `⤢ Bench` expand button on the right edge so normal
/// craftable 3P/3S items reclaim the entire redundant `Craftable` status row.
fn build_compact_diag_strip(
    container: &GtkBox,
    report: &DeterministicCraftReport,
    inline_bench_ui: Option<OverlayUi>,
    tips: &TooltipManager,
) {
    let strip = GtkBox::new(Orientation::Horizontal, 0);
    strip.add_css_class("craft-diag-strip");

    // ── Left Cell (~58%): Whittling ──
    let left = GtkBox::new(Orientation::Vertical, 1);
    left.add_css_class("craft-diag-cell");
    left.add_css_class("first");
    left.set_hexpand(true);

    if !report.craftable || report.item.rarity != ItemRarity::Rare {
        let w_hdr = Label::new(Some("WHITTLING"));
        w_hdr.set_xalign(0.0);
        w_hdr.add_css_class("craft-diag-hdr");
        left.append(&w_hdr);

        let txt = if !report.craftable && report.item.rarity == ItemRarity::Rare {
            format!("Locked ({})", report.status_label)
        } else {
            "Requires Rare item".to_string()
        };
        let w_val = Label::new(Some(&txt));
        w_val.set_xalign(0.0);
        w_val.set_ellipsize(EllipsizeMode::End);
        w_val.set_max_width_chars(28);
        w_val.add_css_class("craft-diag-val");
        w_val.add_css_class("muted");
        left.append(&w_val);

        tips.attach(&left, build_whittling_unavailable_tooltip(report));
    } else {
        let w = &report.whittling;
        let w_hdr_txt = if w.blocked_by_unrevealed_desecrated {
            "WHITTLING · DESYNCED".to_string()
        } else if w.is_ambiguous {
            "WHITTLING · ALT+CTRL+C".to_string()
        } else if let Some(ilv) = w.target_ilvl {
            format!("WHITTLING · iLv {ilv}")
        } else {
            "WHITTLING".to_string()
        };
        let w_hdr = Label::new(Some(&w_hdr_txt));
        w_hdr.set_xalign(0.0);
        w_hdr.add_css_class("craft-diag-hdr");
        left.append(&w_hdr);

        let w_val_txt = if w.is_tie && w.target_lines.len() > 1 {
            let n = w.target_lines.len();
            if n == 2 {
                "2 tied mods (50/50)".to_string()
            } else {
                let pct = (100.0 / n as f64).round() as usize;
                format!("{n} tied mods ({pct}%)")
            }
        } else if let Some(single) = w.target_lines.first() {
            single.clone()
        } else {
            w.summary.clone()
        };
        let w_val = Label::new(Some(&w_val_txt));
        w_val.set_xalign(0.0);
        w_val.set_ellipsize(EllipsizeMode::End);
        w_val.set_max_width_chars(28);
        w_val.add_css_class("craft-diag-val");
        if w.blocked_by_unrevealed_desecrated {
            w_val.add_css_class("danger");
        } else if w.is_tie || w.is_ambiguous {
            w_val.add_css_class("warn");
        } else if w.target_indices.is_empty() {
            w_val.add_css_class("muted");
        }
        left.append(&w_val);

        // Clean, non-redundant tooltip with semantic icons (never stuff full summary into title).
        let mut detail_lines: Vec<String> = Vec::new();
        let primary = format_whittling_tip_line(w);
        if !primary.is_empty() {
            detail_lines.push(primary);
        }
        if let Some(ref sin) = report.whittling_sinistral
            && let Some(line) = sin.target_lines.first()
        {
            let lvl = sin
                .target_ilvl
                .map(|l| format!(" (**iLv {l}**)"))
                .unwrap_or_default();
            detail_lines.push(format!("🛡 **Sinistral Erasure** (Prefixes): {line}{lvl}"));
        }
        if let Some(ref dex) = report.whittling_dextral
            && let Some(line) = dex.target_lines.first()
        {
            let lvl = dex
                .target_ilvl
                .map(|l| format!(" (**iLv {l}**)"))
                .unwrap_or_default();
            detail_lines.push(format!("🛡 **Dextral Erasure** (Suffixes): {line}{lvl}"));
        }
        let tip_detail = detail_lines.join("\n");
        let is_ambig = w.is_ambiguous;
        let is_desec = w.blocked_by_unrevealed_desecrated;
        tips.attach_dynamic(&left, move || {
            Some(explain_whittling_target(
                "Omen of Whittling",
                &tip_detail,
                is_ambig,
                is_desec,
            ))
        });
    }
    strip.append(&left);

    // ── Right Cell (~42%): Fracture ──
    let right = GtkBox::new(Orientation::Vertical, 1);
    right.add_css_class("craft-diag-cell");
    right.add_css_class("sep");

    let f = &report.fracture;
    let f_hdr = Label::new(Some("FRACTURE"));
    f_hdr.set_xalign(0.0);
    f_hdr.add_css_class("craft-diag-hdr");
    right.append(&f_hdr);

    let denom = f.fracturable_mod_indices.len();
    let (f_val_txt, f_val_cls) = if f.eligible && f.uses_unrevealed_desecrated_trick {
        (format!("1/{denom} · 33.3% ★"), Some("good"))
    } else if f.eligible && denom > 0 {
        (
            format!("1/{denom} · {:.1}%", f.per_mod_probability * 100.0),
            None,
        )
    } else {
        let short = f
            .ineligible_reason
            .as_deref()
            .unwrap_or(&f.summary)
            .split('(')
            .next()
            .unwrap_or("Not eligible")
            .trim()
            .to_string();
        (short, Some("muted"))
    };
    let f_val = Label::new(Some(&f_val_txt));
    f_val.set_xalign(0.0);
    f_val.set_ellipsize(EllipsizeMode::End);
    f_val.set_max_width_chars(20);
    f_val.add_css_class("craft-diag-val");
    if let Some(cls) = f_val_cls {
        f_val.add_css_class(cls);
    }
    right.append(&f_val);

    attach_fracture_tooltip(&right, f, tips);
    strip.append(&right);

    if let Some(ui_c) = inline_bench_ui {
        let bench_btn = Button::with_label("⤢ Bench");
        bench_btn.add_css_class("drawer-collapse-btn");
        bench_btn.set_valign(Align::Center);
        bench_btn.set_margin_start(6);
        tips.attach(&bench_btn, explain_craft_expand_button(false));
        bench_btn.connect_clicked(move |_| ui_c.toggle_craft_expand());
        strip.append(&bench_btn);
    }

    container.append(&strip);
}

pub(super) fn build_whittling_strip(
    container: &GtkBox,
    label: &str,
    assess: &WhittlingAssessment,
    tips: &TooltipManager,
) {
    let strip = GtkBox::new(Orientation::Vertical, 1);
    strip.add_css_class("craft-strip");
    if assess.blocked_by_unrevealed_desecrated {
        strip.add_css_class("danger");
    } else if assess.is_ambiguous || assess.is_tie {
        strip.add_css_class("warn");
    } else if !assess.target_indices.is_empty() {
        strip.add_css_class("gold");
    }

    let top = GtkBox::new(Orientation::Horizontal, 6);
    let hdr = Label::new(Some(label));
    hdr.add_css_class("tbl-hdr");
    hdr.set_valign(Align::Center);
    top.append(&hdr);

    if let Some(ilvl) = assess.target_ilvl {
        let chip = Label::new(Some(&format!(
            "iLv {ilvl}{}",
            if assess.is_tie { " · TIE" } else { "" }
        )));
        chip.add_css_class("craft-risk-tag");
        chip.add_css_class(if assess.is_tie || assess.is_ambiguous {
            "warn"
        } else {
            "locked"
        });
        chip.set_valign(Align::Center);
        top.append(&chip);
    } else if assess.blocked_by_unrevealed_desecrated {
        let chip = Label::new(Some("DESYNCED"));
        chip.add_css_class("craft-risk-tag");
        chip.add_css_class("protect");
        chip.set_valign(Align::Center);
        top.append(&chip);
    } else if assess.is_ambiguous {
        let chip = Label::new(Some("ALT+CTRL+C"));
        chip.add_css_class("craft-risk-tag");
        chip.add_css_class("warn");
        chip.set_valign(Align::Center);
        top.append(&chip);
    }
    strip.append(&top);

    let main_txt = if !assess.target_lines.is_empty() {
        assess.target_lines.join("  |  ")
    } else {
        assess.summary.clone()
    };
    let body_l = Label::new(Some(&main_txt));
    body_l.set_xalign(0.0);
    body_l.set_wrap(true);
    body_l.set_max_width_chars(44);
    body_l.add_css_class("advice-text");
    strip.append(&body_l);

    let tip_title = if label.to_ascii_uppercase().contains("SINISTRAL") {
        "Sinistral Erasure"
    } else if label.to_ascii_uppercase().contains("DEXTRAL") {
        "Dextral Erasure"
    } else {
        "Omen of Whittling"
    };
    let tip_detail = format_whittling_tip_line(assess);
    let is_ambig = assess.is_ambiguous;
    let is_desec = assess.blocked_by_unrevealed_desecrated;
    tips.attach_dynamic(&strip, move || {
        Some(explain_whittling_target(
            tip_title,
            &tip_detail,
            is_ambig,
            is_desec,
        ))
    });
    container.append(&strip);
}

pub(super) fn build_fracture_strip(
    container: &GtkBox,
    report: &DeterministicCraftReport,
    tips: &TooltipManager,
) {
    let f = &report.fracture;
    let strip = GtkBox::new(Orientation::Horizontal, 6);
    strip.add_css_class("craft-strip");
    if f.eligible && f.uses_unrevealed_desecrated_trick {
        strip.add_css_class("good");
    } else if f.eligible {
        strip.add_css_class("gold");
    }

    let hdr = Label::new(Some("FRACTURE"));
    hdr.add_css_class("tbl-hdr");
    hdr.set_valign(Align::Center);
    strip.append(&hdr);

    let denom = f.fracturable_mod_indices.len();
    let txt = if f.eligible && f.uses_unrevealed_desecrated_trick {
        format!("1/{denom} = 33.3% (Unrevealed Desecrated trick!)")
    } else if f.eligible && denom > 0 {
        format!(
            "1/{denom} = {:.1}% per eligible mod",
            f.per_mod_probability * 100.0
        )
    } else {
        f.ineligible_reason
            .clone()
            .unwrap_or_else(|| f.summary.clone())
    };
    let val_l = Label::new(Some(&txt));
    val_l.set_xalign(0.0);
    val_l.set_hexpand(true);
    val_l.set_wrap(true);
    val_l.set_max_width_chars(34);
    val_l.add_css_class(if f.eligible && f.uses_unrevealed_desecrated_trick {
        "diff-pos"
    } else if f.eligible {
        "advice-text"
    } else {
        "subtitle"
    });
    strip.append(&val_l);

    attach_fracture_tooltip(&strip, f, tips);
    container.append(&strip);
}

/// Clean Fixed-Column `MOD RISK LADDER`.
pub(super) fn build_mod_risk_ladder(
    container: &GtkBox,
    report: &DeterministicCraftReport,
    detailed: bool,
    tips: &TooltipManager,
) {
    container.append(&craft_section_header(
        "MOD RISK LADDER",
        RichTooltip::new(
            "PoB 2 Mod Removal Risk Ladder",
            "mechanic",
            "Ranks every explicit mod from safest to lose (top) to costliest to lose (bottom).",
        )
        .section(
            "How To Read",
            "✓ Top rows are safest to remove with Annul, Chaos, [[whittling]], or [[crystallisation]]\n★ Bottom rows protect your biggest DPS, EHP, or [[resistance_cap]] breakpoints\n⚒ Gold **i##** marks the lowest mod level hit first by Omen of Whittling",
        )
        .note("Press **Alt+Ctrl+C** in game if merged hybrid mods need exact level splits.")
        .keywords(&["whittling", "fracturing_orb", "crystallisation", "resistance_cap"]),
        tips,
    ));

    let ranked = rank_mod_risks(report);
    if ranked.is_empty() {
        let msg = if report.item.unidentified {
            "Unidentified item: identify first to inspect modifiers and PoB removal risk."
        } else {
            "No explicit modifiers on this base yet."
        };
        let empty = Label::new(Some(msg));
        empty.set_xalign(0.0);
        empty.set_wrap(true);
        empty.add_css_class("subtitle");
        container.append(&empty);
        return;
    }

    let list = GtkBox::new(Orientation::Vertical, 1);
    for r in ranked {
        let row = GtkBox::new(Orientation::Vertical, 1);
        row.add_css_class("craft-risk-row");
        row.add_css_class(r.row_risk_css);

        let top = GtkBox::new(Orientation::Horizontal, 4);

        // Fixed Col 1: PRE / SUF
        let (slot_code, side_cls) = slot_short_code(r.slot);
        let slot_l = Label::new(Some(slot_code));
        slot_l.add_css_class("affix-kind");
        if let Some(c) = side_cls {
            slot_l.add_css_class(c);
        }
        slot_l.set_valign(Align::Center);
        top.append(&slot_l);

        // Fixed Col 2: T#
        let tier_txt = r
            .tier_rank
            .map(|t| format!("T{t}"))
            .unwrap_or_else(|| "–".to_string());
        let tier_l = Label::new(Some(&tier_txt));
        tier_l.add_css_class("affix-tier");
        if let Some(c) = side_cls {
            tier_l.add_css_class(c);
        }
        tier_l.set_valign(Align::Center);
        top.append(&tier_l);

        // Fixed Col 3: i# (gold highlight when lowest Whittling iLv!)
        let ilv_txt = r
            .tier_ilvl
            .map(|l| format!("i{l}"))
            .unwrap_or_else(|| "–".to_string());
        let ilv_l = Label::new(Some(&ilv_txt));
        ilv_l.add_css_class("craft-risk-ilv");
        if r.is_whittle_target {
            ilv_l.add_css_class("whittle-min");
        }
        ilv_l.set_xalign(0.0);
        ilv_l.set_valign(Align::Center);
        top.append(&ilv_l);

        // Flexible Col 4: Clean stat line (NO duplicate `(T2 · iLv 72)` suffix!)
        let line_l = Label::new(Some(&r.line));
        line_l.set_xalign(0.0);
        line_l.set_hexpand(true);
        line_l.set_ellipsize(EllipsizeMode::End);
        line_l.set_max_width_chars(if detailed { 28 } else { 24 });
        line_l.add_css_class("advice-text");
        top.append(&line_l);

        // Right Col 5: PoB Delta
        let (delta_txt, delta_cls) = if detailed {
            format_headline_delta(&r)
        } else {
            format_compact_delta(&r)
        };
        let top_shows_uncaps = delta_txt.starts_with("Uncaps ");
        let delta_l = Label::new(Some(&delta_txt));
        delta_l.add_css_class(delta_cls);
        delta_l.set_margin_start(8);
        delta_l.set_halign(Align::End);
        delta_l.set_valign(Align::Center);
        top.append(&delta_l);

        // Right Col 6: Plain right-aligned role flag
        if !r.role_label.is_empty() {
            let role_l = Label::new(Some(r.role_label));
            role_l.add_css_class("craft-risk-flag");
            if !r.role_css.is_empty() {
                role_l.add_css_class(r.role_css);
            }
            role_l.set_margin_start(4);
            role_l.set_xalign(1.0);
            role_l.set_valign(Align::Center);
            top.append(&role_l);
        }
        row.append(&top);

        if detailed && r.has_pob_delta {
            let mh_str = if r.max_hit_delta >= 0.0 {
                format!("+{}", fmt_num(r.max_hit_delta))
            } else {
                format!("-{}", fmt_num(r.max_hit_delta.abs()))
            };
            let mut sub = format!(
                "DPS {}  ·  EHP {}  ·  Max Hit {mh_str}",
                fmt_pct(r.dps_delta_pct),
                fmt_pct(r.ehp_delta_pct),
            );
            if !r.res_uncapped.is_empty() && !top_shows_uncaps {
                sub.push_str(&format!("  ·  Uncaps {}", r.res_uncapped.join(", ")));
            }
            if r.is_bloodmarked {
                sub.push_str("  ·  Bloodmarked");
            } else if r.is_desecrated {
                sub.push_str("  ·  Desecrated");
            }
            let sub_l = Label::new(Some(&sub));
            sub_l.set_xalign(0.0);
            sub_l.set_margin_start(28);
            sub_l.set_wrap(true);
            sub_l.add_css_class("subtitle");
            row.append(&sub_l);
        }

        let mod_line = r.line.clone();
        let dps = r.dps_delta_pct;
        let ehp = r.ehp_delta_pct;
        let mh = r.max_hit_delta;
        let uncap = r.res_uncapped.clone();
        let is_whittle = r.is_whittle_target;
        let is_frac = r.is_fractured;
        let has_pob = r.has_pob_delta;
        tips.attach_dynamic(&row, move || {
            Some(explain_mod_risk_row_with_status(
                &mod_line, dps, ehp, mh, &uncap, is_whittle, is_frac, has_pob,
            ))
        });
        list.append(&row);
    }
    container.append(&list);
}

pub(super) fn build_pre_lock_guard(
    container: &GtkBox,
    checklist: &[PreLockCheckItem],
    show_details: bool,
    tips: &TooltipManager,
) {
    let applicable: Vec<&PreLockCheckItem> = checklist.iter().filter(|c| c.applicable).collect();
    if applicable.is_empty() {
        return;
    }
    container.append(&craft_section_header(
        "PRE-SANCTIFY / PRE-VAAL GUARD",
        RichTooltip::new(
            "Pre-Lock 4-Point Guard",
            "mechanic",
            "Checks 4 permanent steps before locking this item with a Vaal Orb or [[sanctification|Omen of Sanctification]].",
        )
        .section(
            "Checklist",
            "⚒ Max [[quality|Quality]] and Artificer [[sockets_runes|Sockets]]\n✦ [[amulet_anoint|Amulet Anoint]] (Amulets) and socketed Runes or Soul Cores\n✕ Once [[corrupted|Corrupted]] or [[sanctified|Sanctified]], missed steps cannot be fixed",
        )
        .keywords(&["sanctification", "corrupted", "quality", "sockets_runes", "amulet_anoint"]),
        tips,
    ));

    let pill_row = GtkBox::new(Orientation::Horizontal, 5);
    pill_row.set_halign(Align::Start);
    for item in &applicable {
        let pill = Label::new(Some(&short_prelock_pill_text(item)));
        pill.add_css_class("craft-lock-pill");
        pill.add_css_class(if item.passed { "done" } else { "todo" });
        let lbl = item.label.clone();
        let passed = item.passed;
        let detail = item.detail.clone();
        tips.attach_dynamic(&pill, move || {
            Some(explain_pre_lock_item(&lbl, passed, &detail))
        });
        pill_row.append(&pill);
    }
    container.append(&pill_row);

    if show_details {
        let mut details: Vec<String> = Vec::new();
        for item in &applicable {
            if !item.passed {
                let d = item.detail.trim();
                if !d.is_empty() && !details.iter().any(|prev| prev.eq_ignore_ascii_case(d)) {
                    details.push(d.to_string());
                }
            }
        }
        if !details.is_empty() {
            let merged = format!("↳ {}", details.join(" · "));
            let dl = Label::new(Some(&merged));
            dl.set_xalign(0.0);
            dl.set_wrap(true);
            dl.set_max_width_chars(56);
            dl.add_css_class("subtitle");
            container.append(&dl);
        }
    }
}

/// Conditional 1-line Compact Plan Tracker bar (0px when no plan is pinned!).
fn build_compact_plan_tracker(
    container: &GtkBox,
    pinned: &PinnedCraftPlan,
    div_rate: f64,
    ui: OverlayUi,
    tips: &TooltipManager,
) {
    let btn = Button::new();
    btn.add_css_class("craft-plan-tracker");
    btn.set_hexpand(true);

    let row = GtkBox::new(Orientation::Horizontal, 6);
    let step_text = pinned
        .last_diff
        .as_ref()
        .map(|d| d.next_step_line.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&pinned.plan.compact_tracker_line);
    let est_ex = pinned
        .plan
        .mc_summary
        .as_ref()
        .map(|m| m.p50_ex)
        .unwrap_or(pinned.plan.expected_cost_ex);
    let line = format!(
        "PLAN · {step_text} · Est {}",
        format_price_ex(est_ex, div_rate)
    );

    let lbl = Label::new(Some(&line));
    lbl.set_xalign(0.0);
    lbl.set_hexpand(true);
    lbl.set_ellipsize(EllipsizeMode::End);
    lbl.set_max_width_chars(44);
    lbl.add_css_class("tbl-new");
    row.append(&lbl);

    let mut outcome_note: Option<String> = None;
    if let Some(ref diff) = pinned.last_diff {
        let (badge_txt, badge_cls) = match diff.outcome {
            CraftProgressOutcome::Hit => ("✓ Hit!", Some("diff-pos")),
            CraftProgressOutcome::Miss => ("⚠ Miss", Some("diff-warn")),
            CraftProgressOutcome::Bricked => ("✕ Bricked", Some("diff-neg")),
            CraftProgressOutcome::Unchanged => ("", None),
        };
        if !badge_txt.is_empty() {
            let b = Label::new(Some(badge_txt));
            if let Some(cls) = badge_cls {
                b.add_css_class(cls);
            }
            b.set_valign(Align::Center);
            row.append(&b);
            let mut parts = Vec::new();
            if !diff.added_mods.is_empty() {
                parts.push(format!("Added: {}", diff.added_mods.join(", ")));
            }
            if !diff.removed_mods.is_empty() {
                parts.push(format!("Removed: {}", diff.removed_mods.join(", ")));
            }
            if !parts.is_empty() {
                outcome_note = Some(parts.join(" · "));
            }
        }
    }

    btn.set_child(Some(&row));
    let tracker_owned = line.clone();
    tips.attach_dynamic(&btn, move || {
        Some(explain_compact_plan_tracker(
            &tracker_owned,
            outcome_note.as_deref(),
        ))
    });
    btn.connect_clicked(move |_| ui.open_craft_subtab_expanded(CraftSubTab::PlanAndRisk));
    container.append(&btn);
}

/// **Mode 1 — De-Boxed Compact `⚒ Craft` View** (`510px`, fits in `<= 365px`, `KeyboardMode::None`).
#[allow(clippy::too_many_arguments)]
pub(super) fn build_compact_craft_view(
    body: &GtkBox,
    report: &DeterministicCraftReport,
    move_goal: CraftMoveGoal,
    eval_ctx: CraftEvalContext,
    pinned: Option<&PinnedCraftPlan>,
    divine_ex_rate: f64,
    ui: OverlayUi,
    tips: &TooltipManager,
    scroll_max_h: i32,
) {
    let inner = GtkBox::new(Orientation::Vertical, 3);

    // 1. Conditional 1-Row Status Bar ONLY when non-default (locked/Corrupted/Unique or asymmetric
    //    caps like 4P/2S Dusk). On normal 3P/3S craftable items, `⤢ Bench` docks cleanly inline
    //    inside the Whittling | Fracture strip to reclaim a full vertical row!
    let show_status_bar = compact_craft_needs_status_bar(report);
    if show_status_bar {
        let status_bar = GtkBox::new(Orientation::Horizontal, 6);
        status_bar.add_css_class("craft-status-bar");

        let (status_txt, status_cls) = format_compact_craft_status(report);
        let status_l = Label::new(Some(&status_txt));
        status_l.set_xalign(0.0);
        status_l.set_hexpand(true);
        status_l.set_ellipsize(EllipsizeMode::End);
        status_l.add_css_class("craft-status-txt");
        status_l.add_css_class(status_cls);
        status_l.set_valign(Align::Center);
        tips.attach(
            &status_l,
            RichTooltip::new(
                format!("Craft Status: {}", report.status_label),
                "mechanic",
                format!(
                    "**{}** (iLv {}) with **{}P / {}S** open slots.",
                    report.item.base_name,
                    report.item.ilvl,
                    report.item.open_prefixes,
                    report.item.open_suffixes,
                ),
            )
            .section(
                "Base Caps",
                format!(
                    "⚒ Total [[craft_base_caps|affix cap]]: **{}P / {}S** ({}P / {}S [[open_affix|open]])\n✦ Tier unlocks follow [[ilvl_breakpoints|Item Level {}]]",
                    report.item.max_prefixes,
                    report.item.max_suffixes,
                    report.item.open_prefixes,
                    report.item.open_suffixes,
                    report.item.ilvl,
                ),
            )
            .keywords(&["craft_base_caps", "ilvl_breakpoints", "open_affix"]),
        );
        status_bar.append(&status_l);

        let expand_btn = Button::with_label("⤢ Craft Bench");
        expand_btn.add_css_class("drawer-collapse-btn");
        expand_btn.set_valign(Align::Center);
        tips.attach(&expand_btn, explain_craft_expand_button(false));
        {
            let ui_c = ui.clone();
            expand_btn.connect_clicked(move |_| ui_c.toggle_craft_expand());
        }
        status_bar.append(&expand_btn);
        inner.append(&status_bar);
    }

    // 2. Conditional Safety Warnings (0px when clean)
    if !report.safety_warnings.is_empty() {
        build_safety_warnings(&inner, &report.safety_warnings, tips);
    }

    // 3. Conditional 1-Line Compact Plan Tracker (0px when no plan pinned matching this item)
    if let Some(pin) = pinned.filter(|p| p.matches_item(&report.item)) {
        build_compact_plan_tracker(&inner, pin, divine_ex_rate, ui.clone(), tips);
    }

    // 4. Combined 2-Column Whittling | Fracture Hairline Strip (~38px)
    build_compact_diag_strip(&inner, report, (!show_status_bar).then(|| ui.clone()), tips);

    // 5. Dual-goal TOP NEXT MOVES (`My Build` vs `Profit`, Top 3, with Worth-It banner)
    build_next_moves_section(
        &inner,
        report,
        move_goal,
        eval_ctx,
        divine_ex_rate,
        3,
        false,
        true,
        ui,
        tips,
    );

    // 6. Clean Fixed-Column MOD RISK LADDER · SAFEST → COSTLIEST TO LOSE
    build_mod_risk_ladder(&inner, report, false, tips);

    // 7. Conditional 1-line Pre-Vaal warning ONLY when lockable Rare/Unique is full/nearly full
    //    AND has >= 1 failing applicable check
    if compact_pre_vaal_should_show(&report.item) {
        let failing: Vec<String> = report
            .pre_lock_checklist
            .iter()
            .filter(|c| c.applicable && !c.passed)
            .map(short_prelock_pill_text)
            .collect();
        if !failing.is_empty() {
            let warn_line = Label::new(Some(&format!("Pre-Vaal: {}", failing.join(" · "))));
            warn_line.set_xalign(0.0);
            warn_line.set_ellipsize(EllipsizeMode::End);
            warn_line.add_css_class("diff-warn");
            tips.attach(
                &warn_line,
                RichTooltip::new(
                    "Pre-Vaal / Pre-Sanctify Check",
                    "mechanic",
                    "Finish Quality, Sockets, Anoint, and Runes before permanently locking this item.",
                )
                .section(
                    "Before You Lock",
                    "⚒ Max [[quality|Quality]], punch [[sockets_runes|Sockets]], instill [[amulet_anoint|Anoint]], and socket Runes\n✕ [[corrupted|Corruption]] and [[sanctification|Sanctification]] permanently block these upgrades",
                )
                .keywords(&["sanctification", "quality", "sockets_runes", "amulet_anoint"]),
            );
            inner.append(&warn_line);
        }
    }

    wrap_craft_scroll_scaled(body, &inner, scroll_max_h);
}
