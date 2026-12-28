//! Layer 1 (epistemic LCB damping), Layer 2 (no-arbitrage OOD gate), and
//! Layer 3 (iterative live Trade2 probe verification & disproof logging).

#[cfg(not(test))]
use super::ProfitVerifyProbe;
use super::{
    ProfitCraftReport, ProfitCraftVerdict, ProfitMoveRecommendation, ProfitVerificationState,
    TradeProbeOutcome, format_ex_compact, format_signed_ex,
};
use crate::item_state::CraftItemState;
use crate::weights::WeightProvenance;
use poe2_core::fmt::format_wait_short;
use poe2_price::model_v3::{V3Prediction, V3RawExtract};
#[cfg(not(test))]
use std::io::Write as _;
use std::time::Duration;
#[cfg(not(test))]
use std::time::SystemTime;

pub(super) fn v3_pred_to_ex(pred: V3Prediction, live_div: f64) -> (f64, f64, f64) {
    let shift = (live_div / pred.ref_divine_ex).ln();
    let q50_ln = (pred.q50_ln + shift).clamp(-10.0, 20.0);
    let q25_ln = (pred.q25_ln + shift).min(q50_ln).clamp(-10.0, 20.0);
    let q75_ln = (pred.q75_ln + shift).max(q50_ln).clamp(-10.0, 20.0);
    (q50_ln.exp(), q25_ln.exp(), q75_ln.exp())
}

/// Converts a simulated post-craft `V3Prediction` into an unanchored, Layer-1 epistemic LCB
/// Exalt estimate `(lcb_post_ex, lcb_q75_ex, family_sigma, iqr_ln)`.
///
/// Well-supported endgame crafts with tight cross-family agreement (`family_sigma <= 0.55`,
/// `iqr <= 1.65`) receive **zero** penalty; OOD splices or low-iLv leveling gear (`ilvl < 60`,
/// where `POE2M4` has sparse training support) have hallucinated positive jumps shrunk cleanly.
pub(super) fn v3_pred_post_lcb(
    pred: V3Prediction,
    base_pred: V3Prediction,
    live_div: f64,
    price_cap: f64,
    item_ilvl: u8,
) -> (f64, f64, f64, f64) {
    let shift = (live_div / pred.ref_divine_ex).ln();
    let raw_jump_ln = (pred.q50_ln - base_pred.q50_ln).max(0.0);
    let fam_sig = if pred.family_sigma.is_finite() && pred.family_sigma >= 0.0 {
        pred.family_sigma
    } else {
        0.0
    };
    let base_sig = if base_pred.family_sigma.is_finite() && base_pred.family_sigma >= 0.0 {
        base_pred.family_sigma
    } else {
        0.0
    };
    let sigma_jump = (fam_sig - base_sig).max(0.0);
    let iqr_ln = (pred.q75_ln - pred.q25_ln).max(0.0);

    let excess_sigma = (fam_sig - 0.55).max(0.0) + 0.50 * sigma_jump;
    let excess_iqr = (iqr_ln - 1.65).max(0.0);
    // Low-iLv campaign/leveling bases (< iLv 60) have sparse training support and suffer from
    // endgame feature leakage (e.g. Desecrated flag jumping iLv 11 gloves to endgame value).
    // Shrink >90% of unverified positive lift on early campaign bases and cap single-step gain.
    let low_ilvl_pen = if item_ilvl > 0 && item_ilvl < 60 && raw_jump_ln > 0.0 {
        let shrink = if item_ilvl <= 25 {
            0.94
        } else if item_ilvl <= 45 {
            0.94 - ((item_ilvl - 25) as f64 / 20.0) * 0.12
        } else {
            0.82 - ((item_ilvl - 45) as f64 / 15.0) * 0.30
        };
        shrink * raw_jump_ln
    } else {
        0.0
    };
    let lcb_pen_ln = if raw_jump_ln > 0.0 {
        (0.85 * excess_sigma + 0.25 * excess_iqr + low_ilvl_pen).min(raw_jump_ln)
    } else {
        0.0
    };

    let q50_ln = (pred.q50_ln + shift - lcb_pen_ln).clamp(-10.0, 20.0);
    // Relative lift from the base state is bounded independently of any absolute base offset so
    // an identity/filler craft (`pred.q50_ln == base_pred.q50_ln`) ALWAYS equals `current_price_ex`!
    let base_anchored_ln = (base_pred.q50_ln + shift).clamp(-10.0, 20.0);
    let max_rel_up = if item_ilvl > 0 && item_ilvl <= 35 {
        0.08
    } else if item_ilvl > 0 && item_ilvl < 60 {
        0.22
    } else {
        5.0
    };
    let clamped_rel = (q50_ln - base_anchored_ln).clamp(-6.0, max_rel_up);
    let eff_q50_ln = (base_anchored_ln + clamped_rel).clamp(-10.0, 20.0);
    let q75_ln = if item_ilvl > 0 && item_ilvl < 60 {
        (eff_q50_ln + (pred.q75_ln - pred.q50_ln).clamp(0.0, 0.35)).clamp(-10.0, 20.0)
    } else {
        (pred.q75_ln + shift - 0.5 * lcb_pen_ln)
            .max(eff_q50_ln)
            .clamp(-10.0, 20.0)
    };
    (
        eff_q50_ln.exp().min(price_cap),
        q75_ln.exp().min(price_cap),
        fam_sig,
        iqr_ln,
    )
}

