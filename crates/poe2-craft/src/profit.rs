//! Market-profit crafting advisor (`For Profit` mode) powered by the zero-copy offline
//! Wave-7 `v3` (`POE2M3`) pricing model (`crate::price::model_v3`).
//!
//! Unlike `advisor.rs` (which ranks orbs by *build stat gain per Exalt* for the player's
//! own Path of Building 2 character), this module answers a different question:
//!
//! > **"If I click this orb to sell the result, does expected market resale value rise
//! > by more than the currency I spend?"**
//!
//! ```text
//! expected_net_profit_ex = E[v3_price(post_craft_item)] - v3_price(current_item) - orb_cost_ex
//! ```
//!
//! Speed & statistical design:
//! - Parses `V3RawExtract` from clipboard text ONCE, then mutates lightweight clones in memory.
//! - Uses **exact `v3` simulation** for deterministic Essence outcomes (top market-demand essences
//!   across ALL archetypes, not just the player's own build).
//! - Uses **4-stratum market-quality quadrature** per affix side (Jackpot / Strong / Mid / Filler)
//!   with exact PoE 2 `level_floor` + Max-Tier Retention pool weights for random rolls (Augment,
//!   Regal, Exalt, Greater/Perfect tiers, Whittling Chaos, Abyssal Bone 3-choice unveil).
//! - Total runtime is ~`8–14 ms` in release mode on the async background craft thread (0 network
//!   calls, 0 UI freeze).
//! - Applies a noise-aware threshold (`max(15% of item price, 0.40 Ex, 25% of orb cost)`) so tiny
//!   model-noise fluctuations are honestly labeled `Marginal` rather than fake profit, and keeps
//!   negative-EV moves visible so the player sees *why* crafting a low-iLv base loses Exalts.

mod moves_bones;
mod moves_chaos_ops;
mod moves_essence;
mod orchestrator;
mod strata;
#[cfg(test)]
mod tests;
mod v3_mutate;
mod verify;

pub use orchestrator::recommend_profit_moves_with_live_price;
pub use poe2_core::fmt::format_wait_short;
pub use poe2_core::types::{ProfitVerifyProbe, TradeProbeOutcome};
pub use verify::{
    apply_trade_probe_result, has_verifiable_profit_candidates,
    reanchor_profit_report_to_live_price, select_next_verify_probe_index,
    sort_and_summarize_profit_report, verify_profit_report_iterative,
};

use crate::data::{CraftPool, EligibleMod};
use crate::item_state::CraftItemState;
use crate::rules::RulesConfig;
use crate::wallet::WalletState;
use crate::weights::{WeightProvenance, WeightTable};
use poe2_price::economy::EconomySnapshot;
use serde::{Deserialize, Serialize};

/// Overall verdict on whether crafting an item to sell is expected to make or lose Exalts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ProfitCraftVerdict {
    /// Expected resale value gain meaningfully exceeds orb cost + model uncertainty margin.
    Profitable,
    /// Offline model claims `+EV`, but OOD / no-arbitrage guard flagged it — needs live Trade2
    /// verification before trusting as profitable.
    NeedsVerify,
    /// Slightly positive expected profit, but inside pricing-model uncertainty (~15–25% band).
    Marginal,
    /// Every legal single-step craft loses Exalts on average (do not craft to flip).
    NegativeEv,
    /// Item cannot be priced by the offline `v4` model (Unique, Waystone, Relic, or locked).
    #[default]
    Unavailable,
}

/// Live Trade2 verification status for a single market-profit crafting recommendation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ProfitVerificationState {
    /// Offline `POE2M4` model estimate only (not yet verified against live Trade2).
    #[default]
    MlEstimate,
    /// Flagged by OOD / no-arbitrage guard — awaits live Trade2 verification.
    SuspiciousOod,
    /// Currently querying live Trade2 comps for the synthesized post-craft item.
    Verifying,
    /// Confirmed against real live Trade2 listings.
    TradeVerified,
    /// Live Trade2 listings disproved the offline ML profit estimate.
    TradeDisproved,
    /// Live Trade2 returned too few comparable listings to confirm or disprove the estimate.
    TradeInconclusive,
    /// Live Trade2 check was paused or blocked by GGG Trade API rate-limiting.
    RateLimited,
}

