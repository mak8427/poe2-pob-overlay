use super::craft_section_header;
use super::risk_format::sanitize_f64;
use crate::craft::{
    CraftItemState, CraftRecipeStep, CraftTargetSpec, CraftVsBuyVerdict, McVerificationReport,
};
use crate::ui::OverlayUi;
use crate::ui::format::format_price_ex;
use crate::ui::tooltip::TooltipManager;
use crate::ui::tooltip_content::{
    RichTooltip, explain_craft_mc_bar, explain_craft_recipe_step, explain_craft_vs_buy,
};
use gtk4::cairo;
use gtk4::pango::EllipsizeMode;
use gtk4::prelude::*;
use gtk4::{Align, Box as GtkBox, Button, DrawingArea, Label, Orientation};
use std::cell::RefCell;
use std::rc::Rc;

/// Precomputed `Copy` metrics for the 10k-trial MC cost bar (P9-4), avoiding cloning
/// `McVerificationReport` into the draw closure or recomputing sanitized percentiles per frame.
#[derive(Debug, Clone, Copy)]
struct McBarMetrics {
    p10: f64,
    p25: f64,
    p50: f64,
    p75: f64,
    p90: f64,
    mean: f64,
    budget_ex: f64,
    has_budget: bool,
    prob_within_budget: f64,
    max_val: f64,
}

impl McBarMetrics {
    fn from_report(mc: &McVerificationReport, budget_ex: f64) -> Self {
        let has_budget = budget_ex.is_finite() && budget_ex > 0.0;
        let p10 = sanitize_f64(mc.p10_ex).max(0.0);
        let p25 = sanitize_f64(mc.p25_ex).max(p10);
        let p50 = sanitize_f64(mc.p50_ex).max(p25);
        let p75 = sanitize_f64(mc.p75_ex).max(p50);
        let p90 = sanitize_f64(mc.p90_ex).max(p75);
        let mean = sanitize_f64(mc.mean_ex).max(0.0);
        let max_val = p90
            .max(mean)
            .max(if has_budget { budget_ex } else { 0.0 })
            .max(1.0)
            * 1.12;
        Self {
            p10,
            p25,
            p50,
            p75,
            p90,
            mean,
            budget_ex,
            has_budget,
            prob_within_budget: mc.prob_within_budget,
            max_val,
        }
    }
}