/// Renders a clean, parse-valid PoE 2 clipboard text directly from `(item, sim_ext)` so Trade2
/// queries match the exact post-craft item evaluated by `v4`.
pub(super) fn render_post_craft_clipboard(item: &CraftItemState, ext: &V3RawExtract) -> String {
    let mut out = String::with_capacity(512);
    let item_class = if !item.item_class.is_empty() {
        item.item_class.as_str()
    } else {
        &item.item_type
    };
    out.push_str(&format!("Item Class: {item_class}\n"));
    let rarity = if ext.rarity.is_empty() {
        item.rarity.as_str()
    } else {
        ext.rarity.as_str()
    };
    out.push_str(&format!("Rarity: {rarity}\n"));
    if rarity.eq_ignore_ascii_case("Rare") || rarity.eq_ignore_ascii_case("Unique") {
        let title = if !item.item_name.is_empty()
            && !item.item_name.eq_ignore_ascii_case(&item.base_name)
        {
            item.item_name.as_str()
        } else {
            "Crafted Item"
        };
        out.push_str(&format!("{title}\n"));
    }
    out.push_str(&format!("{}\n", item.base_name));

    let mut props: Vec<String> = Vec::new();
    if ext.quality > 0.5 {
        if let Some(cat) = item
            .catalyst_kind
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            props.push(format!(
                "Quality ({cat}): +{}% (augmented)",
                ext.quality.round() as u32
            ));
        } else {
            props.push(format!(
                "Quality: +{}% (augmented)",
                ext.quality.round() as u32
            ));
        }
    }
    if ext.armour > 0.5 {
        props.push(format!("Armour: {}", ext.armour.round() as u32));
    }
    if ext.evasion > 0.5 {
        props.push(format!("Evasion Rating: {}", ext.evasion.round() as u32));
    }
    if ext.prop_es > 0.5 {
        props.push(format!("Energy Shield: {}", ext.prop_es.round() as u32));
    }
    if ext.block > 0.5 {
        props.push(format!("Block chance: {}%", ext.block.round() as u32));
    }
    if ext.phys_avg > 0.5 {
        let lo = (ext.phys_avg * 0.85).round().max(1.0) as u32;
        let hi = (ext.phys_avg * 1.15).round().max(lo as f64) as u32;
        props.push(format!("Physical Damage: {lo}-{hi}"));
    }
    if ext.ele_avg > 0.5 {
        let lo = (ext.ele_avg * 0.85).round().max(1.0) as u32;
        let hi = (ext.ele_avg * 1.15).round().max(lo as f64) as u32;
        props.push(format!("Elemental Damage: {lo}-{hi}"));
    }
    if ext.chaos_avg > 0.5 {
        let lo = (ext.chaos_avg * 0.85).round().max(1.0) as u32;
        let hi = (ext.chaos_avg * 1.15).round().max(lo as f64) as u32;
        props.push(format!("Chaos Damage: {lo}-{hi}"));
    }
    if ext.crit_base > 0.1 {
        props.push(format!("Critical Hit Chance: {:.2}%", ext.crit_base));
    }
    if ext.aps > 0.1 {
        props.push(format!("Attacks per Second: {:.2}", ext.aps));
    }
    if ext.prop_spirit > 0.5 {
        props.push(format!("Spirit: {}", ext.prop_spirit.round() as u32));
    }
    if ext.sockets > 0 {
        let socks = vec!["S"; (ext.sockets as usize).min(6)].join(" ");
        props.push(format!("Sockets: {socks}"));
    }
    if !props.is_empty() {
        out.push_str("--------\n");
        for p in props {
            out.push_str(&p);
            out.push('\n');
        }
    }

    let ilvl = if ext.ilvl > 0 {
        ext.ilvl.clamp(1, 100) as u8
    } else if item.ilvl > 0 {
        item.ilvl
    } else {
        82
    };
    out.push_str("--------\n");
    out.push_str(&format!("Item Level: {ilvl}\n"));

    if !ext.ench_mods.is_empty() {
        out.push_str("--------\n");
        for m in &ext.ench_mods {
            let clean = m.trim_end_matches("(enchant)").trim();
            out.push_str(&format!("{clean} (enchant)\n"));
        }
    }
    if !ext.rune_mods.is_empty() {
        out.push_str("--------\n");
        for m in &ext.rune_mods {
            let clean = m.trim_end_matches("(rune)").trim();
            out.push_str(&format!("{clean} (rune)\n"));
        }
    }
    if !ext.imp_mods.is_empty() {
        out.push_str("--------\n");
        for m in &ext.imp_mods {
            if m.starts_with("Grants Skill:") {
                out.push_str(&format!("{m}\n"));
            } else {
                let clean = m.trim_end_matches("(implicit)").trim();
                out.push_str(&format!("{clean} (implicit)\n"));
            }
        }
    }

    let has_explicits =
        !ext.frac_mods.is_empty() || !ext.pure_exp_mods.is_empty() || !ext.desec_mods.is_empty();
    if has_explicits {
        out.push_str("--------\n");
        for m in &ext.frac_mods {
            let clean = m.trim_end_matches("(fractured)").trim();
            out.push_str(&format!("{clean} (fractured)\n"));
        }
        for m in &ext.pure_exp_mods {
            out.push_str(m.trim());
            out.push('\n');
        }
        for m in &ext.desec_mods {
            let clean = m.trim_end_matches("(desecrated)").trim();
            out.push_str(&format!("{clean} (desecrated)\n"));
        }
    }
    out
}