/// Single ranked next-step move evaluated strictly by expected resale profit in Exalts.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProfitMoveRecommendation {
    pub action_label: String,
    /// Expected resale value of the item AFTER this craft (calibrated Exalts).
    pub expected_post_price_ex: f64,
    /// Expected resale value change (`expected_post_price_ex - current_price_ex`).
    pub expected_value_gain_ex: f64,
    /// Currency cost of performing this move (live Exalts, honoring wallet valuation mode).
    pub cost_ex: f64,
    pub cost_label: String,
    /// Expected net profit (`expected_value_gain_ex - cost_ex`).
    pub net_profit_ex: f64,
    /// Probability `[0.0..=1.0]` that a single click ends in net profit (`post - now - cost > 0`).
    pub profit_prob: f64,
    /// High-roll upside resale value (`~90th percentile` outcome, Exalts).
    pub upside_price_ex: f64,
    pub verdict: ProfitCraftVerdict,
    pub owned_all: bool,
    pub missing_mats: Vec<String>,
    /// Plain-English explanation of the expected value math and what mod(s) drive it.
    pub summary: String,
    pub risk_note: String,
    pub provenance: WeightProvenance,
    /// Live Trade2 verification state (Layer 2 OOD gate + Layer 3 Trade2 oracle).
    #[serde(default)]
    pub verification: ProfitVerificationState,
    /// Plain-English explanation when Layer 1/2 flagged this move as suspicious OOD / no-arbitrage.
    #[serde(default)]
    pub ood_reason: Option<String>,
    /// Original offline ML post-craft estimate preserved for tooltips & ratio calibration.
    #[serde(default)]
    pub ml_post_price_ex: f64,
    /// Cross-family epistemic spread (`std` in log-Exalt) of the post-craft `POE2M4` ensemble.
    #[serde(default)]
    pub post_family_sigma: f64,
    /// Per-item `POE2M4` CDF interquartile width (`q75_ln - q25_ln`) of the post-craft state.
    #[serde(default)]
    pub post_iqr_ln: f64,
    #[serde(default)]
    pub verified_comp_count: Option<usize>,
    #[serde(default)]
    pub verified_total_matches: Option<u64>,
    #[serde(default)]
    pub verified_trade_url: Option<String>,
    #[serde(default)]
    pub verify_probe: Option<ProfitVerifyProbe>,
}

/// Complete market-profit analysis surfaced in the Craft tab's `For Profit` mode.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProfitCraftReport {
    /// Baseline resale value of the item right now (live Trade2 when known, else offline `v4`).
    pub current_price_ex: f64,
    pub current_q25_ex: f64,
    pub current_q75_ex: f64,
    pub verdict: ProfitCraftVerdict,
    pub verdict_summary: String,
    /// Top 5 legal moves sorted descending by calibrated `net_profit_ex` (including negative-EV
    /// moves so the player sees *why* crafting loses Exalts when no profitable move exists).
    pub moves: Vec<ProfitMoveRecommendation>,
    /// True when `current_price_ex` is anchored to live Trade2 / economy instead of offline ML.
    #[serde(default)]
    pub current_price_live: bool,
    /// Unanchored offline `v4` baseline price (Exalts) for exact live re-anchoring.
    #[serde(default)]
    pub ml_current_price_ex: f64,
    #[serde(default)]
    pub live_divine_ex: f64,
    #[serde(default)]
    pub item_ilvl: u8,
    #[serde(default)]
    pub verification_in_progress: bool,
    #[serde(default)]
    pub probes_completed: u8,
    #[serde(default)]
    pub probes_disproved: u8,
    #[serde(default)]
    pub verification_note: Option<String>,
}

/// Honest build-side worthiness verdict for `For My Build` mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum BuildCraftWorth {
    /// Endgame/strong base or already close to an upgrade — worth crafting for your build.
    WorthCrafting,
    /// Low iLvl or clear downgrade without strong keepers — skip or use spare leveling orbs only.
    CautionLowBase,
    /// Item is uncraftable or has no positive-value moves.
    #[default]
    Skip,
}

/// Summary banner explaining whether an item is actually worth spending orbs on for your build.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BuildCraftAssessment {
    pub worth: BuildCraftWorth,
    pub headline: String,
    pub detail: String,
}

