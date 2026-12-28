use super::risk_format::{
    compact_hit_column, condense_compact_action_label, extract_shared_move_targets,
    profit_header_shows_est_pill, short_risk_cue,
};
use super::state::{CraftEvalContext, CraftMoveGoal};
use super::{craft_section_header, provenance_tip_summary, provenance_ui_meta};
use crate::craft::profit::{format_ex_compact, format_signed_ex};
use crate::craft::{
    BuildCraftWorth, DeterministicCraftReport, NextMoveRecommendation, ProfitCraftVerdict,
    ProfitMoveRecommendation, ProfitVerificationState, assess_build_craft_worth,
    has_verifiable_profit_candidates,
};
use crate::ui::OverlayUi;
use crate::ui::tooltip::TooltipManager;
use crate::ui::tooltip_content::{
    RichTooltip, explain_craft_move_goal, explain_craft_worth_banner, explain_next_craft_move,
    explain_profit_craft_move,
};
use gtk4::pango::EllipsizeMode;
use gtk4::prelude::*;
use gtk4::{Align, Box as GtkBox, Button, Label, Orientation};

fn format_move_action_label(action_label: &str, risk_note: &str, detailed: bool) -> String {
    if !detailed {
        let base_lbl = condense_compact_action_label(action_label);
        if let Some(cue) = short_risk_cue(risk_note) {
            format!("{base_lbl} · {cue}")
        } else {
            base_lbl
        }
    } else {
        action_label.to_string()
    }
}

fn build_my_build_moves_list(
    container: &GtkBox,
    report: &DeterministicCraftReport,
    eval_ctx: CraftEvalContext,
    has_build: bool,
    limit: usize,
    detailed: bool,
    tips: &TooltipManager,
) {
    // 1. Honest Worth-It Banner for the player's build
    let worth = assess_build_craft_worth(
        &report.item,
        &report.base_hint,
        has_build,
        eval_ctx.decision,
        eval_ctx.dps_pct,
        eval_ctx.ehp_pct,
    );
    let (w_cls, w_prefix, w_badge) = match worth.worth {
        BuildCraftWorth::WorthCrafting => ("worth-good", "✓ ", "Worth Crafting"),
        BuildCraftWorth::CautionLowBase => ("worth-warn", "⚠ ", "Low Base / Caution"),
        BuildCraftWorth::Skip => ("worth-neg", "✕ ", "Skip"),
    };
    let wbar = GtkBox::new(Orientation::Horizontal, 4);
    wbar.add_css_class("craft-worth-bar");
    wbar.add_css_class(w_cls);
    let wl = Label::new(Some(&format!("{w_prefix}{}", worth.headline)));
    wl.set_xalign(0.0);
    wl.set_hexpand(true);
    wl.set_ellipsize(EllipsizeMode::End);
    wl.set_max_width_chars(if detailed { 66 } else { 54 });
    wl.add_css_class(match worth.worth {
        BuildCraftWorth::WorthCrafting => "subtitle",
        BuildCraftWorth::CautionLowBase => "diff-warn",
        BuildCraftWorth::Skip => "diff-neg",
    });
    wbar.append(&wl);
    let worth_detail = if worth.detail.trim().is_empty() {
        worth.headline.clone()
    } else {
        format!(
            "**{}**. {}",
            worth.headline.trim_end_matches('.'),
            worth.detail.trim()
        )
    };
    tips.attach(
        &wbar,
        explain_craft_worth_banner("Build Crafting Verdict", &worth_detail, w_badge, false),
    );
    container.append(&wbar);

    let shown: Vec<&NextMoveRecommendation> = report.next_moves.iter().take(limit).collect();
    if shown.is_empty() {
        return;
    }

    let shared_target = extract_shared_move_targets(&shown);
    if let Some(ref shared) = shared_target {
        let tgt_l = Label::new(Some(shared));
        tgt_l.set_xalign(0.0);
        tgt_l.set_ellipsize(EllipsizeMode::End);
        tgt_l.set_max_width_chars(if detailed { 68 } else { 58 });
        tgt_l.add_css_class("subtitle");
        container.append(&tgt_l);
    }

    let list = GtkBox::new(Orientation::Vertical, 0);
    for (idx, mv) in shown.into_iter().enumerate() {
        let row = GtkBox::new(Orientation::Vertical, 1);
        row.add_css_class("craft-move-row");
        if idx == 0 {
            row.add_css_class("rank-top");
        }

        let top = GtkBox::new(Orientation::Horizontal, 5);
        let left_text = format_move_action_label(&mv.action_label, &mv.risk_note, detailed);
        let act_l = Label::new(Some(&left_text));
        act_l.set_xalign(0.0);
        act_l.set_hexpand(true);
        act_l.set_ellipsize(EllipsizeMode::End);
        act_l.set_max_width_chars(if detailed { 46 } else { 29 });
        act_l.add_css_class(if idx == 0 { "tbl-new" } else { "advice-text" });
        top.append(&act_l);

        let hit_str = compact_hit_column(mv);
        let hit_l = Label::new(Some(&hit_str));
        hit_l.add_css_class("craft-move-hit");
        hit_l.set_xalign(1.0);
        hit_l.set_valign(Align::Center);
        top.append(&hit_l);

        let cost_l = Label::new(Some(&mv.cost_label));
        cost_l.add_css_class("craft-move-cost");
        cost_l.set_xalign(1.0);
        cost_l.set_valign(Align::Center);
        top.append(&cost_l);

        if mv.owned_all {
            let own_l = Label::new(Some("✓"));
            own_l.add_css_class("wallet-owned-tag");
            own_l.set_valign(Align::Center);
            top.append(&own_l);
        }
        row.append(&top);

        if detailed {
            let extra = if shared_target.as_deref() == Some(mv.gain_note.trim()) {
                mv.risk_note.trim().to_string()
            } else {
                match (mv.gain_note.trim(), mv.risk_note.trim()) {
                    ("", r) => r.to_string(),
                    (g, "") => g.to_string(),
                    (g, r) => format!("{g} · {r}"),
                }
            };
            if !extra.is_empty() {
                let nl = Label::new(Some(&extra));
                nl.set_xalign(0.0);
                nl.set_ellipsize(EllipsizeMode::End);
                nl.set_max_width_chars(62);
                nl.add_css_class("subtitle");
                row.append(&nl);
            }
        }

        let (_, _, m_key) = provenance_ui_meta(mv.provenance);
        let action = mv.action_label.clone();
        let hit = mv.hit_label.clone();
        let cost_ex = mv.cost_ex;
        let owned = mv.owned_all;
        let gain = mv.gain_note.clone();
        let risk = mv.risk_note.clone();
        tips.attach_dynamic(&row, move || {
            Some(explain_next_craft_move(
                &action, &hit, m_key, cost_ex, owned, &gain, &risk,
            ))
        });
        list.append(&row);
    }
    container.append(&list);
}