/// Layer 2 Economic No-Arbitrage & OOD Sanity Gate.
///
/// Catches "infinite money glitch" offline hallucinations (e.g. a 0.62 Ex Essence claiming
/// +43 Ex on a 1 Ex iLv 32 base where training data has 0 low-iLv samples) and high epistemic
/// cross-family disagreement, demoting unverified `Profitable` moves to `NeedsVerify` until
/// confirmed by live Trade2 comps.
pub(super) fn apply_ood_and_no_arbitrage_gate(
    mv: &mut ProfitMoveRecommendation,
    current_price_ex: f64,
    item_ilvl: u8,
) {
    if matches!(
        mv.verification,
        ProfitVerificationState::TradeVerified | ProfitVerificationState::TradeDisproved
    ) {
        return;
    }
    if mv.net_profit_ex <= 0.0 || !mv.net_profit_ex.is_finite() {
        mv.ood_reason = None;
        if mv.verification == ProfitVerificationState::SuspiciousOod {
            mv.verification = ProfitVerificationState::MlEstimate;
        }
        return;
    }

    let eff_prob = mv.profit_prob.max(0.08);
    let eff_input_ex = current_price_ex.max(0.5) + mv.cost_ex.max(0.1) / eff_prob;
    let is_perfect_ess = mv.action_label.starts_with("Perfect Essence");
    let is_det_mod = mv
        .verify_probe
        .as_ref()
        .is_some_and(|p| p.is_deterministic_mod);
    let arb_limit_ex = if is_det_mod && mv.profit_prob >= 0.75 {
        // A deterministic click cannot sustainably print >35% of base value + 8x orb cost in
        // free arbitrage on a liquid Trade2 market without being verified first!
        (0.35 * current_price_ex.max(1.0) + 8.0 * mv.cost_ex.max(0.25) + 3.5).max(5.0)
    } else if item_ilvl > 0 && item_ilvl < 65 {
        (2.5 * eff_input_ex + 3.5).max(4.5)
    } else {
        (0.35 * current_price_ex.max(1.0) + 8.0 * (mv.cost_ex.max(0.25) / eff_prob) + 4.0)
            .min(4.0 * eff_input_ex + 12.0)
            .max(10.0)
    };

    let mut reason: Option<String> = None;
    if mv.expected_value_gain_ex > arb_limit_ex {
        reason = Some(format!(
            "Unusually large jump (+{:.1} Ex from a {:.2} Ex craft on a ~{:.1} Ex item). Run a live Trade2 check before spending currency.",
            mv.expected_value_gain_ex, mv.cost_ex, current_price_ex,
        ));
    } else if item_ilvl > 0
        && item_ilvl < 60
        && (is_perfect_ess
            || mv.net_profit_ex >= 0.35
            || mv.expected_post_price_ex > current_price_ex * 3.0 + 2.5)
    {
        reason = Some(format!(
            "Leveling gear (iLv {item_ilvl}) rarely sells above orb cost. Check live Trade2 first, or switch to My Build.",
        ));
    } else if mv.post_family_sigma >= 1.05 || mv.post_iqr_ln >= 2.85 {
        reason = Some(
            "Wide market price spread for this mod combo. Run a live Trade2 check before spending currency."
                .to_string(),
        );
    }

    if let Some(msg) = reason {
        mv.verification = ProfitVerificationState::SuspiciousOod;
        mv.ood_reason = Some(msg);
        if mv.verdict == ProfitCraftVerdict::Profitable {
            mv.verdict = ProfitCraftVerdict::NeedsVerify;
        }
    } else if mv.verification == ProfitVerificationState::SuspiciousOod {
        mv.verification = ProfitVerificationState::MlEstimate;
        mv.ood_reason = None;
    }
}

/// Re-sorts profit moves and refreshes `report.verdict` & `report.verdict_summary`.
pub fn sort_and_summarize_profit_report(report: &mut ProfitCraftReport, truncate_to_5: bool) {
    let tier_rank = |mv: &ProfitMoveRecommendation| -> u8 {
        match (mv.verdict, mv.verification) {
            (ProfitCraftVerdict::Profitable, ProfitVerificationState::TradeVerified) => 0,
            (ProfitCraftVerdict::Profitable, _) => 1,
            (ProfitCraftVerdict::NeedsVerify, _) => 2,
            (ProfitCraftVerdict::Marginal, ProfitVerificationState::TradeVerified) => 3,
            (ProfitCraftVerdict::Marginal, _) => 4,
            (ProfitCraftVerdict::NegativeEv, _) => 5,
            (ProfitCraftVerdict::Unavailable, _) => 6,
        }
    };
    report.moves.sort_by(|a, b| {
        tier_rank(a)
            .cmp(&tier_rank(b))
            .then_with(|| b.net_profit_ex.total_cmp(&a.net_profit_ex))
            .then_with(|| b.profit_prob.total_cmp(&a.profit_prob))
            .then_with(|| a.cost_ex.total_cmp(&b.cost_ex))
            .then_with(|| a.action_label.cmp(&b.action_label))
    });
    if truncate_to_5 {
        report.moves.truncate(5);
    }

    let live_div = if report.live_divine_ex > 1.0 {
        report.live_divine_ex
    } else {
        352.4
    };
    let now_prefix = if report.current_price_live {
        "Now "
    } else {
        "Now ~"
    };
    let now_str = format_ex_compact(report.current_price_ex, live_div);

    let (verdict, verdict_summary) = if let Some(best) = report.moves.first() {
        match best.verdict {
            ProfitCraftVerdict::Profitable => {
                let tag = if best.verification == ProfitVerificationState::TradeVerified {
                    "✓ Trade2 +EV"
                } else {
                    "◈ +EV (est.)"
                };
                (
                    ProfitCraftVerdict::Profitable,
                    format!(
                        "{tag} · {} ({} avg, {}%) · {now_prefix}{now_str}",
                        best.action_label,
                        format_signed_ex(best.net_profit_ex, live_div),
                        (best.profit_prob * 100.0).round() as u32
                    ),
                )
            }
            ProfitCraftVerdict::NeedsVerify => {
                let status = if report.verification_in_progress
                    || best.verification == ProfitVerificationState::Verifying
                {
                    "Checking live Trade…"
                } else if best.verification == ProfitVerificationState::RateLimited {
                    "Trade cooling down"
                } else if best.verification == ProfitVerificationState::TradeInconclusive {
                    "Few live Trade matches"
                } else {
                    "Needs live Trade check"
                };
                (
                    ProfitCraftVerdict::NeedsVerify,
                    format!(
                        "{status} · {} ({} est.) · {now_prefix}{now_str}",
                        best.action_label,
                        format_signed_ex(best.net_profit_ex, live_div),
                    ),
                )
            }
            ProfitCraftVerdict::Marginal => {
                let tag = if best.verification == ProfitVerificationState::TradeVerified {
                    "Thin margin (Trade2)"
                } else {
                    "Thin margin"
                };
                (
                    ProfitCraftVerdict::Marginal,
                    format!(
                        "{tag} · {} ({} est., within price noise) · {now_prefix}{now_str}",
                        best.action_label,
                        format_signed_ex(best.net_profit_ex, live_div)
                    ),
                )
            }
            ProfitCraftVerdict::NegativeEv => {
                let suffix = if report.probes_disproved > 0 {
                    " [Trade2-verified]"
                } else {
                    ""
                };
                if report.item_ilvl > 0 && report.item_ilvl < 60 {
                    (
                        ProfitCraftVerdict::NegativeEv,
                        format!(
                            "Leveling base (iLv {}){suffix} · Don't craft to sell · Use My Build",
                            report.item_ilvl,
                        ),
                    )
                } else {
                    (
                        ProfitCraftVerdict::NegativeEv,
                        format!(
                            "Don't craft to sell{suffix} · All moves lose Ex · {now_prefix}{now_str}",
                        ),
                    )
                }
            }
            ProfitCraftVerdict::Unavailable => (
                ProfitCraftVerdict::Unavailable,
                "No evaluable market moves for this item.".to_string(),
            ),
        }
    } else {
        (
            ProfitCraftVerdict::Unavailable,
            "No legal affordable crafting moves for this item.".to_string(),
        )
    };
    report.verdict = verdict;
    report.verdict_summary = verdict_summary;
}

