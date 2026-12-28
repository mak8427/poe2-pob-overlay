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
    HeroKpiSlot, build_summary_body, build_tablet_relic_body, build_tablet_relic_kpis,
    build_waystone_body, build_waystone_kpis, new_hero_kpi_slots, update_hero_kpi_slots,
};

use crate::craft::BuildCraftWorth;
use crate::pob::archetypes::{ItemDemandReport, human_affix_label};
use crate::types::{
    AffixTier, AffixType, BaseCraftHint, ItemRarity, RankedAffix, SlotEvaluation,
    SummaryProfitSignal,
};
use crate::ui::OverlayUi;
use crate::ui::craft_tab::CraftMoveGoal;
use crate::ui::tooltip::TooltipManager;
use crate::ui::tooltip_content::{
    RichTooltip, explain_affix, explain_base_craft_hint, explain_meta_demand, explain_skill_row,
    explain_stat_metric, explain_summary_craft_callout,
};
use gtk4::prelude::*;
use gtk4::{Align, Box as GtkBox, Button, Label, Orientation};
use std::borrow::Cow;
use std::rc::Rc;

/// Lazily builds `explain_stat_metric` ONLY when a user hovers the row box (1 motion controller
/// per row instead of 4 per-cell controllers, eliminating horizontal inter-cell hover flicker).
fn attach_stat_row_tooltip(
    row: &GtkBox,
    tips: &TooltipManager,
    name: Cow<'static, str>,
    now_s: String,
    new_s: String,
) {
    tips.attach_dynamic(row, move || {
        Some(explain_stat_metric(&name, Some(&now_s), Some(&new_s)))
    });
}

/// Lazily builds `explain_skill_row` ONLY on hover using 1 motion controller on the row box.
fn attach_skill_row_tooltip(row: &GtkBox, tips: &TooltipManager, sk: &crate::types::SkillDelta) {
    let data = sk.clone();
    tips.attach_dynamic(row, move || Some(explain_skill_row(&data)));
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
        let tier_cls = match af.tier {
            AffixTier::Unique => "tier-unique",
            AffixTier::Rare => "tier-rare",
            AffixTier::Magic => "tier-magic",
            AffixTier::Normal => "tier-normal",
        };
        let row_w = GtkBox::new(Orientation::Horizontal, 6);
        row_w.add_css_class("affix-row");
        row_w.add_css_class(tier_cls);

        let kind_l = Label::new(Some(af.affix_type.as_str()));
        kind_l.add_css_class("affix-kind");
        // Trade-style prefix / suffix tint (P# red, S# blue in the `poe2` theme).
        let side_cls = match af.affix_type {
            AffixType::Prefix => Some("affix-pre"),
            AffixType::Suffix => Some("affix-suf"),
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
        txt_l.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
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
        tips.attach_dynamic(&row_w, move || {
            Some(explain_affix(&af_owned, slot_c.as_deref()))
        });
        abox.append(&row_w);
    }
}

pub(crate) fn should_show_meta_demand(demand: &ItemDemandReport) -> bool {
    !demand.matches.is_empty()
        && (demand.features.matching_build_count > 0 || demand.features.combo_enabler_score >= 0.50)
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
        "Elemental Resistances"
        | "Fire Resistance"
        | "Cold Resistance"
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

/// Instant (`< 0.1 ms`) Summary-tab build-craft worthiness signal synthesized from the already
/// computed PoB `SlotEvaluation` and `BaseCraftHint` (no `CraftPool` or `PobEngine` lock needed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SummaryBuildCraftSignal {
    pub short_reason: String,
    pub detail_reason: String,
}