/// Draws the 52px Cairo 10,000-trial Concrete MC Cost Distribution Bar:
/// track, `p10..p90` whisker with end ticks & labels, centered `p25..p75` IQR gradient bar,
/// solid gold `p50` diamond, hollow `mean` circle (offset above bar with stem when overlapping `p50`),
/// dashed Budget Cap vertical line (green/amber/crimson), and crisp in-canvas labels.
fn draw_mc_distribution_bar(cr: &cairo::Context, width: i32, height: i32, m: McBarMetrics) {
    let w = width.max(60) as f64;
    let h = height.max(36) as f64;
    let pad_l = 12.0;
    let pad_r = 12.0;
    let track_w = (w - pad_l - pad_r).max(20.0);
    let cy = h * 0.56;

    let map_x = |v: f64| -> f64 { pad_l + (v.clamp(0.0, m.max_val) / m.max_val) * track_w };

    // 1. Subtle horizontal background track
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.07);
    cr.rectangle(pad_l, cy - 3.0, track_w, 6.0);
    let _ = cr.fill();

    // 2. p10..p90 whisker line + end ticks
    let x10 = map_x(m.p10);
    let x90 = map_x(m.p90);
    cr.set_source_rgba(0.78, 0.66, 0.42, 0.65);
    cr.set_line_width(1.6);
    cr.move_to(x10, cy);
    cr.line_to(x90, cy);
    let _ = cr.stroke();

    cr.set_line_width(1.5);
    cr.move_to(x10, cy - 6.0);
    cr.line_to(x10, cy + 6.0);
    cr.move_to(x90, cy - 6.0);
    cr.line_to(x90, cy + 6.0);
    let _ = cr.stroke();

    // 3. p25..p75 IQR burnished-gold gradient bar (centered on midpoint even when p25 == p75)
    let x25 = map_x(m.p25);
    let x75 = map_x(m.p75);
    let iqr_w = (x75 - x25).max(3.0);
    let iqr_mid = (x25 + x75) * 0.5;
    let iqr_left = (iqr_mid - iqr_w * 0.5).clamp(pad_l, pad_l + track_w - iqr_w);
    let bar_h = 12.0;
    let grad = cairo::LinearGradient::new(iqr_left, 0.0, iqr_left + iqr_w, 0.0);
    grad.add_color_stop_rgba(0.0, 0.78, 0.66, 0.42, 0.34);
    grad.add_color_stop_rgba(1.0, 0.85, 0.72, 0.44, 0.68);
    let _ = cr.set_source(&grad);
    cr.rectangle(iqr_left, cy - bar_h * 0.5, iqr_w, bar_h);
    let _ = cr.fill_preserve();
    cr.set_source_rgba(0.86, 0.74, 0.48, 0.85);
    cr.set_line_width(1.0);
    let _ = cr.stroke();

    // 4. Dashed Budget Cap vertical line (green >=70%, amber >=35%, crimson <35%)
    let xb_opt = if m.has_budget {
        let xb = map_x(m.budget_ex);
        let (r, g, b) = if m.prob_within_budget >= 0.70 {
            (0.48, 0.83, 0.42)
        } else if m.prob_within_budget >= 0.35 {
            (0.94, 0.71, 0.24)
        } else {
            (0.91, 0.45, 0.42)
        };
        cr.set_source_rgba(r, g, b, 0.92);
        cr.set_line_width(1.6);
        cr.set_dash(&[3.0, 2.5], 0.0);
        cr.move_to(xb, 11.0);
        cr.line_to(xb, h - 10.0);
        let _ = cr.stroke();
        cr.set_dash(&[], 0.0);
        Some((xb, r, g, b))
    } else {
        None
    };

    let xm = map_x(m.mean);
    let x50 = map_x(m.p50);

    // 5. Hollow `mean` circle (offset above bar with 1px stem when close to `p50` diamond)
    let mean_cy = if (xm - x50).abs() < 11.0 {
        let top_y = (cy - 10.0).max(12.0);
        cr.set_source_rgba(0.92, 0.89, 0.82, 0.75);
        cr.set_line_width(1.0);
        cr.move_to(xm, top_y + 3.6);
        cr.line_to(xm, cy);
        let _ = cr.stroke();
        top_y
    } else {
        cy
    };
    cr.arc(xm, mean_cy, 3.8, 0.0, std::f64::consts::TAU);
    cr.set_source_rgba(0.06, 0.06, 0.08, 0.92);
    let _ = cr.fill_preserve();
    cr.set_source_rgba(0.92, 0.89, 0.82, 0.95);
    cr.set_line_width(1.5);
    let _ = cr.stroke();

    // 6. Solid gold `p50` (median) diamond
    let d = 5.2;
    cr.move_to(x50, cy - d);
    cr.line_to(x50 + d, cy);
    cr.line_to(x50, cy + d);
    cr.line_to(x50 - d, cy);
    cr.close_path();
    cr.set_source_rgba(0.96, 0.84, 0.50, 1.0);
    let _ = cr.fill_preserve();
    cr.set_source_rgba(0.10, 0.08, 0.05, 0.95);
    cr.set_line_width(1.1);
    let _ = cr.stroke();

    // 7. Crisp in-canvas 8.5px labels (`Cap`, `p50`, and `p10`/`p90` when wide enough)
    cr.select_font_face(
        "sans-serif",
        cairo::FontSlant::Normal,
        cairo::FontWeight::Bold,
    );
    cr.set_font_size(8.5);
    let draw_centered_lbl = |cr: &cairo::Context, x: f64, y: f64, txt: &str| {
        if let Ok(ext) = cr.text_extents(txt) {
            let lx = (x - ext.width() * 0.5).clamp(2.0, (w - ext.width() - 2.0).max(2.0));
            cr.move_to(lx, y);
            let _ = cr.show_text(txt);
        }
    };

    let mut p50_bottom = false;
    if let Some((xb, r, g, b)) = xb_opt {
        cr.set_source_rgba(r, g, b, 0.95);
        draw_centered_lbl(cr, xb, 9.0, "Cap");
        if (xb - x50).abs() < 34.0 {
            p50_bottom = true;
        }
    }
    cr.set_source_rgba(0.96, 0.84, 0.50, 0.95);
    draw_centered_lbl(cr, x50, if p50_bottom { h - 2.5 } else { 9.0 }, "p50");

    if (x90 - x10) >= 42.0 {
        cr.set_source_rgba(0.75, 0.72, 0.66, 0.72);
        if !p50_bottom || (x10 - x50).abs() >= 26.0 {
            draw_centered_lbl(cr, x10, h - 2.5, "p10");
        }
        if !p50_bottom || (x90 - x50).abs() >= 26.0 {
            draw_centered_lbl(cr, x90, h - 2.5, "p90");
        }
    }
}