#[inline]
fn damped_reanchor_scale(scale: f64) -> f64 {
    if scale > 1.0 {
        let ln_s = scale.ln();
        (ln_s / (1.0 + ln_s / 3.0)).exp()
    } else {
        scale
    }
}

/// Returns `true` strictly for truly single-outcome deterministic crafts (e.g. Guaranteed single-mod
/// Magic Essence, 1-target Perfect Essence, Quality 20%, Artificer Sockets, Annul + Omen of Light).
/// Multi-outcome uniform gambles (`Fracturing Orb`, `Annulment`, multi-target `Perfect Essence`,
/// `AttributeChoice` Magic Essence) return `false` so live re-anchor never snaps their `profit_prob`
/// to `1.0 / 0.0`.
fn is_single_outcome_deterministic_move(mv: &ProfitMoveRecommendation) -> bool {
    if mv.provenance != WeightProvenance::Deterministic {
        return false;
    }
    match mv.verify_probe.as_ref() {
        Some(pr) => pr.is_deterministic_mod && !pr.is_anchor_ratio,
        None => {
            mv.action_label.starts_with("Quality to ")
                || mv.action_label.contains("Artificer's Orb")
                || mv.action_label == "Orb of Annulment + Omen of Light"
        }
    }
}

/// Instantly re-anchors an already-computed offline `ProfitCraftReport` when live `PriceUpdate`
/// finishes after `CraftReportReady`, without re-running PoB or ML inference.
pub fn reanchor_profit_report_to_live_price(
    report: &mut ProfitCraftReport,
    live_fair_ex: f64,
    live_q25_ex: f64,
    live_q75_ex: f64,
    live_div: f64,
) -> bool {
    if !live_fair_ex.is_finite()
        || live_fair_ex <= 0.0
        || report.verdict == ProfitCraftVerdict::Unavailable
        || report.moves.is_empty()
    {
        return false;
    }
    if report.current_price_live && (report.current_price_ex - live_fair_ex).abs() < 0.05 {
        return false;
    }

    let was_live = report.current_price_live;
    let old_cur = report.current_price_ex.max(0.05);
    let ml_cur = if report.ml_current_price_ex.is_finite() && report.ml_current_price_ex > 0.0 {
        report.ml_current_price_ex
    } else {
        report.current_price_ex
    }
    .max(0.05);
    if !report.ml_current_price_ex.is_finite() || report.ml_current_price_ex <= 0.0 {
        report.ml_current_price_ex = ml_cur;
    }

    let prev_scale = (old_cur / ml_cur).clamp(1e-4, 200.0);
    let prev_damped_scale = damped_reanchor_scale(prev_scale);
    let scale = (live_fair_ex / ml_cur).clamp(1e-4, 200.0);
    let damped_scale = damped_reanchor_scale(scale);

    // Exact inverse of `reanchor_price` so `upside_price_ex` and `verify_probe.ml_probe_price_ex`
    // also remain idempotent across repeated live price updates!
    let unanchor_price = |cur_px: f64| -> f64 {
        let cur_px = cur_px.max(0.05);
        if !was_live {
            return cur_px;
        }
        if cur_px >= old_cur {
            (ml_cur + (cur_px - old_cur) / prev_damped_scale).max(0.05)
        } else {
            (ml_cur * (cur_px / old_cur)).max(0.05)
        }
    };
    let reanchor_price = |ml_px: f64| -> f64 {
        let ml_px = ml_px.max(0.05);
        if ml_px >= ml_cur {
            (live_fair_ex + (ml_px - ml_cur) * damped_scale).max(0.05)
        } else {
            (live_fair_ex * (ml_px / ml_cur)).max(0.05)
        }
    };

    report.current_price_ex = live_fair_ex;
    report.current_q25_ex = if live_q25_ex.is_finite() && live_q25_ex > 0.0 {
        live_q25_ex.min(live_fair_ex)
    } else {
        live_fair_ex * 0.75
    };
    report.current_q75_ex = if live_q75_ex.is_finite() && live_q75_ex >= live_fair_ex {
        live_q75_ex
    } else {
        live_fair_ex * 1.35
    };
    report.current_price_live = true;
    if live_div.is_finite() && live_div > 1.0 {
        report.live_divine_ex = live_div;
    }

    let eff_div = if report.live_divine_ex > 1.0 {
        report.live_divine_ex
    } else {
        352.4
    };
    for mv in &mut report.moves {
        let is_single_outcome = is_single_outcome_deterministic_move(mv);
        // Never overwrite moves already grounded by a direct Trade2 probe — only update their
        // gain/net, summary, and verdict/verification relative to the live baseline!
        if matches!(
            mv.verification,
            ProfitVerificationState::TradeVerified | ProfitVerificationState::TradeDisproved
        ) {
            mv.expected_value_gain_ex = mv.expected_post_price_ex - live_fair_ex;
            mv.net_profit_ex = mv.expected_value_gain_ex - mv.cost_ex;
            if mv.net_profit_ex <= 0.0 {
                if is_single_outcome || mv.upside_price_ex <= live_fair_ex + mv.cost_ex {
                    mv.profit_prob = 0.0;
                } else {
                    let breakeven = (live_fair_ex + mv.cost_ex).max(0.05);
                    let spread_ln = (mv.upside_price_ex / mv.expected_post_price_ex.max(0.05))
                        .ln()
                        .max(0.25);
                    let z = (mv.expected_post_price_ex.max(0.05).ln() - breakeven.ln()) / spread_ln;
                    mv.profit_prob = (1.0 / (1.0 + (-1.7 * z).exp())).clamp(0.0, 0.5);
                }
            }
            mv.verdict =
                classify_profit_verdict(mv.net_profit_ex, mv.profit_prob, live_fair_ex, mv.cost_ex);
            if mv.verdict == ProfitCraftVerdict::NegativeEv
                && mv.verification == ProfitVerificationState::TradeVerified
            {
                mv.verification = ProfitVerificationState::TradeDisproved;
                report.probes_disproved = report.probes_disproved.saturating_add(1);
            }
            let tag = if mv.verification == ProfitVerificationState::TradeDisproved {
                "Trade2 disproved"
            } else {
                "Trade2 verified"
            };
            mv.summary = format!(
                "{tag} · Live baseline {} · After {} ({} val, -{} cost, {} net)",
                format_ex_compact(live_fair_ex, eff_div),
                format_ex_compact(mv.expected_post_price_ex, eff_div),
                format_signed_ex(mv.expected_value_gain_ex, eff_div),
                format_ex_compact(mv.cost_ex, eff_div),
                format_signed_ex(mv.net_profit_ex, eff_div),
            );
            continue;
        }
        // Anchor from immutable `(report.ml_current_price_ex, mv.ml_post_price_ex)` WITHOUT
        // overwriting `mv.ml_post_price_ex` so repeated live re-anchors are idempotent!
        let ml_post = if mv.ml_post_price_ex.is_finite() && mv.ml_post_price_ex > 0.0 {
            mv.ml_post_price_ex
        } else {
            mv.expected_post_price_ex
        }
        .max(0.05);
        if !mv.ml_post_price_ex.is_finite() || mv.ml_post_price_ex <= 0.0 {
            mv.ml_post_price_ex = ml_post;
        }
        let ml_upside = unanchor_price(mv.upside_price_ex);
        mv.expected_post_price_ex = reanchor_price(ml_post);
        mv.upside_price_ex = reanchor_price(ml_upside).max(mv.expected_post_price_ex);
        if let Some(ref mut pr) = mv.verify_probe {
            let ml_probe = unanchor_price(pr.ml_probe_price_ex);
            pr.ml_probe_price_ex = reanchor_price(ml_probe);
        }
        mv.expected_value_gain_ex = mv.expected_post_price_ex - live_fair_ex;
        mv.net_profit_ex = mv.expected_value_gain_ex - mv.cost_ex;
        if is_single_outcome {
            mv.profit_prob = if mv.net_profit_ex > 0.0 { 1.0 } else { 0.0 };
        } else {
            // Re-estimate break-even win probability from post-craft dispersion (`upside` vs `post`)
            let breakeven = (live_fair_ex + mv.cost_ex).max(0.05);
            let spread_ln = (mv.upside_price_ex / mv.expected_post_price_ex.max(0.05))
                .ln()
                .max(0.25);
            let z = (mv.expected_post_price_ex.ln() - breakeven.ln()) / spread_ln;
            mv.profit_prob = (1.0 / (1.0 + (-1.7 * z).exp())).clamp(0.0, 1.0);
        }
        mv.verdict =
            classify_profit_verdict(mv.net_profit_ex, mv.profit_prob, live_fair_ex, mv.cost_ex);
        mv.summary = format!(
            "Live baseline {} · After {} ({} val, -{} cost, {} net)",
            format_ex_compact(live_fair_ex, eff_div),
            format_ex_compact(mv.expected_post_price_ex, eff_div),
            format_signed_ex(mv.expected_value_gain_ex, eff_div),
            format_ex_compact(mv.cost_ex, eff_div),
            format_signed_ex(mv.net_profit_ex, eff_div),
        );
        apply_ood_and_no_arbitrage_gate(mv, live_fair_ex, report.item_ilvl);
    }

    sort_and_summarize_profit_report(report, false);
    true
}

