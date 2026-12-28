use super::price_queue::build_breakage_strip;
use super::{
    append_affix_rows, build_meta_demand_strip, build_summary_craft_callout,
    should_show_meta_demand,
};
use crate::craft::BuildCraftWorth;
use crate::maps::{TabletRelicKind, TabletRelicReport, TabletTier, TabletVerdict};
use crate::pob::archetypes::ItemDemandReport;
use crate::pob::tiering;
use crate::types::{
    BaseCraftHint, PriceEstimate, SlotDecision, SlotEvaluation, SummaryProfitSignal,
    WaystoneReport, WaystoneSeverity,
};
use crate::ui::OverlayUi;
use crate::ui::assets::{
    CdnWarmState, ICON_FIXER_WARN, ICON_PRICE, currency_orb_widget, icon_button, icon_widget,
};
use crate::ui::format::{
    clean_zero, drops_res_cap, fmt_diff, fmt_num, fmt_pct, format_price_alt, format_price_ex,
    is_offline_estimate, is_sell_callout_threshold, key_changes, make_kpi, section_header_with_tip,
    sync_exclusive_css_class, wrap_scroll_scaled,
};
use crate::ui::maps_drawer::build_tablet_relic_scanner_card;
use crate::ui::scaling::scale_px;
use crate::ui::tooltip::TooltipManager;
use crate::ui::tooltip_content::{
    RichTooltip, explain_axis_chip, explain_copied_anoint, explain_guide_match, explain_hero_kpi,
    explain_stat_metric, explain_tablet_relic_report, explain_waystone_kpi, explain_waystone_mod,
    glossary_tooltip,
};
use gtk4::prelude::*;
use gtk4::{Align, Box as GtkBox, Grid, Label, Orientation};
use std::rc::Rc;

/// Persistent Hero KPI slot created once in `OverlayUi::build` and mutated in-place on
/// equipment renders (eliminating widget teardown and `SlotEvaluation` deep clones on `Ctrl+C`).
pub(crate) struct HeroKpiSlot {
    pub(crate) root: GtkBox,
    pub(crate) label: Label,
    pub(crate) value: Label,
    pub(crate) sub: Label,
}

impl HeroKpiSlot {
    fn new(first: bool) -> Self {
        let root = GtkBox::new(Orientation::Vertical, 0);
        root.add_css_class("kpi");
        root.add_css_class(if first { "first" } else { "sep" });
        let label = Label::new(None);
        label.set_xalign(0.0);
        label.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        label.add_css_class("kpi-label");
        let value = Label::new(None);
        value.set_xalign(0.0);
        value.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        value.add_css_class("kpi-val");
        let sub = Label::new(None);
        sub.set_xalign(0.0);
        sub.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        sub.add_css_class("kpi-sub");
        root.append(&label);
        root.append(&value);
        root.append(&sub);
        Self {
            root,
            label,
            value,
            sub,
        }
    }

    fn update(&self, lbl: &str, val: &str, sub: &str, tone: &str) {
        if self.label.text().as_str() != lbl {
            self.label.set_text(lbl);
        }
        if self.value.text().as_str() != val {
            self.value.set_text(val);
        }
        let active_tone = (!tone.is_empty()).then_some(tone);
        sync_exclusive_css_class(&self.value, &["pos", "neg", "warn"], active_tone);
        if self.sub.text().as_str() != sub {
            self.sub.set_text(sub);
        }
        let show_sub = !sub.is_empty();
        if self.sub.is_visible() != show_sub {
            self.sub.set_visible(show_sub);
        }
    }
}

pub(crate) fn new_hero_kpi_slots() -> [HeroKpiSlot; 4] {
    [
        HeroKpiSlot::new(true),
        HeroKpiSlot::new(false),
        HeroKpiSlot::new(false),
        HeroKpiSlot::new(false),
    ]
}