pub(super) fn build_craft_vs_buy_strip(
    container: &GtkBox,
    verdict: &CraftVsBuyVerdict,
    item: &CraftItemState,
    targets: &[CraftTargetSpec],
    div_rate: f64,
    ui: OverlayUi,
    tips: &TooltipManager,
) {
    let strip = GtkBox::new(Orientation::Horizontal, 6);
    strip.add_css_class("craft-verdict-strip");

    let (css_cls, text) = match verdict {
        CraftVsBuyVerdict::CraftWins {
            expected_craft_ex,
            market_buy_ex,
            savings_ex,
            ..
        } => (
            Some("craft-wins"),
            format!(
                "CRAFT WINS · Est {} vs Market {} (Save ~{})",
                format_price_ex(*expected_craft_ex, div_rate),
                format_price_ex(*market_buy_ex, div_rate),
                format_price_ex(*savings_ex, div_rate),
            ),
        ),
        CraftVsBuyVerdict::BuyInstead {
            expected_craft_ex,
            market_buy_ex,
            ..
        } => (
            Some("buy-instead"),
            if !expected_craft_ex.is_finite() || *expected_craft_ex <= 0.0 {
                format!(
                    "BUY INSTEAD · Market {} (craft not feasible on this base)",
                    format_price_ex(*market_buy_ex, div_rate),
                )
            } else {
                format!(
                    "BUY INSTEAD · Market {} beats Craft Est {}",
                    format_price_ex(*market_buy_ex, div_rate),
                    format_price_ex(*expected_craft_ex, div_rate),
                )
            },
        ),
        CraftVsBuyVerdict::CloseCall {
            expected_craft_ex,
            market_buy_ex,
            ..
        } => (
            Some("close-call"),
            format!(
                "CLOSE CALL · Craft {} vs Market {}",
                format_price_ex(*expected_craft_ex, div_rate),
                format_price_ex(*market_buy_ex, div_rate),
            ),
        ),
        CraftVsBuyVerdict::UnpricedCheckTrade2 {
            expected_craft_ex,
            reason,
        } => {
            if *expected_craft_ex > 0.0 {
                (
                    None,
                    format!(
                        "Craft Est {} · Check live Trade2 buyouts",
                        format_price_ex(*expected_craft_ex, div_rate),
                    ),
                )
            } else {
                (None, reason.clone())
            }
        }
    };
    if let Some(cls) = css_cls {
        strip.add_css_class(cls);
    }

    let lbl = Label::new(Some(&text));
    lbl.set_xalign(0.0);
    lbl.set_hexpand(true);
    lbl.set_wrap(true);
    lbl.set_max_width_chars(38);
    lbl.add_css_class("advice-text");
    strip.append(&lbl);

    let has_hashes = targets.iter().any(|t| !t.trade_hashes.is_empty());
    let buy_btn = Button::with_label("Buy Similar ↗");
    buy_btn.add_css_class("trade-shop-btn");
    buy_btn.set_valign(Align::Center);
    buy_btn.set_sensitive(has_hashes);
    tips.attach_lazy(&buy_btn, || {
        RichTooltip::new(
            "Open Trade2 Buy-Similar Search",
            "control",
            "Opens live PoE 2 Trade [[instant_buyout|Instant Buyout]] listings matching your target modifiers and base.",
        )
        .section(
            "Before You Craft",
            "◈ Compare [[craft_vs_buy_trade|Craft vs Buy]] market prices before spending orbs\n✦ Filters automatically by item category, iLvl, and mapped target stats",
        )
        .keywords(&["craft_vs_buy_trade", "instant_buyout"])
    });
    {
        let itype = item.item_type.clone();
        let bname = item.base_name.clone();
        let min_ilvl = targets.iter().map(|t| t.min_ilvl).max().unwrap_or(0);
        let tgts = targets.to_vec();
        buy_btn.connect_clicked(move |_| {
            ui.request_open_craft_buy_search(itype.clone(), bname.clone(), min_ilvl, tgts.clone());
        });
    }
    strip.append(&buy_btn);

    // R14-09: Attach Craft-vs-Buy tooltip to the text `lbl` sibling instead of wrapping `strip`
    // so leaving the adjacent `Buy Similar ↗` button onto the verdict text re-opens cleanly.
    let v_owned = verdict.clone();
    tips.attach_dynamic(&lbl, move || Some(explain_craft_vs_buy(&v_owned, div_rate)));
    container.append(&strip);
}