/// Returns true if the report has any positive-EV or OOD-flagged candidate eligible for live
/// Trade2 verification.
pub fn has_verifiable_profit_candidates(report: &ProfitCraftReport) -> bool {
    select_next_verify_probe_index(report).is_some()
}

/// Picks the next highest-priority unverified positive/OOD move index for iterative Trade2
/// grounding. Returns `None` once either a move is Trade2-confirmed `+EV` at rank 0 or no
/// unverified positive candidates remain.
pub fn select_next_verify_probe_index(report: &ProfitCraftReport) -> Option<usize> {
    if report.verdict == ProfitCraftVerdict::Unavailable {
        return None;
    }
    if let Some(top) = report.moves.first()
        && top.verdict == ProfitCraftVerdict::Profitable
        && top.verification == ProfitVerificationState::TradeVerified
    {
        return None;
    }
    report.moves.iter().position(|mv| {
        mv.verify_probe.is_some()
            && matches!(
                mv.verification,
                ProfitVerificationState::MlEstimate
                    | ProfitVerificationState::SuspiciousOod
                    | ProfitVerificationState::Verifying
            )
            && (mv.net_profit_ex > 0.0 || mv.verdict == ProfitCraftVerdict::NeedsVerify)
    })
}

/// Applies one Trade2 verification probe outcome to `report.moves[idx]`, propagates any
/// detected flat commodity floor across remaining unverified moves, re-sorts, and returns
/// `Some(discrepancy_ratio)` when the ML estimate deviated by `>= 2.5x` (for Layer 4 logging).
pub fn apply_trade_probe_result(
    report: &mut ProfitCraftReport,
    idx: usize,
    outcome: TradeProbeOutcome,
) -> Option<(f64, f64)> {
    if idx >= report.moves.len() {
        return None;
    }
    let live_div = if report.live_divine_ex > 1.0 {
        report.live_divine_ex
    } else {
        352.4
    };
    let current_ex = report.current_price_ex.max(0.05);
    let mut hard_neg_pair: Option<(f64, f64)> = None;
    let mut commodity_floor_cap: Option<(f64, f64)> = None;
    let is_rate_limited = matches!(outcome, TradeProbeOutcome::RateLimited { .. });

    match outcome {
        TradeProbeOutcome::Verified {
            fair_ex,
            q25_ex,
            q75_ex,
            comp_count,
            total_matches,
            trade_url,
            live_weight,
        } => {
            report.probes_completed = report.probes_completed.saturating_add(1);
            let mv = &mut report.moves[idx];
            let probe = mv.verify_probe.clone();
            let old_ml_post =
                if mv.expected_post_price_ex.is_finite() && mv.expected_post_price_ex > 0.0 {
                    mv.expected_post_price_ex
                } else {
                    mv.ml_post_price_ex.max(0.05)
                };
            if !mv.ml_post_price_ex.is_finite() || mv.ml_post_price_ex <= 0.0 {
                mv.ml_post_price_ex = old_ml_post;
            }
            let ml_probe_ex = probe
                .as_ref()
                .map(|p| p.ml_probe_price_ex)
                .filter(|&x| x.is_finite() && x > 0.0)
                .unwrap_or(old_ml_post.max(0.1));
            let is_anchor_ratio = probe.as_ref().is_some_and(|p| p.is_anchor_ratio);
            let is_det_mod = probe.as_ref().is_some_and(|p| p.is_deterministic_mod);

            let probe_prob = probe
                .as_ref()
                .map(|p| p.probe_stratum_prob)
                .filter(|&p| p.is_finite() && p > 0.0 && p <= 1.0)
                .unwrap_or(if is_det_mod { 1.0 } else { 0.12 });
            let ratio = (fair_ex / ml_probe_ex.max(0.05)).clamp(0.01, 4.0);
            let at_base_floor = fair_ex <= current_ex * 1.25 + 0.50;
            let new_post = if !is_anchor_ratio {
                fair_ex.max(0.05)
            } else if is_det_mod {
                // Multi-removal Perfect Essence: probe was the best-case removal, so cap by `fair_ex`.
                (old_ml_post * ratio).min(fair_ex * 1.10).max(0.05)
            } else if at_base_floor {
                // Even the jackpot stochastic hit is trapped at the base price floor!
                (current_ex + (old_ml_post - current_ex).max(0.0) * ratio.min(0.15))
                    .min(fair_ex.max(current_ex))
                    .max(0.05)
            } else if fair_ex < ml_probe_ex {
                // Trade2 disproved the jackpot downward: shrink the positive expected gain conservatively.
                (current_ex + (old_ml_post - current_ex) * ratio).max(0.05)
            } else {
                // Trade2 confirmed the jackpot at/above ML: ONLY credit the probed stratum's true
                // hit probability `probe_prob` so filler strata are never falsely multiplied!
                // On low-iLv items (< 65), also bound unverified filler strata to `current_ex` so
                // a single jackpot hit never hides hallucinated 4x filler rolls!
                let non_probe_p = (1.0 - probe_prob).max(0.05);
                let mut filler_ex =
                    ((old_ml_post - probe_prob * ml_probe_ex) / non_probe_p).max(0.0);
                if report.item_ilvl > 0
                    && report.item_ilvl < 65
                    && filler_ex > current_ex * 1.35 + 0.50
                {
                    filler_ex = current_ex;
                    mv.profit_prob = mv.profit_prob.min(probe_prob);
                }
                let capped_jackpot = fair_ex.min(ml_probe_ex * 3.5);
                (non_probe_p * filler_ex + probe_prob * capped_jackpot).max(0.05)
            };

            let new_gain = new_post - current_ex;
            let new_net = new_gain - mv.cost_ex;
            if at_base_floor && new_post <= current_ex + mv.cost_ex {
                mv.profit_prob = 0.0;
            } else if is_det_mod && new_post <= current_ex + mv.cost_ex {
                mv.profit_prob = if fair_ex <= current_ex + mv.cost_ex {
                    0.0
                } else {
                    (mv.profit_prob * ratio).clamp(0.0, 0.5)
                };
            } else if ratio < 0.6 {
                mv.profit_prob = (mv.profit_prob * ratio.sqrt()).clamp(0.0, 1.0);
            }

            mv.expected_post_price_ex = new_post;
            mv.expected_value_gain_ex = new_gain;
            mv.net_profit_ex = new_net;
            mv.upside_price_ex = if is_det_mod {
                q75_ex.max(fair_ex).max(new_post)
            } else {
                fair_ex.max(new_post)
            };
            mv.verified_comp_count = Some(comp_count);
            mv.verified_total_matches = Some(total_matches);
            mv.verified_trade_url = trade_url;
            mv.ood_reason = None;

            mv.verdict = classify_profit_verdict(new_net, mv.profit_prob, current_ex, mv.cost_ex);
            // Economic No-Arbitrage Hard Law on leveling bases (< iLv 60): a cheap deterministic
            // Essence click on a low-iLv base cannot print 3x+ free money on a liquid market —
            // high Trade2 comps come from survivorship bias (players only craft Perfect Essences
            // onto endgame gear!). Never stamp green `TradeVerified` on impossible leveling arb!
            let leveling_arb_bias = report.item_ilvl > 0
                && report.item_ilvl < 60
                && is_det_mod
                && new_net > (current_ex * 2.0 + mv.cost_ex * 2.5 + 3.0);
            let gap = (ml_probe_ex / fair_ex.max(0.05)).max(fair_ex / ml_probe_ex.max(0.05));
            let was_disproved = mv.verdict == ProfitCraftVerdict::NegativeEv
                || (old_ml_post > new_post * 1.8 && mv.verdict != ProfitCraftVerdict::Profitable);
            if leveling_arb_bias {
                mv.verification = ProfitVerificationState::TradeInconclusive;
                mv.verdict = ProfitCraftVerdict::NeedsVerify;
                mv.ood_reason = Some(format!(
                    "Low-iLv filter: Trade2 listings with this Essence are stronger endgame crafts, so an iLv {} leveling base will not reliably sell for ~{}.",
                    report.item_ilvl,
                    format_ex_compact(new_post, live_div),
                ));
            } else if was_disproved {
                mv.verification = ProfitVerificationState::TradeDisproved;
                report.probes_disproved = report.probes_disproved.saturating_add(1);
            } else {
                mv.verification = ProfitVerificationState::TradeVerified;
            }

            let probe_lbl = probe
                .as_ref()
                .map(|p| p.probe_label.as_str())
                .unwrap_or("post-craft");
            let tag = if leveling_arb_bias {
                "Unverified (low-iLv filter)"
            } else if was_disproved {
                "Trade2 disproved"
            } else {
                "Trade2 verified"
            };
            mv.summary = format!(
                "{tag} ({comp_count} comps, {total_matches} listings for {probe_lbl}) · Est. ~{}, Trade2 ~{} ({} val, -{} cost, {} net)",
                format_ex_compact(old_ml_post, live_div),
                format_ex_compact(new_post, live_div),
                format_signed_ex(new_gain, live_div),
                format_ex_compact(mv.cost_ex, live_div),
                format_signed_ex(new_net, live_div),
            );
            if !leveling_arb_bias
                && let Some(q25) = (q25_ex.is_finite() && q25_ex > 0.0).then_some(q25_ex)
                && was_disproved
            {
                mv.ood_reason = Some(format!(
                    "Offline estimate was ~{} (checked outcome ~{}), while live Trade2 shows ~{} (range {}–{}, {} comps).",
                    format_ex_compact(old_ml_post, live_div),
                    format_ex_compact(ml_probe_ex, live_div),
                    format_ex_compact(fair_ex, live_div),
                    format_ex_compact(q25, live_div),
                    format_ex_compact(q75_ex.max(fair_ex), live_div),
                    comp_count,
                ));
            }

            if gap >= 2.5 && live_weight >= 0.15 && comp_count >= 2 {
                hard_neg_pair = Some((ml_probe_ex, fair_ex));
            }
            // If Trade2 proved this base sits in a massive flat commodity floor (e.g. 200+
            // listings at <= 2.5 Ex even WITH a strong crafted mod), flag & conservatively cap
            // remaining unverified moves that claim > 2.5x above that floor!
            if total_matches >= 200 && fair_ex <= 2.5 && fair_ex <= current_ex * 1.6 + 1.0 {
                commodity_floor_cap = Some((fair_ex, ratio.clamp(0.05, 0.55)));
            }
        }
        TradeProbeOutcome::Inconclusive { note } => {
            report.probes_completed = report.probes_completed.saturating_add(1);
            let mv = &mut report.moves[idx];
            mv.verification = ProfitVerificationState::TradeInconclusive;
            mv.ood_reason = Some(note);
            if mv.verdict == ProfitCraftVerdict::Profitable {
                mv.verdict = ProfitCraftVerdict::NeedsVerify;
            }
        }
        TradeProbeOutcome::RateLimited { wait_secs, note } => {
            let mv = &mut report.moves[idx];
            mv.verification = ProfitVerificationState::RateLimited;
            mv.ood_reason = Some(note.clone());
            if mv.verdict == ProfitCraftVerdict::Profitable {
                mv.verdict = ProfitCraftVerdict::NeedsVerify;
            }
            let banner_note = if let Some(s) = wait_secs {
                format!(
                    "GGG Trade cooling down: retry in {} (or check live listings on the Price tab).",
                    format_wait_short(s)
                )
            } else {
                note
            };
            report.verification_note = Some(banner_note);
        }
    }

    // Propagate confirmed flat commodity floor to remaining unverified moves on the same base.
    if let Some((floor_ex, damp_ratio)) = commodity_floor_cap {
        for (i, mv) in report.moves.iter_mut().enumerate() {
            if i == idx
                || matches!(
                    mv.verification,
                    ProfitVerificationState::TradeVerified
                        | ProfitVerificationState::TradeDisproved
                )
            {
                continue;
            }
            if mv.net_profit_ex > 0.0 && mv.expected_post_price_ex > floor_ex * 2.5 {
                let damped_post =
                    (current_ex + (mv.expected_post_price_ex - current_ex) * damp_ratio).max(0.05);
                mv.expected_post_price_ex = damped_post;
                mv.expected_value_gain_ex = damped_post - current_ex;
                mv.net_profit_ex = mv.expected_value_gain_ex - mv.cost_ex;
                if mv.net_profit_ex <= 0.0 {
                    mv.profit_prob = (mv.profit_prob * damp_ratio).clamp(0.0, 0.25);
                }
                mv.verdict = classify_profit_verdict(
                    mv.net_profit_ex,
                    mv.profit_prob,
                    current_ex,
                    mv.cost_ex,
                );
                mv.summary = format!(
                    "Dampened by ~{} Trade2 base floor · Now {} · After {} ({} val, -{} cost, {} net)",
                    format_ex_compact(floor_ex, live_div),
                    format_ex_compact(current_ex, live_div),
                    format_ex_compact(damped_post, live_div),
                    format_signed_ex(mv.expected_value_gain_ex, live_div),
                    format_ex_compact(mv.cost_ex, live_div),
                    format_signed_ex(mv.net_profit_ex, live_div),
                );
                if mv.verdict == ProfitCraftVerdict::Profitable {
                    mv.verdict = ProfitCraftVerdict::NeedsVerify;
                    mv.verification = ProfitVerificationState::SuspiciousOod;
                    mv.ood_reason = Some(format!(
                        "Dampened after Trade2 confirmed this base sits near a ~{} commodity floor.",
                        format_ex_compact(floor_ex, live_div),
                    ));
                }
            }
        }
    }

    if !is_rate_limited && report.probes_completed > 0 {
        let any_verified = report
            .moves
            .iter()
            .any(|m| m.verification == ProfitVerificationState::TradeVerified);
        report.verification_note = Some(if report.probes_disproved > 0 {
            format!(
                "Trade2 checked {} move(s) and disproved {} inflated offline estimate(s).",
                report.probes_completed, report.probes_disproved
            )
        } else if any_verified {
            format!("Trade2 verified ({} check(s)).", report.probes_completed)
        } else {
            format!(
                "Trade2 checked {} move(s) (inconclusive).",
                report.probes_completed
            )
        });
    }

    sort_and_summarize_profit_report(report, false);
    hard_neg_pair
}