pub(crate) fn evaluate_summary_build_craft(
    eval: &SlotEvaluation,
    hint: Option<&BaseCraftHint>,
    char_level: i64,
    raw_decision: &str,
    cached_worth: Option<BuildCraftWorth>,
) -> Option<SummaryBuildCraftSignal> {
    let hint = hint?;
    if !hint.is_craftable || eval.simulated_socket {
        return None;
    }
    if matches!(
        cached_worth,
        Some(BuildCraftWorth::Skip | BuildCraftWorth::CautionLowBase)
    ) {
        return None;
    }

    let open = hint.open_prefixes.saturating_add(hint.open_suffixes);
    let open_tag = if hint.rarity == ItemRarity::Normal {
        "blank base".to_string()
    } else if hint.rarity == ItemRarity::Magic {
        "Magic canvas".to_string()
    } else {
        format!("{}P/{}S open", hint.open_prefixes, hint.open_suffixes)
    };
    let no_hard_blockers = eval.blockers.is_empty();
    let is_upgrade_or_sidegrade = matches!(raw_decision, "good" | "analyze");

    // 1. Direct Upgrade / Sidegrade with crafting headroom (scales cleanly from campaign to T15+)
    let min_ilvl = if raw_decision == "good" {
        (char_level - 18).clamp(25, 70)
    } else {
        (char_level - 10).clamp(45, 75)
    };
    if is_upgrade_or_sidegrade
        && no_hard_blockers
        && hint.ilvl >= min_ilvl
        && (open > 0 || matches!(hint.rarity, ItemRarity::Magic | ItemRarity::Normal))
    {
        let (short, detail) = if hint.rarity == ItemRarity::Magic {
            (
                format!("Magic {} · Greater Essence or Regal", eval.slot),
                format!(
                    "Magic {} (iLv {}) with room to upgrade via Greater Essence or Regal",
                    eval.slot, hint.ilvl
                ),
            )
        } else if raw_decision == "good" {
            (
                format!("Upgrade ({open_tag}) · finish with Exalt or Bone"),
                format!(
                    "Already an upgrade for {} with {open_tag} (iLv {}) and safe craft upside",
                    eval.slot, hint.ilvl
                ),
            )
        } else {
            (
                format!("Sidegrade ({open_tag}) · strong craft upside"),
                format!(
                    "Close {} sidegrade with {open_tag} (iLv {}) that can beat equipped gear with 1 hit",
                    eval.slot, hint.ilvl
                ),
            )
        };
        return Some(SummaryBuildCraftSignal {
            short_reason: short,
            detail_reason: detail,
        });
    }

    // 2. Build-aligned project Rare (even if currently worse than a finished 6-mod equipped item)
    let proj_min_ilvl = (char_level - 8).clamp(68, 78);
    let guide_fit = eval.guide_match.as_ref().map(|g| g.match_pct).unwrap_or(0);
    let good_affixes = eval
        .ranked_affixes
        .iter()
        .filter(|a| matches!(a.tier, AffixTier::Unique | AffixTier::Rare))
        .count();
    if hint.rarity == ItemRarity::Rare
        && open >= 1
        && no_hard_blockers
        && hint.ilvl >= proj_min_ilvl
        && (guide_fit >= 60
            || good_affixes >= 2
            || cached_worth == Some(BuildCraftWorth::WorthCrafting))
    {
        let why = if guide_fit >= 60 {
            format!("{guide_fit}% build fit")
        } else if good_affixes >= 2 {
            format!("{good_affixes} key build mods")
        } else {
            "high craft upside".to_string()
        };
        return Some(SummaryBuildCraftSignal {
            short_reason: format!("{why} · {open_tag} · {} project", eval.slot),
            detail_reason: format!(
                "Matches {} priorities ({why}) with {open_tag} at iLv {}",
                eval.slot, hint.ilvl
            ),
        });
    }

    // 3. Endgame base / Fractured / Exceptional / Magic Canvas matching a usable build slot
    let usable_for_build = raw_decision != "unusable" && no_hard_blockers;
    if usable_for_build
        && hint.worth_crafting
        && (guide_fit >= 50
            || matches!(
                hint.badge.as_str(),
                "FRACTURED BASE" | "EXCEPTIONAL BASE" | "MAGIC CANVAS"
            )
            || (hint.badge == "CRAFT BASE!"
                && matches!(hint.rarity, ItemRarity::Normal | ItemRarity::Magic)))
    {
        let tag = if hint.badge.trim().is_empty() {
            "Endgame base"
        } else {
            hint.badge.trim()
        };
        return Some(SummaryBuildCraftSignal {
            short_reason: format!("{tag} (iLv {}) · {} craft base", hint.ilvl, eval.slot),
            detail_reason: format!(
                "{tag} at iLv {} fits your {} slot with room to craft target mods",
                hint.ilvl, eval.slot
            ),
        });
    }

    None
}