/// Computes `v4`-backed market-profit crafting recommendations for all legal single-step moves.
#[allow(clippy::too_many_arguments)]
pub fn recommend_profit_moves(
    raw_text: &str,
    pool: &CraftPool,
    item: &CraftItemState,
    weights: &WeightTable,
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    rules_cfg: &RulesConfig,
    precomputed_eligible: &[EligibleMod<'_>],
) -> ProfitCraftReport {
    recommend_profit_moves_with_live_price(
        raw_text,
        pool,
        item,
        weights,
        wallet,
        economy,
        rules_cfg,
        precomputed_eligible,
        None,
    )
}

/// Evaluates whether an item is actually worth spending orbs on for the player's own build
/// (combining base iLvl, PoB 2 comparison delta, and existing keeper rolls).
pub fn assess_build_craft_worth(
    item: &CraftItemState,
    base_hint: &poe2_core::types::BaseCraftHint,
    has_moves: bool,
    eval_decision: Option<&str>,
    eval_dps_pct: Option<f64>,
    eval_ehp_pct: Option<f64>,
) -> BuildCraftAssessment {
    if !item.is_craftable() {
        return BuildCraftAssessment {
            worth: BuildCraftWorth::Skip,
            headline: "Not craftable".to_string(),
            detail: item
                .lock_reason()
                .unwrap_or("This item cannot be modified with crafting currency.")
                .to_string(),
        };
    }
    if !has_moves {
        return BuildCraftAssessment {
            worth: BuildCraftWorth::Skip,
            headline: "No beneficial build moves".to_string(),
            detail: "Every legal orb either hurts your existing mods or exceeds your current Crafting Wallet limit."
                .to_string(),
        };
    }

    let ilvl = item.ilvl;
    let is_downgrade = eval_decision.is_some_and(|d| {
        d.eq_ignore_ascii_case("downgrade")
            || d.eq_ignore_ascii_case("bad")
            || d.eq_ignore_ascii_case("unusable")
    });
    let is_upgrade_or_side = eval_decision.is_some_and(|d| {
        d.eq_ignore_ascii_case("upgrade")
            || d.eq_ignore_ascii_case("sidegrade")
            || d.eq_ignore_ascii_case("good")
            || d.eq_ignore_ascii_case("massive")
            || d.eq_ignore_ascii_case("analyze")
    });
    let big_loss =
        eval_dps_pct.is_some_and(|d| d <= -8.0) || eval_ehp_pct.is_some_and(|e| e <= -8.0);
    let has_high_tier_keeper = item
        .explicit_mods
        .iter()
        .any(|m| m.tier_rank.is_some_and(|t| t <= 2) && m.tier_ilvl.unwrap_or(0) >= 55);

    if ilvl > 0
        && ilvl < 60
        && !base_hint.worth_crafting
        && !has_high_tier_keeper
        && !(is_upgrade_or_side && ilvl >= 50)
    {
        let delta_note = match (eval_dps_pct, eval_ehp_pct) {
            (Some(d), _) if d <= -5.0 => format!(" ({d:+.1}% DPS downgrade)"),
            (_, Some(e)) if e <= -5.0 => format!(" ({e:+.1}% EHP downgrade)"),
            _ if is_downgrade => " (downgrade vs equipped)".to_string(),
            _ => String::new(),
        };
        return BuildCraftAssessment {
            worth: BuildCraftWorth::CautionLowBase,
            headline: format!("Low-iLv base (iLv {ilvl}){delta_note}: skip or spare orbs only"),
            detail: "Low-level bases cannot roll endgame tiers and get replaced quickly. Buying a cheap Rare or waiting for a higher-iLv base almost always beats spending orbs here."
                .to_string(),
        };
    }

    if is_downgrade && big_loss && !has_high_tier_keeper && !base_hint.worth_crafting {
        return BuildCraftAssessment {
            worth: BuildCraftWorth::CautionLowBase,
            headline: format!("Large downgrade (iLv {ilvl}): check before spending orbs"),
            detail: "Starts far behind your equipped piece with no standout T1–T2 keepers. Only invest orbs if the base itself is valuable; otherwise save currency for a stronger starter."
                .to_string(),
        };
    }

    if base_hint.worth_crafting
        || ilvl >= 75
        || (is_upgrade_or_side && ilvl >= 50)
        || has_high_tier_keeper
    {
        let headline = if base_hint.worth_crafting {
            format!("Good craft base (iLv {ilvl}) for your build")
        } else if is_upgrade_or_side {
            format!("Close to equipped · iLv {ilvl} craft candidate")
        } else {
            format!("iLv {ilvl} candidate · ranked by build gain per Exalt")
        };
        let detail = "Ranked by expected PoB 2 DPS, EHP, and Max-Hit gain per Exalt spent. Switch to For Profit to check resale value instead.".to_string();
        return BuildCraftAssessment {
            worth: BuildCraftWorth::WorthCrafting,
            headline,
            detail,
        };
    }

    BuildCraftAssessment {
        worth: BuildCraftWorth::WorthCrafting,
        headline: format!("iLv {ilvl} · best build gain per Exalt"),
        detail: "Ranked by expected PoB 2 stat gain per Exalt spent. Switch to For Profit to check resale value minus orb cost."
            .to_string(),
    }
}

/// Evaluates whether a `ProfitCraftReport` clears the wealth-calibrated materiality floor and
/// OOD / verification guards to warrant a `⚒ PROFIT CRAFT` callout on the Summary tab.
///
/// When `allow_offline` is `false`, only `TradeVerified` candidates pass (ensuring `NeedsVerify`
/// candidates never flash unverified numbers on Summary before Layer-3 Trade2 grounding).
pub fn summary_profit_signal_from_report(
    report: &ProfitCraftReport,
    min_profit_ex: f64,
    div_rate: f64,
    allow_offline: bool,
) -> Option<poe2_core::types::SummaryProfitSignal> {
    if !min_profit_ex.is_finite()
        || report.verdict != ProfitCraftVerdict::Profitable
        || report.verification_in_progress
    {
        return None;
    }
    let mv = report.moves.iter().find(|mv| {
        mv.verdict == ProfitCraftVerdict::Profitable
            && mv.net_profit_ex.is_finite()
            && mv.net_profit_ex >= min_profit_ex
            && mv.profit_prob.is_finite()
            && mv.profit_prob >= 0.45
            && mv.ood_reason.is_none()
            && (mv.verification == ProfitVerificationState::TradeVerified
                || (allow_offline && mv.verification == ProfitVerificationState::MlEstimate))
    })?;
    let verified = mv.verification == ProfitVerificationState::TradeVerified;
    let div = if div_rate.is_finite() && div_rate > 1.0 {
        div_rate
    } else {
        100.0
    };
    let net_s = format_signed_ex(mv.net_profit_ex, div);
    let win_pct = (mv.profit_prob * 100.0).round() as i64;
    let summary_line = if verified {
        format!(
            "{net_s} avg ({win_pct}% win) via {} · ✓ Trade2",
            mv.action_label
        )
    } else {
        format!("{net_s} est. ({win_pct}% win) via {}", mv.action_label)
    };
    let detail = format!(
        "Cost {} · Now {} · After {}",
        format_ex_compact(mv.cost_ex, div),
        format_ex_compact(report.current_price_ex, div),
        format_ex_compact(mv.expected_post_price_ex, div),
    );
    Some(poe2_core::types::SummaryProfitSignal {
        best_move_name: mv.action_label.clone(),
        net_profit_ex: mv.net_profit_ex,
        profit_prob: mv.profit_prob,
        verified,
        summary_line,
        detail,
        div_rate: div,
    })
}

pub fn format_ex_compact(ex: f64, div_rate: f64) -> String {
    let abs = ex.abs();
    if div_rate > 1.0 && abs >= div_rate {
        format!("{:.1} Div", ex / div_rate)
    } else if abs >= 100.0 {
        format!("{ex:.0} Ex")
    } else if abs >= 10.0 {
        format!("{ex:.1} Ex")
    } else {
        format!("{ex:.2} Ex")
    }
}

pub fn format_signed_ex(ex: f64, div_rate: f64) -> String {
    let sign = if ex >= 0.0 { "+" } else { "-" };
    format!("{sign}{}", format_ex_compact(ex.abs(), div_rate))
}