pub(super) fn format_mc_distribution_caption(
    mc: &McVerificationReport,
    budget_ex: f64,
    div_rate: f64,
) -> String {
    let mut caption = format!(
        "p10 {}  ·  ◆ p50 {}  ·  ○ mean {}  ·  p90 {}",
        format_price_ex(mc.p10_ex, div_rate),
        format_price_ex(mc.p50_ex, div_rate),
        format_price_ex(mc.mean_ex, div_rate),
        format_price_ex(mc.p90_ex, div_rate),
    );
    if budget_ex.is_finite() && budget_ex > 0.0 {
        caption.push_str(&format!(
            "  ·  P(≤Budget) {:.0}%",
            (mc.prob_within_budget * 100.0).clamp(0.0, 100.0)
        ));
    } else {
        caption.push_str("  ·  Uncapped budget");
    }
    caption
}

pub(super) fn build_mc_distribution_section(
    container: &GtkBox,
    mc: &McVerificationReport,
    budget_ex: f64,
    div_rate: f64,
    tips: &TooltipManager,
) {
    let mc_rc = Rc::new(mc.clone());
    let hdr = craft_section_header(
        &format!("10,000-TRIAL COST SIMULATION ({:.1} ms)", mc.elapsed_ms),
        explain_craft_mc_bar(mc, budget_ex, div_rate),
        tips,
    );
    container.append(&hdr);

    let area = DrawingArea::new();
    area.add_css_class("craft-mc-canvas");
    area.set_content_height(52);
    area.set_hexpand(true);
    {
        struct CachedMcSurface {
            key: (i32, i32, i32),
            surface: cairo::ImageSurface,
        }
        let metrics = McBarMetrics::from_report(mc, budget_ex);
        let surface_cache: RefCell<Option<CachedMcSurface>> = RefCell::new(None);
        area.set_draw_func(move |da, cr, w, h| {
            let sf = da.scale_factor().max(1);
            let key = (w, h, sf);
            let mut cache = surface_cache.borrow_mut();
            let needs_render = cache.as_ref().is_none_or(|c| c.key != key);
            if needs_render {
                let pw = (w.max(1)).saturating_mul(sf);
                let ph = (h.max(1)).saturating_mul(sf);
                if let Ok(surf) = cairo::ImageSurface::create(cairo::Format::ARgb32, pw, ph) {
                    surf.set_device_scale(sf as f64, sf as f64);
                    if let Ok(surf_cr) = cairo::Context::new(&surf) {
                        draw_mc_distribution_bar(&surf_cr, w, h, metrics);
                        *cache = Some(CachedMcSurface { key, surface: surf });
                    }
                }
            }
            if let Some(ref c) = *cache {
                let _ = cr.set_source_surface(&c.surface, 0.0, 0.0);
                let _ = cr.paint();
            } else {
                draw_mc_distribution_bar(cr, w, h, metrics);
            }
        });
    }
    {
        let mc_t = Rc::clone(&mc_rc);
        tips.attach_dynamic(&area, move || {
            Some(explain_craft_mc_bar(&mc_t, budget_ex, div_rate))
        });
    }
    container.append(&area);

    let caption = format_mc_distribution_caption(mc, budget_ex, div_rate);
    let cap_l = Label::new(Some(&caption));
    cap_l.set_xalign(0.0);
    cap_l.set_ellipsize(EllipsizeMode::End);
    cap_l.add_css_class("subtitle");
    {
        let mc_t = mc_rc;
        tips.attach_dynamic(&cap_l, move || {
            Some(explain_craft_mc_bar(&mc_t, budget_ex, div_rate))
        });
    }
    container.append(&cap_l);

    if let Some(ref gap_warn) = mc.gap_warning {
        let gw = GtkBox::new(Orientation::Horizontal, 4);
        gw.add_css_class("craft-strip");
        gw.add_css_class("warn");
        let gl = Label::new(Some(&format!("⚠ {gap_warn}")));
        gl.set_xalign(0.0);
        gl.set_wrap(true);
        gl.add_css_class("subtitle");
        gw.append(&gl);
        container.append(&gw);
    }
}