pub(super) fn classify_profit_verdict(
    net_profit_ex: f64,
    profit_prob: f64,
    current_price_ex: f64,
    cost_ex: f64,
) -> ProfitCraftVerdict {
    if !net_profit_ex.is_finite() || net_profit_ex <= 0.0 {
        return ProfitCraftVerdict::NegativeEv;
    }
    let noise_margin = (0.15 * current_price_ex).max(0.40).max(0.25 * cost_ex);
    if net_profit_ex >= noise_margin && profit_prob >= 0.15 {
        ProfitCraftVerdict::Profitable
    } else {
        ProfitCraftVerdict::Marginal
    }
}

/// Runs the Layer-3 iterative `Propose (ML) → Verify (Trade2) → Re-rank/Fallback` loop on
/// `report` (capped at `max_probes`, rate-limit safe), emitting progressive updates after each
/// probe and logging `>= 2.5×` OOD discrepancies to `<cache_dir>/ood_craft_disproofs.jsonl`.
pub fn verify_profit_report_iterative<C, F>(
    price_svc: &poe2_price::PriceService,
    report: &mut ProfitCraftReport,
    league: &str,
    max_probes: usize,
    should_cancel: C,
    mut on_progress: F,
) where
    C: Fn() -> bool + Sync,
    F: FnMut(&ProfitCraftReport),
{
    if max_probes == 0 || !has_verifiable_profit_candidates(report) {
        return;
    }
    report.verification_in_progress = true;
    let effective_league = price_svc.effective_league(league);

    for probe_idx in 0..max_probes {
        if should_cancel() {
            break;
        }
        // Pace consecutive background probes (~2s apart, cancellable every 100ms) so we
        // never burst GGG's short 5-per-10s search window!
        if probe_idx > 0 {
            for _ in 0..20 {
                if should_cancel() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            if should_cancel() {
                break;
            }
        }
        let Some(idx) = select_next_verify_probe_index(report) else {
            break;
        };
        let Some(probe) = report.moves[idx].verify_probe.clone() else {
            break;
        };
        let action_label = report.moves[idx].action_label.clone();
        let fam_sigma = report.moves[idx].post_family_sigma;
        let iqr_ln = report.moves[idx].post_iqr_ln;
        report.moves[idx].verification = ProfitVerificationState::Verifying;
        sort_and_summarize_profit_report(report, false);
        on_progress(report);

        // Re-find index in case sorting shifted order (usually idx stays stable)
        let cur_idx = report
            .moves
            .iter()
            .position(|m| m.action_label == action_label)
            .unwrap_or(idx);

        let outcome = price_svc.verify_craft_probe_live_cancellable(
            &probe,
            &effective_league,
            &should_cancel,
        );
        if should_cancel() {
            break;
        }
        let is_rate_limited = matches!(outcome, TradeProbeOutcome::RateLimited { .. });
        let outcome_meta = match &outcome {
            TradeProbeOutcome::Verified {
                q25_ex,
                q75_ex,
                comp_count,
                total_matches,
                ..
            } => Some((*q25_ex, *q75_ex, *comp_count, *total_matches)),
            _ => None,
        };

        if let Some((ml_ex, trade_ex)) = apply_trade_probe_result(report, cur_idx, outcome)
            && let Some((q25_ex, q75_ex, comp_count, total_matches)) = outcome_meta
        {
            #[cfg(not(test))]
            log_ood_craft_disproof(
                &effective_league,
                &action_label,
                &probe,
                ml_ex,
                trade_ex,
                q25_ex,
                q75_ex,
                comp_count,
                total_matches,
                fam_sigma,
                iqr_ln,
            );
            #[cfg(test)]
            let _ = (
                &effective_league,
                &action_label,
                &probe,
                ml_ex,
                trade_ex,
                q25_ex,
                q75_ex,
                comp_count,
                total_matches,
                fam_sigma,
                iqr_ln,
            );
        }
        on_progress(report);

        if is_rate_limited {
            break;
        }
    }

    report.verification_in_progress = false;
    // Restore any move left in `Verifying` state if cancelled mid-probe.
    for mv in &mut report.moves {
        if mv.verification == ProfitVerificationState::Verifying {
            mv.verification = if mv.ood_reason.is_some() {
                ProfitVerificationState::SuspiciousOod
            } else {
                ProfitVerificationState::MlEstimate
            };
        }
    }
    sort_and_summarize_profit_report(report, false);
    on_progress(report);
}

/// Appends an anonymized `>= 2.5×` OOD craft discrepancy to `<cache_dir>/ood_craft_disproofs.jsonl`
/// (bounded to 2 MiB) so future model retraining (`v4.3`) can fold real Trade2 disproofs back in.
#[cfg(not(test))]
#[allow(clippy::too_many_arguments)]
fn log_ood_craft_disproof(
    league: &str,
    action: &str,
    probe: &ProfitVerifyProbe,
    ml_probe_ex: f64,
    trade_fair_ex: f64,
    trade_q25_ex: f64,
    trade_q75_ex: f64,
    comp_count: usize,
    total_matches: u64,
    family_sigma: f64,
    iqr_ln: f64,
) {
    if !ml_probe_ex.is_finite()
        || !trade_fair_ex.is_finite()
        || !trade_q25_ex.is_finite()
        || !trade_q75_ex.is_finite()
        || !family_sigma.is_finite()
        || !iqr_ln.is_finite()
    {
        return;
    }
    const MAX_LOG_BYTES: u64 = 2 * 1024 * 1024;
    let dir = poe2_core::config::cache_dir();
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let path = dir.join("ood_craft_disproofs.jsonl");
    if let Ok(meta) = std::fs::metadata(&path)
        && meta.len() >= MAX_LOG_BYTES
    {
        return;
    }
    let ts_epoch = SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let rec = serde_json::json!({
        "ts_epoch": ts_epoch,
        "league": league,
        "action": action,
        "probe_label": probe.probe_label,
        "category": probe.category,
        "base_name": probe.base_name,
        "ilvl": probe.ilvl,
        "forced_mod_lines": probe.forced_mod_lines,
        "ml_probe_ex": ml_probe_ex,
        "trade_fair_ex": trade_fair_ex,
        "trade_q25_ex": trade_q25_ex,
        "trade_q75_ex": trade_q75_ex,
        "comp_count": comp_count,
        "total_matches": total_matches,
        "family_sigma": family_sigma,
        "iqr_ln": iqr_ln,
        "post_clipboard": probe.post_clipboard,
    });
    let Ok(mut line) = serde_json::to_string(&rec) else {
        return;
    };
    line.push('\n');
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = f.write_all(line.as_bytes());
    }
}