pub(crate) fn summary_has_craft_callout(
    eval: &SlotEvaluation,
    hint: Option<&BaseCraftHint>,
    char_level: i64,
    raw_decision: &str,
    profit: Option<&SummaryProfitSignal>,
    cached_worth: Option<BuildCraftWorth>,
) -> bool {
    profit.is_some()
        || evaluate_summary_build_craft(eval, hint, char_level, raw_decision, cached_worth)
            .is_some()
        || hint.is_some_and(|h| h.worth_crafting)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_summary_craft_callout(
    body: &GtkBox,
    eval: &SlotEvaluation,
    hint: Option<&BaseCraftHint>,
    char_level: i64,
    raw_decision: &str,
    sell_callout_shown: bool,
    profit: Option<&SummaryProfitSignal>,
    cached_worth: Option<BuildCraftWorth>,
    ui: OverlayUi,
    tips: &TooltipManager,
) {
    let build_sig =
        evaluate_summary_build_craft(eval, hint, char_level, raw_decision, cached_worth);

    // If neither Build Craft nor Profit Craft fired, fall back cleanly to the Base Hint strip
    // (suppressing redundant generic `CRAFT BASE!` when the `SELL!` banner is already visible).
    if build_sig.is_none() && profit.is_none() {
        if let Some(h) = hint.filter(|h| should_show_base_craft_hint(h)) {
            if sell_callout_shown && h.badge == "CRAFT BASE!" {
                return;
            }
            if h.worth_crafting {
                let strip = GtkBox::new(Orientation::Horizontal, 6);
                strip.add_css_class("base-hint-strip");

                let left = GtkBox::new(Orientation::Horizontal, 6);
                left.set_hexpand(true);
                let badge_txt = if !h.badge.trim().is_empty() {
                    h.badge.trim().to_string()
                } else {
                    format!("iLv {}", h.ilvl)
                };
                let badge = Label::new(Some(&badge_txt));
                badge.add_css_class("base-hint-badge");
                badge.add_css_class("good");
                badge.set_valign(Align::Center);
                left.append(&badge);

                let headline = if !h.headline.trim().is_empty() {
                    h.headline.trim()
                } else {
                    h.drop_tier_note.as_deref().unwrap_or("")
                };
                let hl = Label::new(Some(headline));
                hl.set_xalign(0.0);
                hl.set_hexpand(true);
                hl.set_wrap(true);
                hl.set_max_width_chars(44);
                hl.add_css_class("advice-text");
                left.append(&hl);
                tips.attach(&left, explain_base_craft_hint(h));
                strip.append(&left);

                let btn = Button::with_label("⚒ Craft");
                btn.add_css_class("hdr-btn");
                btn.add_css_class("craft-callout-btn");
                btn.set_valign(Align::Center);
                tips.attach(
                    &btn,
                    RichTooltip::new(
                        "Inspect Base in Craft Tab",
                        "control",
                        "Opens the Craft tab ([[hud_pin|pinned]]) to view top [[ilvl_breakpoints|iLv rolls]], Essences, and [[craft_goal_profit|profit moves]].",
                    )
                    .keywords(&["craft_goal_profit", "ilvl_breakpoints", "hud_pin"]),
                );
                let ui_c = ui.clone();
                btn.connect_clicked(move |_| ui_c.open_craft_tab_pinned(CraftMoveGoal::ForProfit));
                strip.append(&btn);
                body.append(&strip);
            } else {
                build_base_hint_strip(body, h, tips);
            }
        }
        return;
    }

    let strip = GtkBox::new(Orientation::Horizontal, 6);
    strip.add_css_class("craft-callout-strip");
    let (tone_cls, badge_txt, headline_txt) = match (&build_sig, profit) {
        (Some(b), Some(p)) => (
            "both",
            "⚒ BUILD + PROFIT",
            format!("{} · {}", b.short_reason, p.summary_line),
        ),
        (Some(b), None) => ("build", "⚒ BUILD CRAFT", b.short_reason.clone()),
        (None, Some(p)) => ("profit", "⚒ PROFIT CRAFT", p.summary_line.clone()),
        (None, None) => unreachable!(),
    };
    strip.add_css_class(tone_cls);

    // Attach EU5 tooltip strictly to the left text+badge sibling (never the outer strip
    // containing CTA buttons) so moving onto `[Build →]` / `[Profit →]` never drops hover!
    let left = GtkBox::new(Orientation::Horizontal, 6);
    left.set_hexpand(true);

    let badge = Label::new(Some(badge_txt));
    badge.add_css_class("craft-callout-badge");
    badge.add_css_class(tone_cls);
    badge.set_valign(Align::Center);
    left.append(&badge);

    let hl = Label::new(Some(&headline_txt));
    hl.set_xalign(0.0);
    hl.set_hexpand(true);
    hl.set_wrap(true);
    hl.set_max_width_chars(44);
    hl.add_css_class("craft-callout-text");
    left.append(&hl);

    tips.attach(
        &left,
        explain_summary_craft_callout(
            build_sig.as_ref().map(|b| b.detail_reason.as_str()),
            profit,
            hint,
        ),
    );
    strip.append(&left);

    let actions = GtkBox::new(Orientation::Horizontal, 4);
    actions.set_valign(Align::Center);
    if build_sig.is_some() {
        let b_btn = Button::with_label("⚒ Build");
        b_btn.add_css_class("hdr-btn");
        b_btn.add_css_class("craft-callout-btn");
        b_btn.add_css_class("build");
        tips.attach(
            &b_btn,
            RichTooltip::new(
                "Craft For My Build",
                "control",
                "Opens [[craft_goal_build|My Build]] crafting ([[hud_pin|pinned]]) with PoB-ranked Essences, [[desecrated_mods|Bones]], and [[whittling|Whittling]] targets.",
            )
            .section(
                "What You Get",
                "⚔ Ranks safe orbs by real DPS and EHP gain on your character.\n⚒ Protects keeper mods before risky slams.",
            )
            .keywords(&["craft_goal_build", "desecrated_mods", "whittling", "hud_pin"]),
        );
        let ui_b = ui.clone();
        b_btn.connect_clicked(move |_| ui_b.open_craft_tab_pinned(CraftMoveGoal::ForMyBuild));
        actions.append(&b_btn);
    }
    if profit.is_some() {
        let p_btn = Button::with_label("◈ Profit");
        p_btn.add_css_class("hdr-btn");
        p_btn.add_css_class("craft-callout-btn");
        p_btn.add_css_class("profit");
        tips.attach(
            &p_btn,
            RichTooltip::new(
                "Craft For Profit",
                "control",
                "Opens [[craft_goal_profit|Profit Crafting]] ([[hud_pin|pinned]]) with expected value, orb costs, and live Trade checks.",
            )
            .section(
                "What You Get",
                "◈ Compares current [[fair_value]] against expected post-craft sale price.\n✓ Checks live Trade2 comps before spending currency.",
            )
            .keywords(&["craft_goal_profit", "fair_value", "hud_pin"]),
        );
        let ui_p = ui.clone();
        p_btn.connect_clicked(move |_| ui_p.open_craft_tab_pinned(CraftMoveGoal::ForProfit));
        actions.append(&p_btn);
    }
    strip.append(&actions);
    body.append(&strip);
}

pub(crate) fn should_show_base_craft_hint(hint: &BaseCraftHint) -> bool {
    (hint.worth_crafting || !hint.missed_breakpoints.is_empty() || hint.drop_tier_note.is_some())
        && (!hint.headline.trim().is_empty()
            || hint
                .drop_tier_note
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty()))
}

pub(crate) fn build_base_hint_strip(body: &GtkBox, hint: &BaseCraftHint, tips: &TooltipManager) {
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