fn build_profit_moves_list(
    container: &GtkBox,
    report: &DeterministicCraftReport,
    div_rate: f64,
    limit: usize,
    detailed: bool,
    tips: &TooltipManager,
) {
    let prep = &report.profit_report;
    let top_rate_limited = prep
        .moves
        .first()
        .is_some_and(|m| m.verification == ProfitVerificationState::RateLimited);
    let (w_cls, w_prefix, w_badge, lbl_cls) = if top_rate_limited {
        ("worth-warn", "⏳ ", "Rate-Limited", "diff-warn")
    } else {
        match prep.verdict {
            ProfitCraftVerdict::Profitable => ("worth-good", "★ ", "+EV Craft", "diff-pos"),
            ProfitCraftVerdict::NeedsVerify => {
                ("worth-warn", "⚠ ", "Needs Trade Check", "diff-warn")
            }
            ProfitCraftVerdict::Marginal => ("worth-warn", "◈ ", "Thin Margin", "diff-warn"),
            ProfitCraftVerdict::NegativeEv => ("worth-neg", "✕ ", "Negative EV", "diff-neg"),
            ProfitCraftVerdict::Unavailable => ("worth-warn", "◈ ", "Unavailable", "subtitle"),
        }
    };
    let wbar = GtkBox::new(Orientation::Horizontal, 4);
    wbar.add_css_class("craft-worth-bar");
    wbar.add_css_class(w_cls);
    let summary_txt = if top_rate_limited {
        if let Some(ref note) = prep.verification_note {
            format!("{w_prefix}{note}")
        } else {
            format!("{w_prefix}{}", prep.verdict_summary)
        }
    } else if prep.verdict_summary.is_empty() {
        "Offline profit estimate unavailable for this item.".to_string()
    } else if prep
        .verdict_summary
        .starts_with(['✓', '◈', '⚠', '✕', '★', '⏳'])
    {
        prep.verdict_summary.clone()
    } else {
        format!("{w_prefix}{}", prep.verdict_summary)
    };
    let wl = Label::new(Some(&summary_txt));
    wl.set_xalign(0.0);
    wl.set_hexpand(true);
    wl.set_ellipsize(EllipsizeMode::End);
    wl.set_max_width_chars(if detailed { 66 } else { 54 });
    wl.add_css_class(lbl_cls);
    wbar.append(&wl);

    let baseline_src = if prep.current_price_live {
        "live Trade2"
    } else {
        "offline estimate"
    };
    let detail_tip = if prep.current_price_ex > 0.0 {
        let check_tail = prep
            .verification_note
            .as_deref()
            .map(|n| format!(" {n}"))
            .unwrap_or_default();
        format!(
            "Baseline resale ({baseline_src}): **~{}** (typical range {}–{}).{check_tail}",
            format_ex_compact(prep.current_price_ex, div_rate),
            format_ex_compact(prep.current_q25_ex, div_rate),
            format_ex_compact(prep.current_q75_ex, div_rate),
        )
    } else {
        prep.verdict_summary.clone()
    };
    tips.attach(
        &wbar,
        explain_craft_worth_banner("Profit Crafting Verdict", &detail_tip, w_badge, true),
    );
    container.append(&wbar);

    let shown: Vec<&ProfitMoveRecommendation> = prep.moves.iter().take(limit).collect();
    if shown.is_empty() {
        return;
    }

    let list = GtkBox::new(Orientation::Vertical, 0);
    for (idx, mv) in shown.into_iter().enumerate() {
        let row = GtkBox::new(Orientation::Vertical, 1);
        row.add_css_class("craft-move-row");
        if idx == 0 && mv.verdict == ProfitCraftVerdict::Profitable {
            row.add_css_class("rank-top");
        }

        let top = GtkBox::new(Orientation::Horizontal, 5);
        let left_text = format_move_action_label(&mv.action_label, &mv.risk_note, detailed);
        let act_l = Label::new(Some(&left_text));
        act_l.set_xalign(0.0);
        act_l.set_hexpand(true);
        act_l.set_ellipsize(EllipsizeMode::End);
        act_l.set_max_width_chars(if detailed { 42 } else { 25 });
        act_l.add_css_class(
            if idx == 0 && mv.verdict == ProfitCraftVerdict::Profitable {
                "tbl-new"
            } else {
                "advice-text"
            },
        );
        top.append(&act_l);

        let v_glyph = match mv.verification {
            ProfitVerificationState::TradeVerified => Some(("✓", "profit-pos")),
            ProfitVerificationState::TradeDisproved => Some(("✕", "profit-neg")),
            ProfitVerificationState::SuspiciousOod => Some(("⚠", "profit-warn")),
            ProfitVerificationState::Verifying => Some(("…", "subtitle")),
            ProfitVerificationState::TradeInconclusive => Some(("?", "profit-warn")),
            ProfitVerificationState::RateLimited => Some(("⏳", "profit-warn")),
            ProfitVerificationState::MlEstimate => None,
        };
        if let Some((glyph, g_cls)) = v_glyph {
            let gl = Label::new(Some(glyph));
            gl.add_css_class(g_cls);
            gl.set_valign(Align::Center);
            top.append(&gl);
        }

        let net_str = format_signed_ex(mv.net_profit_ex, div_rate);
        let net_l = Label::new(Some(&net_str));
        net_l.add_css_class("craft-move-hit");
        net_l.add_css_class(match mv.verdict {
            ProfitCraftVerdict::Profitable => "profit-pos",
            ProfitCraftVerdict::NeedsVerify | ProfitCraftVerdict::Marginal => "profit-warn",
            _ => "profit-neg",
        });
        net_l.set_xalign(1.0);
        net_l.set_valign(Align::Center);
        top.append(&net_l);

        let cost_l = Label::new(Some(&mv.cost_label));
        cost_l.add_css_class("craft-move-cost");
        cost_l.set_xalign(1.0);
        cost_l.set_valign(Align::Center);
        top.append(&cost_l);

        if mv.owned_all {
            let own_l = Label::new(Some("✓"));
            own_l.add_css_class("wallet-owned-tag");
            own_l.set_valign(Align::Center);
            top.append(&own_l);
        }
        row.append(&top);

        if detailed && !mv.summary.is_empty() {
            let nl = Label::new(Some(&mv.summary));
            nl.set_xalign(0.0);
            nl.set_ellipsize(EllipsizeMode::End);
            nl.set_max_width_chars(64);
            nl.add_css_class("subtitle");
            row.append(&nl);
        }

        let action = mv.action_label.clone();
        let cur_ex = prep.current_price_ex;
        let cur_q25 = prep.current_q25_ex;
        let cur_q75 = prep.current_q75_ex;
        let cur_live = prep.current_price_live;
        let post_ex = mv.expected_post_price_ex;
        let ml_post_ex = mv.ml_post_price_ex;
        let cost_ex = mv.cost_ex;
        let net_ex = mv.net_profit_ex;
        let prob = mv.profit_prob;
        let upside = mv.upside_price_ex;
        let v_badge = match (mv.verdict, mv.verification) {
            (ProfitCraftVerdict::Profitable, ProfitVerificationState::TradeVerified) => {
                "✓ Trade2 +EV"
            }
            (ProfitCraftVerdict::Profitable, _) => "+EV (Est.)",
            (ProfitCraftVerdict::NeedsVerify, ProfitVerificationState::Verifying) => {
                "Checking Trade2…"
            }
            (_, ProfitVerificationState::RateLimited) => "⏳ Rate-Limited",
            (ProfitCraftVerdict::NeedsVerify, _) => "⚠ Needs Trade Check",
            (_, ProfitVerificationState::TradeDisproved) => "✕ Trade2 Disproved",
            (ProfitCraftVerdict::Marginal, _) => "Thin Margin",
            (ProfitCraftVerdict::NegativeEv, _) => "Negative EV",
            (ProfitCraftVerdict::Unavailable, _) => "Unavailable",
        };
        let owned = mv.owned_all;
        let sum_line = mv.summary.clone();
        let risk = mv.risk_note.clone();
        let ood_note = mv.ood_reason.clone();
        let ver_label = match mv.verification {
            ProfitVerificationState::TradeVerified => {
                format!(
                    "Live Trade2 Verified ({} comps, {} total listings)",
                    mv.verified_comp_count.unwrap_or(0),
                    mv.verified_total_matches.unwrap_or(0),
                )
            }
            ProfitVerificationState::TradeDisproved => {
                format!(
                    "Disproved by live Trade2 ({} comps, {} listed; offline estimate was ~{})",
                    mv.verified_comp_count.unwrap_or(0),
                    mv.verified_total_matches.unwrap_or(0),
                    format_ex_compact(ml_post_ex, div_rate),
                )
            }
            ProfitVerificationState::SuspiciousOod => {
                "Unusually high offline estimate: click Verify above to check live Trade"
                    .to_string()
            }
            ProfitVerificationState::Verifying => "Checking live Trade2 listings…".to_string(),
            ProfitVerificationState::TradeInconclusive => {
                "Too few live Trade2 matches to confirm this estimate".to_string()
            }
            ProfitVerificationState::RateLimited => {
                "Skipped: GGG Trade cooling down (wait briefly or check live listings on the Price tab)"
                    .to_string()
            }
            ProfitVerificationState::MlEstimate => {
                if cur_live {
                    "Offline estimate (matched to live Trade2 price)".to_string()
                } else {
                    "Offline estimate (not checked on live Trade2 yet)".to_string()
                }
            }
        };
        tips.attach_dynamic(&row, move || {
            Some(explain_profit_craft_move(
                &action,
                cur_ex,
                cur_q25,
                cur_q75,
                post_ex,
                cost_ex,
                net_ex,
                prob,
                upside,
                v_badge,
                owned,
                &sum_line,
                &risk,
                cur_live,
                &ver_label,
                ood_note.as_deref(),
            ))
        });
        list.append(&row);
    }
    container.append(&list);
}