pub(super) fn build_recipe_step_row(
    container: &GtkBox,
    step: &CraftRecipeStep,
    is_first: bool,
    div_rate: f64,
    tips: &TooltipManager,
) {
    let row = GtkBox::new(Orientation::Vertical, 1);
    row.add_css_class("craft-step-row");
    if is_first {
        row.add_css_class("step-first");
    }

    let top = GtkBox::new(Orientation::Horizontal, 5);
    let act_l = Label::new(Some(&format!("{}. {}", step.step_num, step.action_label)));
    act_l.set_xalign(0.0);
    act_l.set_hexpand(true);
    act_l.set_ellipsize(EllipsizeMode::End);
    act_l.set_max_width_chars(34);
    act_l.add_css_class(if is_first { "tbl-new" } else { "advice-text" });
    top.append(&act_l);

    let hit_str = if let Some((lo, hi)) = step.hit_prob_range {
        format!(
            "{:.0}–{:.0}%",
            (lo * 100.0).clamp(0.0, 100.0),
            (hi * 100.0).clamp(0.0, 100.0)
        )
    } else {
        format!("{:.0}%", (step.hit_prob * 100.0).clamp(0.0, 100.0))
    };
    let hit_l = Label::new(Some(&hit_str));
    hit_l.add_css_class("craft-move-hit");
    hit_l.set_xalign(1.0);
    hit_l.set_valign(Align::Center);
    top.append(&hit_l);

    let cost_l = Label::new(Some(&format_price_ex(step.cost_ex, div_rate)));
    cost_l.add_css_class("craft-move-cost");
    cost_l.set_xalign(1.0);
    cost_l.set_valign(Align::Center);
    top.append(&cost_l);

    if step.wallet_owned_note.starts_with("Owned") {
        let own = Label::new(Some("✓"));
        own.add_css_class("wallet-owned-tag");
        own.set_valign(Align::Center);
        top.append(&own);
    }
    row.append(&top);

    let branch = format!(
        "Hit: {}  ·  Miss: {}",
        step.on_hit_summary, step.on_miss_summary
    );
    let br_l = Label::new(Some(&branch));
    br_l.set_xalign(0.0);
    br_l.set_ellipsize(EllipsizeMode::End);
    br_l.set_max_width_chars(56);
    br_l.add_css_class("subtitle");
    row.append(&br_l);

    let step_owned = step.clone();
    tips.attach_dynamic(&row, move || {
        Some(explain_craft_recipe_step(&step_owned, div_rate))
    });
    container.append(&row);
}
