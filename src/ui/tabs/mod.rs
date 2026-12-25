mod breakdown;
mod guide;
mod price;
mod price_queue;
mod summary;
#[cfg(test)]
mod tests;

pub(crate) use breakdown::{build_breakdown_body, build_full_pob_body};
pub(crate) use guide::{GuideUiState, build_guide_body, format_preset_display_name};
pub(crate) use price::{PriceDraft, build_price_body, build_price_kpis};
pub(crate) use price_queue::{DumpQueueSort, PriceQueueUiState};
pub(crate) use summary::{
    build_hero_kpis, build_summary_body, build_tablet_relic_body, build_tablet_relic_kpis,
    build_waystone_body, build_waystone_kpis,
};

use crate::pob::archetypes::{ItemDemandReport, human_affix_label};
use crate::types::{BaseCraftHint, RankedAffix};
use crate::ui::tooltip::TooltipManager;
use crate::ui::tooltip_content::{
    explain_affix, explain_base_craft_hint, explain_meta_demand, explain_skill_row,
    explain_stat_metric,
};
use gtk4::prelude::*;
use gtk4::{Align, Box as GtkBox, Label, Orientation};
use std::borrow::Cow;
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