/// Dual-goal `TOP NEXT MOVES` section (`My Build` vs `Profit`):
/// - Header carries an instant `[My Build] [Profit]` pill switch with EU5 tooltips.
/// - Shows a crisp 1-line Worth-It verdict bar so players immediately know whether crafting
///   is worth spending currency on before looking at individual orbs.
/// - Row 0 ONLY gets `.rank-top` gold left rail + subtle wash; Rows 1+ are calm hairlines.
#[allow(clippy::too_many_arguments)]
pub(super) fn build_next_moves_section(
    container: &GtkBox,
    report: &DeterministicCraftReport,
    move_goal: CraftMoveGoal,
    eval_ctx: CraftEvalContext,
    div_rate: f64,
    limit: usize,
    detailed: bool,
    show_prov_pill: bool,
    ui: OverlayUi,
    tips: &TooltipManager,
) {
    let has_build = !report.next_moves.is_empty();
    let has_profit = !report.profit_report.moves.is_empty()
        || report.profit_report.verdict != ProfitCraftVerdict::Unavailable;
    if !has_build && !has_profit {
        return;
    }

    let hdr_row = GtkBox::new(Orientation::Horizontal, 4);
    hdr_row.set_margin_top(5);
    let hdr = craft_section_header(
        "TOP NEXT MOVES",
        explain_craft_move_goal(move_goal == CraftMoveGoal::ForProfit),
        tips,
    );
    hdr.set_margin_top(0);
    hdr.set_valign(Align::Center);
    hdr.set_hexpand(true);
    hdr_row.append(&hdr);

    // Compact `[My Build] [Profit]` goal switcher (0 ms local re-render)
    for (goal_id, lbl, is_profit) in [
        (CraftMoveGoal::ForMyBuild, "My Build", false),
        (CraftMoveGoal::ForProfit, "Profit", true),
    ] {
        let btn = Button::with_label(lbl);
        btn.add_css_class("craft-goal-pill");
        if move_goal == goal_id {
            btn.add_css_class("active");
        }
        btn.set_valign(Align::Center);
        tips.attach(&btn, explain_craft_move_goal(is_profit));
        let ui_c = ui.clone();
        btn.connect_clicked(move |_| ui_c.set_craft_move_goal(goal_id));
        hdr_row.append(&btn);
    }

    if show_prov_pill {
        if move_goal == CraftMoveGoal::ForProfit {
            let prep = &report.profit_report;
            if prep.verification_in_progress {
                let p = Label::new(Some("Trade2…"));
                p.add_css_class("prov-pill");
                p.add_css_class("cal");
                p.set_valign(Align::Center);
                tips.attach(&p, explain_craft_move_goal(true));
                hdr_row.append(&p);
            } else if has_verifiable_profit_candidates(prep)
                || prep.moves.iter().any(|m| {
                    m.verify_probe.is_some()
                        && matches!(
                            m.verification,
                            ProfitVerificationState::RateLimited
                                | ProfitVerificationState::TradeInconclusive
                        )
                })
            {
                let is_retry = prep.moves.iter().any(|m| {
                    matches!(
                        m.verification,
                        ProfitVerificationState::RateLimited
                            | ProfitVerificationState::TradeInconclusive
                    )
                });
                let vbtn = Button::with_label(if is_retry { "Retry" } else { "Verify" });
                vbtn.add_css_class("craft-goal-pill");
                vbtn.set_valign(Align::Center);
                tips.attach(
                    &vbtn,
                    RichTooltip::new(
                        "Check Profit on Live Trade2",
                        "pricing",
                        "Checks live PoE 2 Trade listings to confirm or disprove [[offline_estimate|offline profit estimates]].",
                    )
                    .badge("Live Trade Check")
                    .section(
                        "How It Works",
                        "◈ Compares top post-craft outcomes against live [[instant_buyout|Instant Buyout]] listings\n⏳ Paced safely within GGG Trade limits so the Price tab stays responsive",
                    )
                    .keywords(&["offline_estimate", "instant_buyout", "fair_value"]),
                );
                let ui_c = ui.clone();
                vbtn.connect_clicked(move |_| ui_c.maybe_request_profit_verification(true));
                hdr_row.append(&vbtn);
            } else if prep.probes_completed > 0 {
                let pill = Label::new(Some("Trade2"));
                pill.add_css_class("prov-pill");
                pill.add_css_class("det");
                pill.set_valign(Align::Center);
                tips.attach(&pill, explain_craft_move_goal(true));
                hdr_row.append(&pill);
            } else if profit_header_shows_est_pill(prep) {
                let pill = Label::new(Some("Est."));
                pill.add_css_class("prov-pill");
                pill.add_css_class("cal");
                pill.set_valign(Align::Center);
                tips.attach(&pill, explain_craft_move_goal(true));
                hdr_row.append(&pill);
            }
        } else {
            let (prov_lbl, prov_cls, _) = provenance_ui_meta(report.weight_provenance);
            let prov_pill = Label::new(Some(prov_lbl));
            prov_pill.add_css_class("prov-pill");
            prov_pill.add_css_class(prov_cls);
            prov_pill.set_valign(Align::Center);
            tips.attach(
                &prov_pill,
                RichTooltip::new(
                    format!("Odds Source: {}", report.weight_provenance.badge_label()),
                    "mechanic",
                    provenance_tip_summary(report.weight_provenance),
                )
                .badge(prov_lbl)
                .section(
                    "Reading The Badge",
                    "✦ **Det**: guaranteed outcome or exact rule\n◈ **Cal Est. / Range Est.**: weighted odds from [[craft_weights_provenance|mod weight data]]",
                )
                .keywords(&["craft_weights_provenance"]),
            );
            hdr_row.append(&prov_pill);
        }
    }
    container.append(&hdr_row);

    match move_goal {
        CraftMoveGoal::ForMyBuild => build_my_build_moves_list(
            container, report, eval_ctx, has_build, limit, detailed, tips,
        ),
        CraftMoveGoal::ForProfit => {
            build_profit_moves_list(container, report, div_rate, limit, detailed, tips)
        }
    }
}