pub(crate) fn update_hero_kpi_slots(slots: &[HeroKpiSlot; 4], eval: &SlotEvaluation) {
    let d = &eval.deltas;
    // 1. Offense KPI (Combo if multi-skill else Main DPS)
    let (dps_lbl, dps_pct, old_v, new_v) = if eval.skills.len() > 1 && d.rotation_old_dps > 0.0 {
        (
            "COMBO DPS",
            d.rotation_dps_pct,
            d.rotation_old_dps,
            d.rotation_new_dps,
        )
    } else {
        ("DPS", d.dps_pct, d.old_dps, d.new_dps)
    };
    let disabled = old_v > 0.0 && new_v <= 0.0;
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
    slots[0].update(
        dps_lbl,
        &dps_val,
        &format!("{} → {}", fmt_num(old_v), fmt_num(new_v)),
        dps_tone,
    );

    // 2. EHP KPI (supports ∞ EHP)
    let (ehp_val, ehp_sub, ehp_tone) = if d.new_ehp_inf && !d.old_ehp_inf {
        (
            "∞".to_string(),
            format!("{} → ∞", fmt_num(d.old_ehp)),
            "pos",
        )
    } else if d.old_ehp_inf && !d.new_ehp_inf {
        (
            "-∞".to_string(),
            format!("∞ → {}", fmt_num(d.new_ehp)),
            "neg",
        )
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
    slots[1].update("EFF. HP", &ehp_val, &ehp_sub, ehp_tone);

    // 3. Worst Max Hit KPI
    let wm_diff = d.new_worst_max_hit - d.old_worst_max_hit;
    let wm_tone = if wm_diff > 10.0 {
        "pos"
    } else if wm_diff < -10.0 {
        "neg"
    } else {
        ""
    };
    slots[2].update(
        "MAX HIT",
        &fmt_diff(wm_diff, "", None),
        &format!(
            "{} → {}",
            fmt_num(d.old_worst_max_hit),
            fmt_num(d.new_worst_max_hit)
        ),
        wm_tone,
    );

    // 4. Resists / Spirit KPI (accurate old_cap vs new_cap resist uncap check)
    let res_sum = d.fire_res + d.cold_res + d.light_res + d.chaos_res;
    let drops_cap = drops_res_cap(
        d.old_fire_res,
        d.fire_res_max_old,
        d.new_fire_res,
        d.fire_res_max_new,
    ) || drops_res_cap(
        d.old_cold_res,
        d.cold_res_max_old,
        d.new_cold_res,
        d.cold_res_max_new,
    ) || drops_res_cap(
        d.old_light_res,
        d.light_res_max_old,
        d.new_light_res,
        d.light_res_max_new,
    );
    let spirit_break = d.old_spirit_unreserved >= 0.0 && d.new_spirit_unreserved < 0.0;
    let (r_lbl, r_val, r_sub, r_tone) = if spirit_break {
        (
            "SPIRIT ⚠",
            fmt_diff(d.spirit, "", None),
            format!("free {:.0}", clean_zero(d.new_spirit_unreserved, 0.5)),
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
    slots[3].update(r_lbl, &r_val, &r_sub, r_tone);
}

#[allow(dead_code)]
pub(crate) fn build_hero_kpis(container: &GtkBox, eval: &SlotEvaluation, tips: &TooltipManager) {
    let d = &eval.deltas;
    let eval_rc = Rc::new(eval.clone());
    // 1. Offense KPI (Combo if multi-skill else Main DPS)
    let (dps_lbl, dps_pct, old_v, new_v) = if eval.skills.len() > 1 && d.rotation_old_dps > 0.0 {
        (
            "COMBO DPS",
            d.rotation_dps_pct,
            d.rotation_old_dps,
            d.rotation_new_dps,
        )
    } else {
        ("DPS", d.dps_pct, d.old_dps, d.new_dps)
    };
    let disabled = old_v > 0.0 && new_v <= 0.0;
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
        (
            "∞".to_string(),
            format!("{} → ∞", fmt_num(d.old_ehp)),
            "pos",
        )
    } else if d.old_ehp_inf && !d.new_ehp_inf {
        (
            "-∞".to_string(),
            format!("∞ → {}", fmt_num(d.new_ehp)),
            "neg",
        )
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
    let drops_cap = drops_res_cap(
        d.old_fire_res,
        d.fire_res_max_old,
        d.new_fire_res,
        d.fire_res_max_new,
    ) || drops_res_cap(
        d.old_cold_res,
        d.cold_res_max_old,
        d.new_cold_res,
        d.cold_res_max_new,
    ) || drops_res_cap(
        d.old_light_res,
        d.light_res_max_old,
        d.new_light_res,
        d.light_res_max_new,
    );
    let spirit_break = d.old_spirit_unreserved >= 0.0 && d.new_spirit_unreserved < 0.0;
    let (r_lbl, r_val, r_sub, r_tone) = if spirit_break {
        (
            "SPIRIT ⚠",
            fmt_diff(d.spirit, "", None),
            format!("free {:.0}", clean_zero(d.new_spirit_unreserved, 0.5)),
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
    let bricks = ws
        .mods
        .iter()
        .filter(|m| m.severity == crate::types::WaystoneSeverity::Brick)
        .count();
    let warns = ws
        .mods
        .iter()
        .filter(|m| m.severity == crate::types::WaystoneSeverity::Warn)
        .count();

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
        "",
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
    let tier_tone = match tr.tier {
        TabletTier::S | TabletTier::A => "pos",
        TabletTier::B => "",
        TabletTier::C => "warn",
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
                .unwrap_or_else(|| "?".to_string()),
            "",
        ),
        TabletRelicKind::SekhemaRelic => (
            "FOOTPRINT",
            tr.relic_shape
                .map(|s| s.footprint().to_string())
                .unwrap_or_else(|| "?".to_string()),
            "",
        ),
    };
    let reach_k = make_kpi(third_lbl, &third_val, third_sub, "", false);
    tips.attach(&reach_k, explain_tablet_relic_report(tr, div_rate));
    container.append(&reach_k);

    let v_tone = match tr.verdict {
        TabletVerdict::KeepJuice | TabletVerdict::Sellable => "pos",
        TabletVerdict::Reforge => "warn",
        TabletVerdict::Solid | TabletVerdict::Craft => "",
    };
    let verdict_k = make_kpi(
        "ACTION",
        tr.verdict.as_str(),
        tr.rarity.as_str(),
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

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_summary_body(
    body: &GtkBox,
    eval: &SlotEvaluation,
    char_level: i64,
    raw_decision: &str,
    item_demand: Option<&ItemDemandReport>,
    base_craft_hint: Option<&BaseCraftHint>,
    summary_profit: Option<&SummaryProfitSignal>,
    cached_craft_worth: Option<BuildCraftWorth>,
    tablet_relic: Option<&TabletRelicReport>,
    sell_decision: Option<SlotDecision>,
    price: Option<&PriceEstimate>,
    sell_threshold_ex: f64,
    sell_hint: Option<&str>,
    compact: bool,
    ui: OverlayUi,
    tips: &TooltipManager,
    scale: f64,
    cdn_warm: &CdnWarmState,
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
        let tone = if eval.tier_report.is_some() {
            raw_decision
        } else {
            eval.decision.as_str()
        };
        let why_txt = if first.starts_with(['✓', '⚠', '✕', '⚔', '🛡', '✦', '⚒', '★', '◈', '•'])
        {
            first.to_string()
        } else if matches!(tone, "bad" | "unusable") {
            format!("✕ {first}")
        } else if tone == "analyze" {
            format!("✦ {first}")
        } else {
            format!("★ {first}")
        };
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
                "Simulated swap verdict on your active character.",
            )
            .section("Why", why_txt)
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
            tips.attach(
                &chip,
                explain_axis_chip(name, &ax.grade, ax.score, &ax.summary),
            );
            arow.append(&chip);
        }

        let sp = GtkBox::new(Orientation::Horizontal, 0);
        sp.set_hexpand(true);
        arow.append(&sp);

        let wv = tr.weakest_vector.trim();
        let arch = tr.archetype.trim();
        let meta_txt = if !wv.is_empty() && !arch.is_empty() {
            format!("{arch} · {wv}")
        } else if !arch.is_empty() {
            arch.to_string()
        } else {
            wv.to_string()
        };
        if !meta_txt.is_empty() {
            let ml = Label::new(Some(&meta_txt));
            ml.add_css_class("axis-meta");
            ml.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            ml.set_max_width_chars(30);
            let wv_full = wv
                .replace("Light Max Hit", "Lightning Max Hit")
                .replace("Phys Max Hit", "Physical Max Hit")
                .replace("Light Cap Broken", "Lightning Resist Cap Broken")
                .replace("Phys ", "Physical ");
            let summary_txt = if !arch.is_empty() {
                format!(
                    "Detected defense style: **{arch}** (from your PoB build). This gear slot accounts for **{:.0}%** of your overall upgrade score.",
                    tr.slot_leverage_pct
                )
            } else {
                format!(
                    "This gear slot accounts for **{:.0}%** of your overall build upgrade score.",
                    tr.slot_leverage_pct
                )
            };
            let mut prof_tip = RichTooltip::new(
                if wv.is_empty() {
                    "Build Defense Profile"
                } else {
                    "Build Profile & Weakest Defense"
                },
                "defense",
                summary_txt,
            )
            .keywords(&["weakest_vector", "max_hit", "verdict_tiers"]);
            if !wv.is_empty() {
                let wv_body = if wv.contains("Cap Broken") {
                    format!(
                        "🛡 **Biggest Survival Gap:** **{wv_full}**.\n• Your resistance is below the 75% cap, so incoming hits of this type deal heavy extra damage.\n✓ Capping this resistance first protects you more than stacking other defenses."
                    )
                } else if wv.contains("Spirit") {
                    format!(
                        "🛡 **Active Bottleneck:** **{wv_full}**.\n• Your [[spirit]] reservation is tight.\n✓ Adding or freeing Spirit keeps persistent buffs and auras active."
                    )
                } else {
                    format!(
                        "🛡 **Lowest One-Shot Limit:** **{wv_full}**.\n• This is the largest single hit of that damage type you can survive without dying, and it is currently your lowest of all damage types.\n✓ Raising this resist or your Life / Energy Shield pool improves survivability most."
                    )
                };
                prof_tip = prof_tip.section("What This Means", wv_body);
            }
            tips.attach(&ml, prof_tip);
            arow.append(&ml);
        }
        astrip.append(&arow);

        if let Some(focus_pill) = tiering::format_axis_focus_pill(tr, eval.upgrade_focus.as_ref()) {
            let fl = Label::new(Some(&format!("▸ Focus: {focus_pill}")));
            fl.add_css_class("axis-focus");
            fl.set_xalign(0.0);
            fl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            fl.set_max_width_chars(58);
            let focus_summary = eval
                .upgrade_focus
                .as_ref()
                .map(|f| f.summary.as_str())
                .unwrap_or(
                    "Shows which goal ([[mapping_axis|Mapping]], [[bossing_axis|Bossing]], or [[tankiness_axis|Tankiness]]) this swap improves most.",
                );
            tips.attach(
                &fl,
                RichTooltip::new("Upgrade Focus", "build", focus_summary).keywords(&[
                    "mapping_axis",
                    "bossing_axis",
                    "tankiness_axis",
                ]),
            );
            astrip.append(&fl);
        }

        if tr.mana_warning {
            let mw = Label::new(Some("⚠ Mana deficit: skill cost exceeds regen + leech"));
            mw.add_css_class("axis-mana-warn");
            mw.set_xalign(0.0);
            if let Some(t) = glossary_tooltip("mana_loop") {
                tips.attach(&mw, t);
            }
            astrip.append(&mw);
        }
        body.append(&astrip);
    } else if eval.decision == SlotDecision::Good
        && let Some(f) = eval.upgrade_focus.as_ref()
    {
        let fl = Label::new(Some(&format!("▸ Focus: {}", f.primary_axis)));
        fl.add_css_class("axis-focus");
        fl.set_xalign(0.0);
        fl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        fl.set_max_width_chars(58);
        tips.attach(
            &fl,
            RichTooltip::new("Upgrade Focus", "build", &f.summary).keywords(&[
                "mapping_axis",
                "bossing_axis",
                "tankiness_axis",
            ]),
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
                "Projected [[item_potential|power]] after adding [[quality|20% Quality]] and [[sockets_runes|Iron Runes]] to empty sockets.",
            )
            .badge(parts.join(" · "))
            .section(
                "Why It Matters",
                "✦ Compares a raw Q0 drop on equal footing against your upgraded equipped gear.\n✓ Prevents vendoring a drop that wins once socketed and qualitied.",
            )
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
    let mut sell_callout_shown = false;
    if not_locked
        && let Some(p) = price
        && is_sell_callout_threshold(false, sell_decision, p, sell_threshold_ex)
    {
        sell_callout_shown = true;
        let stalled_clear = p
            .sellability
            .as_ref()
            .filter(|s| {
                s.sell_prob_24h < 0.25 && s.clear_price_ex.is_finite() && s.clear_price_ex > 0.0
            })
            .map(|s| s.clear_price_ex.min(p.fair_ex));
        let display_ex = stalled_clear.unwrap_or(p.fair_ex);
        let fair = format_price_ex(display_ex, p.divine_ex_rate);
        let alt = format_price_alt(display_ex, p.divine_ex_rate);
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
            "Not an upgrade for you, but its [[fair_value]] clears your [[sell_callout|SELL! threshold]]. List on Trade instead of vendoring.",
        )
        .keywords(&["sell_callout", "sell_strictness", "fair_value", "meta_demand"]);
        if let Some(h) = sell_hint.filter(|s| !s.is_empty()) {
            sell_tip = sell_tip.section("Your Sell Floor", format!("◈ {h}"));
        }
        if has_warn {
            sell_tip = sell_tip
                .note("⚠ Suspected [[price_fixer]] listings were excluded from this floor.");
        }

        // Attach SELL! tooltip to left orb+label box (sibling of inspect_btn) so moving off
        // inspect_btn onto the banner re-triggers cleanly instead of dropping hover.
        let sell_left = GtkBox::new(Orientation::Horizontal, 6);
        sell_left.set_hexpand(true);
        tips.attach(&sell_left, sell_tip);

        let orb = currency_orb_widget(
            display_ex,
            p.divine_ex_rate,
            scale_px(20, scale, 14),
            cdn_warm,
        );
        orb.set_valign(Align::Center);
        sell_left.append(&orb);
        if has_warn {
            let w = icon_widget(ICON_FIXER_WARN, scale_px(13, scale, 10));
            w.set_valign(Align::Center);
            sell_left.append(&w);
        }

        let sl_txt = if is_offline_estimate(p) {
            format!("SELL! Est. {val_str} (offline est · check Trade)")
        } else if stalled_clear.is_some() {
            format!("SELL! Fast-Clear {val_str} · list on Trade")
        } else {
            format!("SELL! Worth {val_str} · list on Trade")
        };
        let sl = Label::new(Some(&sl_txt));
        sl.set_xalign(0.0);
        sl.set_hexpand(true);
        sl.set_wrap(true);
        sl.set_max_width_chars(48);
        sl.add_css_class("price-sell-text");
        sell_left.append(&sl);
        sbox.append(&sell_left);

        let inspect_btn = icon_button(ICON_PRICE, scale_px(12, scale, 10), "Price");
        inspect_btn.add_css_class("hdr-btn");
        inspect_btn.add_css_class("price-sell-btn");
        inspect_btn.set_valign(Align::Center);
        tips.attach(
            &inspect_btn,
            RichTooltip::new(
                "Inspect Market Comps",
                "control",
                "Opens the Price tab ([[hud_pin|pinned]]) to check the [[histogram]], active filters, and live listings.",
            )
            .keywords(&["hud_pin", "fair_value", "histogram"]),
        );
        let ui_price = ui.clone();
        inspect_btn.connect_clicked(move |_| ui_price.open_price_tab_pinned());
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

    // 2d. Unified Build & Profit Craft Notification Strip (or Base iLv Hint fallback)
    build_summary_craft_callout(
        body,
        eval,
        base_craft_hint,
        char_level,
        raw_decision,
        sell_callout_shown,
        summary_profit,
        cached_craft_worth,
        ui.clone(),
        tips,
    );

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
            tips.attach_dynamic(&pair, move || {
                Some(explain_stat_metric(&name, None, Some(&val)))
            });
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
            let ml = Label::new(Some(&format!("+{more} more in Breakdown")));
            ml.set_xalign(0.0);
            ml.add_css_class("affix-more");
            tips.attach(
                &ml,
                RichTooltip::new(
                    "More Item Mods",
                    "modifier",
                    "Extra lower-priority [[prefix|prefixes]] and [[suffix|suffixes]] are hidden here to keep Summary fast.",
                )
                .note("Open the Breakdown tab to view every modifier and [[mod_tier|tier]] on this item.")
                .keywords(&["prefix", "suffix", "mod_tier"]),
            );
            abox.append(&ml);
        }
        body.append(&abox);
    }

    // 4b. Cross-Build Meta Demand Strip (highlights combo-enablers & multi-build buyers)
    if let Some(demand) = item_demand.filter(|d| should_show_meta_demand(d)) {
        build_meta_demand_strip(
            body,
            demand,
            sell_decision.map_or("", SlotDecision::as_str),
            tips,
        );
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
    inner.append(&section_header_with_tip(
        "WAYSTONE MODS  ·  RISK ANALYSIS",
        tips,
    ));

    if ws.mods.is_empty() {
        let l = Label::new(Some("No explicit mods on this waystone."));
        l.set_xalign(0.0);
        l.add_css_class("advice-text");
        inner.append(&l);
    } else {
        // Group by severity: brick -> warn -> safe
        let mut ordered: Vec<&crate::types::WaystoneModRisk> = ws.mods.iter().collect();
        ordered.sort_by_key(|m| m.severity.sort_order());

        let mbox = GtkBox::new(Orientation::Vertical, 2);
        for m in ordered {
            let sev = m.severity.as_str();
            let sev_cls = format!("sev-{sev}");
            let sev_tag = match m.severity {
                WaystoneSeverity::Brick => "BRICK",
                WaystoneSeverity::Warn => "WARN",
                WaystoneSeverity::Safe => "SAFE",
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
