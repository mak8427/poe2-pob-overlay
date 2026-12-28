use crate::price::SellDecision;
use crate::types::{
    ComparisonResult, PriceConfidence, PriceEstimate, PriceSource, SkillDelta, SlotDecision,
    SlotEvaluation, SlotVerdict, StatDeltas, UpgradeTierCode,
};
use crate::ui::tooltip::TooltipManager;
use crate::ui::tooltip_content::{explain_section_header, explain_table_column};
use gtk4::pango::EllipsizeMode;
use gtk4::prelude::*;
use gtk4::{Align, Box as GtkBox, Label, Orientation, PolicyType, ScrolledWindow, SizeGroup, SizeGroupMode};

/// Body area of every deep tab scrolls inside this height so the HUD never
/// reaches the skill bar / mana globe.
pub(crate) const DEEP_TAB_MAX_H: i32 = 380;

pub(crate) fn clean_zero(v: f64, eps: f64) -> f64 {
    if !v.is_finite() || v.abs() < eps {
        0.0
    } else {
        v
    }
}

pub(crate) fn fmt_num(v: f64) -> String {
    let v = clean_zero(v, 0.05);
    if v.abs() >= 1_000_000.0 {
        format!("{:.2}M", v / 1_000_000.0)
    } else if v.abs() >= 10_000.0 {
        format!("{:.1}k", v / 1000.0)
    } else if v.abs() >= 100.0 || (v - v.round()).abs() < 0.05 {
        format!("{:.0}", v)
    } else {
        format!("{:.1}", v)
    }
}

pub(crate) fn fmt_inf(v: f64, is_inf: bool) -> String {
    if is_inf || !v.is_finite() {
        "∞".to_string()
    } else {
        fmt_num(v)
    }
}

pub(crate) fn fmt_pct(v: f64) -> String {
    let v = clean_zero(v, 0.05);
    if v == 0.0 {
        "0.0%".to_string()
    } else {
        format!("{v:+.1}%")
    }
}

pub(crate) fn fmt_signed(delta: f64, decimals: usize, eps: f64, suffix: &str) -> String {
    let v = clean_zero(delta, eps);
    if v == 0.0 {
        return format!("{:.decimals$}{suffix}", 0.0);
    }
    let mag = format!("{:.decimals$}", v.abs());
    if mag.bytes().all(|b| b == b'0' || b == b'.') {
        format!("{mag}{suffix}")
    } else if v > 0.0 {
        format!("+{mag}{suffix}")
    } else {
        format!("-{mag}{suffix}")
    }
}

fn fmt_int_clean(v: f64) -> String {
    let c = clean_zero(v, 0.5);
    let r = c.round();
    if r == 0.0 {
        "0".to_string()
    } else {
        format!("{r:.0}")
    }
}

pub(crate) fn fmt_diff(delta: f64, suffix: &str, pct: Option<f64>) -> String {
    let delta = clean_zero(delta, 0.05);
    let sign = if delta > 0.0 { "+" } else { "" };
    let base = if delta.abs() >= 1_000_000.0 {
        format!("{sign}{:.2}M{suffix}", delta / 1_000_000.0)
    } else if delta.abs() >= 10_000.0 {
        format!("{sign}{:.1}k{suffix}", delta / 1000.0)
    } else if delta.abs() >= 10.0 || (delta - delta.round()).abs() < 0.05 {
        format!("{sign}{:.0}{suffix}", delta)
    } else {
        format!("{sign}{:.1}{suffix}", delta)
    };
    if let Some(p) = pct {
        let p = clean_zero(p, 0.05);
        let psign = if p > 0.0 { "+" } else { "" };
        format!("{base} ({psign}{p:.1}%)")
    } else {
        base
    }
}

pub(crate) fn diff_cls(delta: f64, eps: f64) -> &'static str {
    if delta > eps {
        "diff-pos"
    } else if delta < -eps {
        "diff-neg"
    } else {
        "diff-zero"
    }
}

pub(crate) fn res_cap(v: f64) -> f64 {
    if v > 0.0 { v } else { 75.0 }
}

pub(crate) fn drops_res_cap(old_res: f64, old_max: f64, new_res: f64, new_max: f64) -> bool {
    old_res >= res_cap(old_max) && new_res + 0.05 < old_res && new_res < res_cap(new_max)
}

pub(crate) fn slot_family(slot: &str) -> &str {
    let s = slot.trim();
    if s.eq_ignore_ascii_case("Ring 1")
        || s.eq_ignore_ascii_case("Ring 2")
        || s.eq_ignore_ascii_case("Ring 3")
        || s.eq_ignore_ascii_case("Ring")
    {
        "Ring"
    } else if s.eq_ignore_ascii_case("Weapon 1")
        || s.eq_ignore_ascii_case("Weapon 1 Swap")
        || s.eq_ignore_ascii_case("Weapon 1 Set 3")
    {
        "Weapon 1"
    } else if s.eq_ignore_ascii_case("Weapon 2")
        || s.eq_ignore_ascii_case("Weapon 2 Swap")
        || s.eq_ignore_ascii_case("Weapon 2 Set 3")
    {
        "Weapon 2"
    } else if s.get(..6).is_some_and(|p| p.eq_ignore_ascii_case("charm ")) {
        "Charm"
    } else {
        s
    }
}

pub(crate) fn slots_compatible(slot_a: &str, slot_b: &str) -> bool {
    slot_a.eq_ignore_ascii_case(slot_b)
        || slot_family(slot_a).eq_ignore_ascii_case(slot_family(slot_b))
}

pub(crate) fn pct_delta(old_v: f64, new_v: f64) -> f64 {
    if old_v > 0.0 {
        ((new_v - old_v) / old_v) * 100.0
    } else if new_v > 0.0 {
        100.0
    } else {
        0.0
    }
}

pub(crate) fn item_display_name(res: &ComparisonResult) -> String {
    let mut title = if !res.item_header.name.is_empty() {
        res.item_header.name.clone()
    } else {
        res.item_meta.item_name.clone()
    };
    if !res.item_header.base.is_empty() && res.item_header.base != title {
        title = format!("{title} · {}", res.item_header.base);
    }
    title
}

/// PoE 2 Trade tooltip header lines: `(item name, Some(base type))` for named Rare / Unique
/// items (two-line stacked plate), or `(name, None)` when the base is empty, identical, or
/// already part of the name (Magic / Currency / Normal → single centered line).
pub(crate) fn item_title_lines(res: &ComparisonResult) -> (String, Option<String>) {
    let name = if !res.item_header.name.trim().is_empty() {
        res.item_header.name.trim().to_string()
    } else {
        res.item_meta.item_name.trim().to_string()
    };
    let base = res.item_header.base.trim();
    if base.is_empty() || name.to_lowercase().contains(&base.to_lowercase()) {
        return (name, None);
    }
    if name.is_empty() {
        return (base.to_string(), None);
    }
    (name, Some(base.to_string()))
}

/// Format an Exalt-denominated market value cleanly (e.g. `18 Ex`, `3.5 Ex`, `0.25 Ex`, `2.4 Div`, `120 Div`).
/// Switches to Divines when `divine_ex_rate > 0` and `ex >= divine_ex_rate`.
pub(crate) fn format_price_ex(ex: f64, divine_ex_rate: f64) -> String {
    if !ex.is_finite() || ex <= 0.0 {
        return "0 Ex".to_string();
    }
    if divine_ex_rate.is_finite() && divine_ex_rate > 0.0 && ex >= divine_ex_rate {
        let divs = ex / divine_ex_rate;
        return if divs >= 100.0 || (divs - divs.round()).abs() < 0.05 {
            format!("{:.0} Div", divs.round())
        } else {
            format!("{divs:.1} Div")
        };
    }
    if ex < 0.01 {
        "<0.01 Ex".to_string()
    } else if ex < 1.0 {
        if (ex * 10.0 - (ex * 10.0).round()).abs() < 0.05 {
            format!("{ex:.1} Ex")
        } else {
            format!("{ex:.2} Ex")
        }
    } else if ex < 10.0 {
        if (ex - ex.round()).abs() < 0.05 {
            format!("{:.0} Ex", ex.round())
        } else {
            format!("{ex:.1} Ex")
        }
    } else if ex >= 10_000.0 {
        format!("{:.1}k Ex", ex / 1000.0)
    } else {
        format!("{:.0} Ex", ex.round())
    }
}

/// Secondary currency conversion string paired with `format_price_ex`
/// (e.g. `0.06 Div` when primary is Exalts, or `715 Ex` when primary is Divines).
pub(crate) fn format_price_alt(ex: f64, divine_ex_rate: f64) -> String {
    if !ex.is_finite() || ex <= 0.0 || !divine_ex_rate.is_finite() || divine_ex_rate <= 0.0 {
        return String::new();
    }
    if ex >= divine_ex_rate {
        if ex >= 10_000.0 {
            format!("{:.1}k Ex", ex / 1000.0)
        } else {
            format!("{:.0} Ex", ex.round())
        }
    } else {
        let divs = ex / divine_ex_rate;
        if divs >= 0.01 {
            format!("{divs:.2} Div")
        } else {
            "<0.01 Div".to_string()
        }
    }
}

/// Returns true when quick-sell (Q25) and patient (Q75) prices differ meaningfully enough
/// to display a range alongside the fair value.
pub(crate) fn has_price_spread(
    quick_ex: f64,
    fair_ex: f64,
    patient_ex: f64,
    divine_ex_rate: f64,
) -> bool {
    if !quick_ex.is_finite()
        || !fair_ex.is_finite()
        || !patient_ex.is_finite()
        || quick_ex <= 0.0
        || patient_ex <= quick_ex
    {
        return false;
    }
    let rel_spread = (patient_ex - quick_ex) / fair_ex.max(1.0);
    rel_spread >= 0.15
        && format_price_ex(quick_ex, divine_ex_rate) != format_price_ex(patient_ex, divine_ex_rate)
}

/// Format a compact Q25–Q75 price range (e.g. `12–28 Ex`, `1.8–3.2 Div`, or `240 Ex–1.2 Div`).
pub(crate) fn format_price_range(quick_ex: f64, patient_ex: f64, divine_ex_rate: f64) -> String {
    let lo = format_price_ex(quick_ex, divine_ex_rate);
    let hi = format_price_ex(patient_ex, divine_ex_rate);
    if lo == hi {
        return lo;
    }
    if let (Some(lo_num), Some(_)) = (lo.strip_suffix(" Ex"), hi.strip_suffix(" Ex")) {
        format!("{lo_num}–{hi}")
    } else if let (Some(lo_num), Some(_)) = (lo.strip_suffix(" Div"), hi.strip_suffix(" Div")) {
        format!("{lo_num}–{hi}")
    } else {
        format!("{lo}–{hi}")
    }
}

/// UI-only visual verdict class (extends wire [`SlotDecision`] with antique-gold `Massive`
/// styling for `U4` and locked future upgrades without polluting wire JSON).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum VisualDecision {
    Massive,
    Good,
    Analyze,
    Bad,
    Unusable,
}

impl VisualDecision {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Massive => "massive",
            Self::Good => "good",
            Self::Analyze => "analyze",
            Self::Bad => "bad",
            Self::Unusable => "unusable",
        }
    }

    pub(crate) const fn from_slot(d: SlotDecision) -> Self {
        match d {
            SlotDecision::Good => Self::Good,
            SlotDecision::Analyze | SlotDecision::Unspecified => Self::Analyze,
            SlotDecision::Bad => Self::Bad,
            SlotDecision::Unusable => Self::Unusable,
        }
    }
}

/// True when an equippable item is bad/unusable for the user's build yet valuable (`>= 30 Ex`),
/// triggering the prominent `💰 SELL!` callout so it isn't accidentally vendored.
#[cfg(test)]
pub(crate) fn is_sell_callout(
    price_only: bool,
    decision: Option<SlotDecision>,
    p: &PriceEstimate,
) -> bool {
    is_sell_callout_threshold(price_only, decision, p, 30.0)
}

/// True when this price estimate comes from the `<1 ms` embedded offline pricing model
/// (either while live Trade2 comps are still loading or as an offline fallback).
pub(crate) fn is_offline_estimate(p: &PriceEstimate) -> bool {
    p.ok && p.source == PriceSource::OfflineModel
}

/// True when the live GGG Trade2 query was rate-limited (HTTP 429 or local burst guard),
/// even if an offline fallback estimate is attached.
pub(crate) fn is_rate_limited_price(p: &PriceEstimate) -> bool {
    !p.loading
        && p.error.as_deref().is_some_and(|e| {
            let low = e.to_ascii_lowercase();
            low.contains("rate-limit") || low.contains("rate limit") || low.contains("429")
        })
}

/// 4-tier price certainty & sellability scale shown as a crisp colored triangle inside the
/// header Price Pill:
/// - **Green (`High`)**: solid, liquid consensus (or stable league index).
/// - **Yellow (`Moderate`)**: normal tradeable item with moderate spread, thin supply, offline
///   estimate, or slightly slower turnover.
/// - **Orange (`Weak`)**: stalled/dominated asking floor needing a fast-clear undercut, very
///   wide 3×+ spread, heavy price-fixer noise, mostly AFK sellers, or low confidence.
/// - **Red (`Dead`)**: almost unsellable (implied clearing value drops below PoE 2 trade friction
///   with tiny 24h sell odds) or barren market (0–2 live offers / no match).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PriceCertainty {
    /// Green (`✓`): solid live consensus or standardized league index.
    High,
    /// Yellow (`~`): real tradeable item with moderate uncertainty (thin supply, mild spread, offline est, or slower niche turnover).
    Moderate,
    /// Orange (`!`): stalled/dominated asking floor (needs fast-clear undercut), 3×+ spread, heavy fixer bait, or low confidence.
    Weak,
    /// Red (`✕`): almost unsellable floor (below trade friction) or barren market (0–2 live offers / no match).
    Dead,
}

/// Liquidity / depth classification of the market behind a price quote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MarketLiquidity {
    /// Standardized league index (poe.ninja / poe2scout — currencies, fragments, uniques).
    LeagueIndex,
    /// 12+ unique sellers (or 8+ sellers with 40+ total listings).
    Deep,
    /// 5–11 unique sellers.
    Active,
    /// 3–4 unique sellers.
    Thin,
    /// 0–2 unique sellers — barren market, very hard to price reliably.
    Barren,
    /// Local offline pricing model (no live Trade2 comps confirmed).
    OfflineOnly,
}

/// Structured certainty report powering both the compact Price Pill (`~` + Green/Yellow/Red
/// triangle) and its detailed hover tooltip.
#[derive(Debug, Clone)]
pub(crate) struct PriceCertaintyReport {
    pub level: PriceCertainty,
    pub liquidity: MarketLiquidity,
    /// `patient_ex / quick_sell_ex` when both quartiles are valid positive prices.
    pub iqr_ratio: Option<f64>,
    /// Share of comparable sellers using Instant Buyout (`0.0..=1.0`), when `comp_count > 0`.
    pub instant_share: Option<f64>,
    /// Mean similarity % of accepted live comparables (when `comps` are populated).
    pub avg_similarity_pct: Option<u8>,
    /// Median listing age in hours across accepted live comparables (when available).
    pub median_age_hours: Option<f64>,
    /// Share of accepted live comparables that are AFK in-person sellers (`0.0..=1.0`).
    pub afk_share: Option<f64>,
    /// True when the compact pill should prefix `~` to signal estimation or meaningful spread.
    pub needs_tilde: bool,
    /// Short human badge for the Price Pill tooltip header.
    pub badge_label: &'static str,
}

/// Classifies pricing certainty (Green / Yellow / Red), market depth (Barren / Thin / Active /
/// Deep / League Index / Offline), IQR spread tightness, comp match quality, listing freshness,
/// and whether `~` is needed on the pill.
pub(crate) fn classify_price_certainty(p: &PriceEstimate) -> PriceCertaintyReport {
    let iqr_ratio = if p.quick_sell_ex.is_finite()
        && p.quick_sell_ex > 0.0
        && p.patient_ex.is_finite()
        && p.patient_ex >= p.quick_sell_ex
    {
        Some(p.patient_ex / p.quick_sell_ex)
    } else {
        None
    };

    if is_rate_limited_price(p) {
        return PriceCertaintyReport {
            level: PriceCertainty::Weak,
            liquidity: MarketLiquidity::OfflineOnly,
            iqr_ratio,
            instant_share: None,
            avg_similarity_pct: None,
            median_age_hours: None,
            afk_share: None,
            needs_tilde: true,
            badge_label: "Rate Limited",
        };
    }

    if !p.ok {
        return PriceCertaintyReport {
            level: PriceCertainty::Dead,
            liquidity: MarketLiquidity::Barren,
            iqr_ratio: None,
            instant_share: None,
            avg_similarity_pct: None,
            median_age_hours: None,
            afk_share: None,
            needs_tilde: false,
            badge_label: "No Live Match",
        };
    }

    let offline = is_offline_estimate(p);
    let trend_abs = p
        .trend_7d_pct
        .filter(|v| v.is_finite())
        .map(f64::abs)
        .unwrap_or(0.0);

    if offline {
        let huge_spread = iqr_ratio.is_some_and(|r| r >= 3.0);
        let low_conf = p.confidence == PriceConfidence::Low
            || (p.confidence_pct > 0 && p.confidence_pct < 45);
        let (level, badge_label) = if huge_spread || low_conf {
            (PriceCertainty::Weak, "Uncertain · Offline")
        } else {
            (PriceCertainty::Moderate, "Offline Estimate")
        };
        return PriceCertaintyReport {
            level,
            liquidity: MarketLiquidity::OfflineOnly,
            iqr_ratio,
            instant_share: None,
            avg_similarity_pct: None,
            median_age_hours: None,
            afk_share: None,
            needs_tilde: true,
            badge_label,
        };
    }

    // Direct standardized league economy quote (currency, fragments, gems, uniques)
    if p.comp_count == 0 {
        if trend_abs >= 25.0 {
            return PriceCertaintyReport {
                level: PriceCertainty::Moderate,
                liquidity: MarketLiquidity::LeagueIndex,
                iqr_ratio,
                instant_share: None,
                avg_similarity_pct: None,
                median_age_hours: None,
                afk_share: None,
                needs_tilde: true,
                badge_label: "Volatile Market",
            };
        }
        if p.confidence == PriceConfidence::Low || (p.confidence_pct > 0 && p.confidence_pct < 50) {
            return PriceCertaintyReport {
                level: PriceCertainty::Weak,
                liquidity: MarketLiquidity::LeagueIndex,
                iqr_ratio,
                instant_share: None,
                avg_similarity_pct: None,
                median_age_hours: None,
                afk_share: None,
                needs_tilde: true,
                badge_label: "Low Index Certainty",
            };
        }
        if p.confidence == PriceConfidence::Medium
            || (p.confidence_pct > 0 && p.confidence_pct < 70)
        {
            return PriceCertaintyReport {
                level: PriceCertainty::Moderate,
                liquidity: MarketLiquidity::LeagueIndex,
                iqr_ratio,
                instant_share: None,
                avg_similarity_pct: None,
                median_age_hours: None,
                afk_share: None,
                needs_tilde: true,
                badge_label: "Thin Index",
            };
        }
        return PriceCertaintyReport {
            level: PriceCertainty::High,
            liquidity: MarketLiquidity::LeagueIndex,
            iqr_ratio,
            instant_share: None,
            avg_similarity_pct: None,
            median_age_hours: None,
            afk_share: None,
            needs_tilde: false,
            badge_label: "League Index",
        };
    }

    // Live Trade2 comparable market signals
    let instant_share = Some((p.instant_count as f64 / p.comp_count as f64).clamp(0.0, 1.0));
    let total_seen = p.comp_count + p.filtered_outliers;
    let outlier_share = if total_seen > 0 {
        p.filtered_outliers as f64 / total_seen as f64
    } else {
        0.0
    };
    let liquidity = if p.comp_count <= 2 {
        MarketLiquidity::Barren
    } else if p.comp_count <= 4 {
        MarketLiquidity::Thin
    } else if p.comp_count >= 12 || (p.comp_count >= 8 && p.total_matches >= 40) {
        MarketLiquidity::Deep
    } else {
        MarketLiquidity::Active
    };

    // Inspect accepted comparables for match quality, staleness, and AFK ghost listings
    let accepted: Vec<&crate::types::ComparableListing> = p
        .comps
        .iter()
        .filter(|c| c.rejected_reason.is_none())
        .collect();
    let avg_similarity_pct = if accepted.is_empty() {
        None
    } else {
        let sum: u64 = accepted.iter().map(|c| c.similarity_pct as u64).sum();
        Some(((sum as f64 / accepted.len() as f64).round() as u64).min(100) as u8)
    };
    let median_age_hours = {
        let mut ages: Vec<f64> = accepted
            .iter()
            .filter(|c| c.age_hours.is_finite() && c.age_hours >= 0.0)
            .map(|c| c.age_hours)
            .collect();
        if ages.is_empty() {
            None
        } else {
            ages.sort_by(f64::total_cmp);
            let mid = ages.len() / 2;
            let med = if ages.len() % 2 == 1 {
                ages[mid]
            } else {
                0.5 * (ages[mid - 1] + ages[mid])
            };
            Some(med)
        }
    };
    let afk_share = if accepted.is_empty() {
        None
    } else {
        let afk_cnt = accepted.iter().filter(|c| !c.is_instant && c.is_afk).count();
        Some((afk_cnt as f64 / accepted.len() as f64).clamp(0.0, 1.0))
    };

    let has_relaxation = p.relaxation_note.as_deref().is_some_and(|s| {
        let t = s.trim();
        !t.is_empty() && !t.starts_with("Auto-tightened")
    });
    let is_meta_sleeper = p.ange_safety.as_ref().is_some_and(|a| a.is_meta_sleeper);
    let heavy_fixers = p.filtered_outliers >= 3 && outlier_share >= 0.35;
    let sell = p.sellability.as_ref();

    // 4-tier cascade:
    //   Dead (Red)      -> almost unsellable (below trade friction) or barren (0–2 live offers)
    //   Weak (Orange)   -> stalled/dominated asking floor needing a steal undercut, 3x+ IQR,
    //                      heavy fixer bait, mostly AFK sellers, or low confidence
    //   Moderate (Yel)  -> normal bought/tradeable gear with moderate spread, thin supply,
    //                      widened search, slower niche turnover, volatility, or Meta Sleeper
    //   High (Green)    -> solid, liquid consensus
    let (level, badge_label) = if sell.is_some_and(|s| s.below_trade_friction) {
        (PriceCertainty::Dead, "Almost Unsellable")
    } else if liquidity == MarketLiquidity::Barren {
        (PriceCertainty::Dead, "Barren Market")
    } else if sell.is_some_and(|s| s.sell_prob_24h < 0.08 && s.dominating_share >= 0.45) {
        (PriceCertainty::Weak, "Stalled · Dominated")
    } else if sell.is_some_and(|s| s.sell_prob_24h < 0.20) {
        (PriceCertainty::Weak, "Stalled Asking")
    } else if heavy_fixers {
        (PriceCertainty::Weak, "Heavy Fixer Bait")
    } else if iqr_ratio.is_some_and(|r| r >= 3.0) {
        (PriceCertainty::Weak, "Very Wide Spread")
    } else if afk_share.is_some_and(|s| s >= 0.50) {
        (PriceCertainty::Weak, "Mostly AFK")
    } else if p.confidence == PriceConfidence::Low
        || (p.confidence_pct > 0 && p.confidence_pct < 45)
    {
        (PriceCertainty::Weak, "Low Certainty")
    } else if liquidity == MarketLiquidity::Thin {
        (PriceCertainty::Moderate, "Thin Market")
    } else if is_meta_sleeper {
        (PriceCertainty::Moderate, "Meta Sleeper")
    } else if has_relaxation {
        (PriceCertainty::Moderate, "Widened Search")
    } else if iqr_ratio.is_some_and(|r| r >= 1.85) {
        (PriceCertainty::Moderate, "Wide Spread")
    } else if avg_similarity_pct.is_some_and(|s| s < 60) {
        (PriceCertainty::Moderate, "Loose Comps")
    } else if sell.is_some_and(|s| s.sell_prob_24h < 0.45)
        || (sell.is_none() && median_age_hours.is_some_and(|h| h >= 72.0))
    {
        (PriceCertainty::Moderate, "Slow Market")
    } else if instant_share.is_some_and(|s| s < 0.25) && p.comp_count >= 3 {
        (PriceCertainty::Moderate, "Few Instant Buyouts")
    } else if p.filtered_outliers >= 3 {
        (PriceCertainty::Moderate, "Fixer Bait Filtered")
    } else if trend_abs >= 25.0 {
        (PriceCertainty::Moderate, "Volatile Market")
    } else if p.confidence == PriceConfidence::Medium
        || (p.confidence_pct > 0 && p.confidence_pct < 70)
    {
        (PriceCertainty::Moderate, "Moderate Certainty")
    } else {
        (PriceCertainty::High, "Solid Market")
    };

    // Prefix `~` only when uncertain or when the IQR range is noticeably wide (>= 1.35x).
    let needs_tilde = level != PriceCertainty::High || iqr_ratio.is_some_and(|r| r >= 1.35);

    PriceCertaintyReport {
        level,
        liquidity,
        iqr_ratio,
        instant_share,
        avg_similarity_pct,
        median_age_hours,
        afk_share,
        needs_tilde,
        badge_label,
    }
}

/// Formats the compact header price pill label across all progressive pricing states:
/// - Loading with an existing estimate: `~1.4 Div…`
/// - Loading with no prior: `Pricing…`
/// - Solid high-certainty live / index quote: `1.4 Ex` (or `SELL! 2.4 Div`)
/// - Uncertain / offline / wider-spread quote: `~1.4 Ex` (or `SELL! ~2.4 Div`)
/// - Unpriced miss: `Price ?`
///
/// The inline `(min–max)` range is intentionally omitted here; the colored certainty triangle
/// conveys reliability at a glance and hovering shows the full IQR band and market health.
pub(crate) fn format_price_pill_text(p: &PriceEstimate, is_sell: bool) -> String {
    if p.loading {
        if p.ok && p.fair_ex.is_finite() && p.fair_ex > 0.0 {
            let fair = format_price_ex(p.fair_ex, p.divine_ex_rate);
            format!("~{fair}…")
        } else {
            "Pricing…".to_string()
        }
    } else if is_rate_limited_price(p) {
        "Rate Ltd".to_string()
    } else if p.ok {
        let fair = format_price_ex(p.fair_ex, p.divine_ex_rate);
        let cert = classify_price_certainty(p);
        let tilde = if cert.needs_tilde { "~" } else { "" };
        if is_sell {
            format!("SELL! {tilde}{fair}")
        } else if let Some(stack) = p.stack_size
            && stack > 1
        {
            let total = format_price_ex(p.fair_ex * stack as f64, p.divine_ex_rate);
            format!("{tilde}{fair} · {stack}× ≈ {total}")
        } else {
            format!("{tilde}{fair}")
        }
    } else {
        "Price ?".to_string()
    }
}

/// True when an equippable item is bad/unusable for the user's build yet valuable
/// (`>= threshold_ex`), triggering the prominent `💰 SELL!` callout.
///
/// For offline-only model estimates (`source == "offline-model"`), requires the conservative
/// Q25 lower bound (`quick_sell_ex`) to clear `threshold_ex` so noisy borderline guesses do not
/// flash false `SELL!` alerts while genuinely high-value drops still warn the player.
pub(crate) fn is_sell_callout_threshold(
    price_only: bool,
    decision: Option<SlotDecision>,
    p: &PriceEstimate,
    threshold_ex: f64,
) -> bool {
    let thresh = if threshold_ex.is_finite() && threshold_ex > 0.0 {
        threshold_ex
    } else {
        30.0
    };
    if is_rate_limited_price(p) {
        return false;
    }
    if p.comp_count > 0 && p.comp_count < 3 {
        return false;
    }
    if p.sellability
        .as_ref()
        .is_some_and(|s| s.below_trade_friction)
    {
        return false;
    }
    let effective_ex = if is_offline_estimate(p) {
        p.quick_sell_ex
    } else if let Some(s) = p.sellability.as_ref().filter(|s| s.sell_prob_24h < 0.25) {
        // Stalled asking pools must clear the SELL! threshold at their realistic clearing price.
        s.clear_price_ex.min(p.fair_ex)
    } else {
        p.fair_ex
    };
    !price_only
        && matches!(decision, Some(SlotDecision::Bad | SlotDecision::Unusable))
        && p.ok
        && !p.loading
        && effective_ex.is_finite()
        && effective_ex >= thresh
}

/// Concise UI hint explaining the active dynamic `SELL!` threshold
/// (e.g. `"Gear ~12 Div · Balanced ≥115 Ex"` or `"Manual ≥50 Ex"`).
pub(crate) fn format_sell_threshold_hint(sd: &SellDecision, divine_ex_rate: f64) -> String {
    let thresh_str = format_price_ex(sd.threshold_ex, divine_ex_rate);
    if sd.wealth_ex.is_finite() && sd.wealth_ex > 0.0 {
        let gear_str = format_price_ex(sd.wealth_ex, divine_ex_rate);
        format!("Gear ~{gear_str} · {} ≥{thresh_str}", sd.strictness_label)
    } else {
        format!("{} ≥{thresh_str}", sd.strictness_label)
    }
}

pub(crate) fn format_age_hours(age_hours: f64) -> String {
    if !age_hours.is_finite() || age_hours < 0.0 {
        return String::new();
    }
    if age_hours < 1.0 {
        let mins = (age_hours * 60.0).round().max(1.0) as u64;
        format!("{mins}m")
    } else if age_hours < 48.0 {
        format!("{}h", age_hours.round().max(1.0) as u64)
    } else {
        format!("{}d", (age_hours / 24.0).round().max(1.0) as u64)
    }
}

/// Human-friendly expected sell-wait duration (`<1h`, `~6h`, `~5d`, `30d+`).
pub(crate) fn format_wait_hours(hours: f64) -> String {
    if !hours.is_finite() || hours <= 0.0 {
        return String::new();
    }
    if hours < 1.0 {
        "<1h".to_string()
    } else if hours < 48.0 {
        format!("~{}h", hours.round().max(1.0) as u64)
    } else if hours <= 720.0 {
        format!("~{}d", (hours / 24.0).round().max(1.0) as u64)
    } else {
        "30d+".to_string()
    }
}

pub(crate) fn decision_of(eval: &SlotEvaluation) -> SlotDecision {
    match eval.decision {
        SlotDecision::Good => SlotDecision::Good,
        SlotDecision::Analyze => SlotDecision::Analyze,
        SlotDecision::Bad => SlotDecision::Bad,
        SlotDecision::Unusable => SlotDecision::Unusable,
        SlotDecision::Unspecified => match eval.verdict {
            SlotVerdict::Upgrade => SlotDecision::Good,
            SlotVerdict::Downgrade | SlotVerdict::MixedDown => SlotDecision::Bad,
            _ => SlotDecision::Analyze,
        },
    }
}

/// True when the item is a locked future upgrade (`🔒`, e.g. higher required level) that should be
/// stashed for later rather than vendored or flagged `SELL!`.
pub(crate) fn is_locked_future_upgrade(eval: &SlotEvaluation) -> bool {
    eval.tier_report
        .as_ref()
        .is_some_and(|t| t.label.starts_with('🔒'))
}

/// Canonical UI decision derived from `tier_report` when present (single source of truth across
/// verdict band colors, `Equip` highlight, and `SELL!` eligibility), falling back to
/// `decision_of(eval)` when `tier_report` is absent (e.g. `[VS]` diff mode).
pub(crate) fn canonical_decision(eval: &SlotEvaluation) -> VisualDecision {
    if let Some(tr) = &eval.tier_report {
        if tr.label.starts_with('🔒') {
            return VisualDecision::Massive;
        }
        let d = tr.tier_code.to_decision();
        if d.is_specified() {
            return VisualDecision::from_slot(d);
        }
    }
    VisualDecision::from_slot(decision_of(eval))
}

/// Visual CSS decision class suffix for the verdict band (`U4` and locked future upgrades `🔒`
/// get antique-gold `massive`; all other tiers follow `canonical_decision`).
pub(crate) fn visual_decision(eval: &SlotEvaluation) -> VisualDecision {
    if let Some(tr) = &eval.tier_report
        && (tr.label.starts_with('🔒') || tr.tier_code == UpgradeTierCode::U4)
    {
        return VisualDecision::Massive;
    }
    canonical_decision(eval)
}

/// Decision passed into `SELL!` callout checks: always derived from the item's own `raw_eval`
/// (never from a `[VS]` diff), and suppressed (`None`) on locked future upgrades (`🔒`).
pub(crate) fn sell_decision_of(raw_eval: &SlotEvaluation) -> Option<SlotDecision> {
    if is_locked_future_upgrade(raw_eval) {
        return None;
    }
    if let Some(tr) = &raw_eval.tier_report {
        let d = tr.tier_code.to_decision();
        if d.is_specified() {
            return Some(d);
        }
    }
    Some(decision_of(raw_eval))
}

/// The few stat changes (beyond the 4 KPIs) that matter for a loot decision,
/// ordered by how much a PoE 2 player cares: blockers > move speed > life > resists > ...
pub(crate) fn key_changes(d: &StatDeltas) -> Vec<(String, String, &'static str)> {
    let tone = |dv: f64| if dv > 0.0 { "pos" } else { "neg" };
    let mut v: Vec<(i32, String, String, &'static str)> = Vec::new();

    for (lbl, ov, nv, dv, ele, old_max, new_max) in [
        ("Fire Res", d.old_fire_res, d.new_fire_res, d.fire_res, true, d.fire_res_max_old, d.fire_res_max_new),
        ("Cold Res", d.old_cold_res, d.new_cold_res, d.cold_res, true, d.cold_res_max_old, d.cold_res_max_new),
        ("Light Res", d.old_light_res, d.new_light_res, d.light_res, true, d.light_res_max_old, d.light_res_max_new),
        ("Chaos Res", d.old_chaos_res, d.new_chaos_res, d.chaos_res, false, d.chaos_res_max_old, d.chaos_res_max_new),
    ] {
        let dv = clean_zero(dv, 0.5);
        if dv != 0.0 {
            let drops = ele && drops_res_cap(ov, old_max, nv, new_max);
            let old_cap = res_cap(old_max);
            let prio = if drops {
                100
            } else if ele && ov < old_cap && dv > 0.0 {
                80
            } else {
                60
            };
            v.push((
                prio,
                lbl.into(),
                format!("{}% → {}%", fmt_int_clean(ov), fmt_int_clean(nv)),
                if drops { "warn" } else { tone(dv) },
            ));
        }
    }
    let spirit_break = d.old_spirit_unreserved >= 0.0 && d.new_spirit_unreserved < 0.0;
    if d.spirit.is_finite() && (d.spirit.abs() >= 1.0 || spirit_break) {
        v.push((
            if spirit_break { 99 } else { 82 },
            "Spirit".into(),
            fmt_diff(d.spirit, "", None),
            if spirit_break { "warn" } else { tone(d.spirit) },
        ));
    }
    if d.move_speed_pct.is_finite() && d.move_speed_pct.abs() >= 0.5 {
        v.push((90, "Move Speed".into(), fmt_diff(d.move_speed_pct, "%", None), tone(d.move_speed_pct)));
    }
    if d.life.is_finite() && d.life.abs() >= 1.0 {
        v.push((85, "Life".into(), fmt_diff(d.life, "", None), tone(d.life)));
    }
    if d.es.is_finite() && d.es.abs() >= 1.0 {
        v.push((84, "Energy Shield".into(), fmt_diff(d.es, "", None), tone(d.es)));
    }
    let hit_d = clean_zero(d.new_hit_chance - d.old_hit_chance, 0.5);
    if hit_d != 0.0 {
        v.push((
            72,
            "Hit Chance".into(),
            format!(
                "{}% → {}%",
                fmt_int_clean(d.old_hit_chance),
                fmt_int_clean(d.new_hit_chance)
            ),
            if hit_d < -0.5 {
                "neg"
            } else if d.new_hit_chance < 80.0 && hit_d <= 0.0 {
                "warn"
            } else {
                tone(hit_d)
            },
        ));
    }
    let spd_d = d.new_speed - d.old_speed;
    if spd_d.is_finite() && spd_d.abs() >= 0.02 {
        v.push((70, "Atk/Cast Rate".into(), fmt_signed(spd_d, 2, 0.005, "/s"), tone(spd_d)));
    }
    if d.block.is_finite() && d.block.abs() >= 0.5 {
        v.push((66, "Block".into(), fmt_diff(d.block, "%", None), tone(d.block)));
    }
    if d.armour.is_finite() && d.armour.abs() >= 1.0 {
        v.push((62, "Armour".into(), fmt_diff(d.armour, "", None), tone(d.armour)));
    }
    if d.evasion.is_finite() && d.evasion.abs() >= 1.0 {
        v.push((61, "Evasion".into(), fmt_diff(d.evasion, "", None), tone(d.evasion)));
    }
    let crit_d = d.new_crit - d.old_crit;
    if crit_d.is_finite() && crit_d.abs() >= 0.2 {
        v.push((52, "Crit Chance".into(), fmt_signed(crit_d, 1, 0.05, "%"), tone(crit_d)));
    }
    let cm_d = d.new_crit_multi - d.old_crit_multi;
    if cm_d.is_finite() && cm_d.abs() >= 1.0 {
        v.push((48, "Crit Damage".into(), fmt_signed(cm_d, 0, 0.5, "%"), tone(cm_d)));
    }
    for (lbl, nv, dv, breq) in [
        ("Strength", d.new_str, d.str_delta, d.build_req_str),
        ("Dexterity", d.new_dex, d.dex_delta, d.build_req_dex),
        ("Intelligence", d.new_int, d.int_delta, d.build_req_int),
    ] {
        let breaks = breq.is_finite() && nv.is_finite() && breq > 0.0 && nv < breq;
        if breaks {
            v.push((
                98,
                lbl.into(),
                format!("{} / {}", fmt_int_clean(nv), fmt_int_clean(breq)),
                "warn",
            ));
        } else if dv.is_finite() && dv.abs() >= 1.0 {
            v.push((30, lbl.into(), fmt_diff(dv, "", None), tone(dv)));
        }
    }
    let lr_d = d.new_life_regen - d.old_life_regen;
    if lr_d.is_finite() && lr_d.abs() >= 1.0 {
        v.push((36, "Life Regen".into(), fmt_signed(lr_d, 1, 0.05, "/s"), tone(lr_d)));
    }
    if d.light_radius_pct.is_finite() && d.light_radius_pct.abs() >= 0.5 {
        v.push((26, "Light Radius".into(), fmt_diff(d.light_radius_pct, "%", None), tone(d.light_radius_pct)));
    }
    let rar_d = d.new_rarity_pct - d.old_rarity_pct;
    if rar_d.is_finite() && rar_d.abs() >= 1.0 {
        v.push((26, "Item Rarity".into(), fmt_diff(rar_d, "%", None), tone(rar_d)));
    }
    if d.mana.is_finite() && d.mana.abs() >= 5.0 {
        v.push((20, "Mana".into(), fmt_diff(d.mana, "", None), tone(d.mana)));
    }

    v.sort_by_key(|a| std::cmp::Reverse(a.0));
    v.into_iter().map(|(_, n, val, t)| (n, val, t)).collect()
}

/// Pure-Rust synthetic diff comparing Item B directly against pinned Baseline A (`B − A`),
/// with zero extra Lua calls. `old_*` comes from `eval_a.deltas.new_*` and `new_*` from `eval_b.deltas.new_*`.
pub(crate) fn diff_eval_vs_baseline(
    eval_b: &SlotEvaluation,
    eval_a: &SlotEvaluation,
    a_name: &str,
) -> SlotEvaluation {
    let a = &eval_a.deltas;
    let b = &eval_b.deltas;

    let dps_delta = b.new_dps - a.new_dps;
    let dps_pct = pct_delta(a.new_dps, b.new_dps);

    let skills: Vec<SkillDelta> = eval_b
        .skills
        .iter()
        .map(|sb| {
            let matching_a = eval_a
                .skills
                .iter()
                .find(|sa| sa.index == sb.index && sa.name == sb.name)
                .or_else(|| eval_a.skills.iter().find(|sa| sa.name == sb.name))
                .or_else(|| eval_a.skills.iter().find(|sa| sa.index == sb.index));
            if let Some(sa) = matching_a {
                SkillDelta {
                    index: sb.index,
                    name: sb.name.clone(),
                    is_main: sb.is_main,
                    include_in_full_dps: sb.include_in_full_dps,
                    in_rotation: sb.in_rotation,
                    base_dps: sa.new_dps,
                    new_dps: sb.new_dps,
                    dps_delta: sb.new_dps - sa.new_dps,
                    dps_pct: pct_delta(sa.new_dps, sb.new_dps),
                    base_avg_hit: sa.new_avg_hit,
                    new_avg_hit: sb.new_avg_hit,
                    base_ignite_dps: sa.new_ignite_dps,
                    new_ignite_dps: sb.new_ignite_dps,
                    base_bleed_dps: sa.new_bleed_dps,
                    new_bleed_dps: sb.new_bleed_dps,
                    base_poison_dps: sa.new_poison_dps,
                    new_poison_dps: sb.new_poison_dps,
                    base_dot_dps: sa.new_dot_dps,
                    new_dot_dps: sb.new_dot_dps,
                    base_speed: sa.new_speed,
                    new_speed: sb.new_speed,
                    base_hit_chance: sa.new_hit_chance,
                    new_hit_chance: sb.new_hit_chance,
                    base_crit_chance: sa.new_crit_chance,
                    new_crit_chance: sb.new_crit_chance,
                    base_crit_multi: sa.new_crit_multi,
                    new_crit_multi: sb.new_crit_multi,
                    base_mana_cost: sa.new_mana_cost,
                    new_mana_cost: sb.new_mana_cost,
                    base_aoe_mod: sa.new_aoe_mod,
                    new_aoe_mod: sb.new_aoe_mod,
                }
            } else {
                sb.clone()
            }
        })
        .collect();

    // Sum A and B over the EXACT same `sb.in_rotation` skill subset so toggling rotation
    // skills while VS is active always produces an apples-to-apples Σ Combo Total diff!
    let (rotation_old_dps, rotation_new_dps) = if !skills.is_empty() {
        let mut r_old = 0.0;
        let mut r_new = 0.0;
        for sk in &skills {
            if sk.in_rotation {
                r_old += sk.base_dps;
                r_new += sk.new_dps;
            }
        }
        (r_old, r_new)
    } else {
        (a.rotation_new_dps, b.rotation_new_dps)
    };
    let rotation_dps_delta = rotation_new_dps - rotation_old_dps;
    let rotation_dps_pct = pct_delta(rotation_old_dps, rotation_new_dps);
    let (ehp, ehp_pct) = match (a.new_ehp_inf, b.new_ehp_inf) {
        (true, true) => (0.0, 0.0),
        (true, false) => (-1.0, -100.0),
        (false, true) => (f64::INFINITY, 100.0),
        (false, false) => (b.new_ehp - a.new_ehp, pct_delta(a.new_ehp, b.new_ehp)),
    };

    let deltas = StatDeltas {
        // Primary & Combo Offense
        dps_key: b.dps_key.clone(),
        old_dps: a.new_dps,
        new_dps: b.new_dps,
        dps_delta,
        dps_pct,
        rotation_old_dps,
        rotation_new_dps,
        rotation_dps_delta,
        rotation_dps_pct,
        old_avg_hit: a.new_avg_hit,
        new_avg_hit: b.new_avg_hit,
        old_dot_dps: a.new_dot_dps,
        new_dot_dps: b.new_dot_dps,
        old_hit_chance: a.new_hit_chance,
        new_hit_chance: b.new_hit_chance,
        old_speed: a.new_speed,
        new_speed: b.new_speed,
        old_action_speed: a.new_action_speed,
        new_action_speed: b.new_action_speed,
        old_crit: a.new_crit,
        new_crit: b.new_crit,
        old_crit_multi: a.new_crit_multi,
        new_crit_multi: b.new_crit_multi,
        old_aoe_mod: a.new_aoe_mod,
        new_aoe_mod: b.new_aoe_mod,
        old_armour_break: a.new_armour_break,
        new_armour_break: b.new_armour_break,
        old_stun_buildup: a.new_stun_buildup,
        new_stun_buildup: b.new_stun_buildup,
        old_mana_cost: a.new_mana_cost,
        new_mana_cost: b.new_mana_cost,

        // EHP & All 5 Max Hits
        old_ehp: a.new_ehp,
        new_ehp: b.new_ehp,
        ehp,
        ehp_pct,
        old_phys_max: a.new_phys_max,
        new_phys_max: b.new_phys_max,
        old_fire_max: a.new_fire_max,
        new_fire_max: b.new_fire_max,
        old_cold_max: a.new_cold_max,
        new_cold_max: b.new_cold_max,
        old_light_max: a.new_light_max,
        new_light_max: b.new_light_max,
        old_ele_max: a.new_ele_max,
        new_ele_max: b.new_ele_max,
        old_chaos_max: a.new_chaos_max,
        new_chaos_max: b.new_chaos_max,
        old_worst_max_hit: a.new_worst_max_hit,
        new_worst_max_hit: b.new_worst_max_hit,

        // Pools & Resources
        old_life: a.new_life,
        new_life: b.new_life,
        life: b.new_life - a.new_life,
        old_es: a.new_es,
        new_es: b.new_es,
        es: b.new_es - a.new_es,
        old_mana: a.new_mana,
        new_mana: b.new_mana,
        mana: b.new_mana - a.new_mana,
        old_spirit: a.new_spirit,
        new_spirit: b.new_spirit,
        spirit: b.new_spirit - a.new_spirit,
        old_spirit_unreserved: a.new_spirit_unreserved,
        new_spirit_unreserved: b.new_spirit_unreserved,

        // Mitigation
        old_armour: a.new_armour,
        new_armour: b.new_armour,
        armour: b.new_armour - a.new_armour,
        old_pdr: a.new_pdr,
        new_pdr: b.new_pdr,
        old_ele_armour: a.new_ele_armour,
        new_ele_armour: b.new_ele_armour,
        old_evasion: a.new_evasion,
        new_evasion: b.new_evasion,
        evasion: b.new_evasion - a.new_evasion,
        old_evade_chance: a.new_evade_chance,
        new_evade_chance: b.new_evade_chance,
        old_deflect_chance: a.new_deflect_chance,
        new_deflect_chance: b.new_deflect_chance,
        old_block: a.new_block,
        new_block: b.new_block,
        block: b.new_block - a.new_block,
        old_spell_block: a.new_spell_block,
        new_spell_block: b.new_spell_block,

        // Sustain & Recovery
        old_life_regen: a.new_life_regen,
        new_life_regen: b.new_life_regen,
        old_life_leech: a.new_life_leech,
        new_life_leech: b.new_life_leech,
        old_life_on_hit: a.new_life_on_hit,
        new_life_on_hit: b.new_life_on_hit,
        old_life_on_block: a.new_life_on_block,
        new_life_on_block: b.new_life_on_block,
        old_life_recoup: a.new_life_recoup,
        new_life_recoup: b.new_life_recoup,
        old_es_regen: a.new_es_regen,
        new_es_regen: b.new_es_regen,
        old_es_recharge: a.new_es_recharge,
        new_es_recharge: b.new_es_recharge,
        old_mana_regen: a.new_mana_regen,
        new_mana_regen: b.new_mana_regen,
        old_mana_leech: a.new_mana_leech,
        new_mana_leech: b.new_mana_leech,

        // Resistances + Overcaps
        old_fire_res: a.new_fire_res,
        new_fire_res: b.new_fire_res,
        fire_res: b.new_fire_res - a.new_fire_res,
        new_fire_overcap: b.new_fire_overcap,
        old_cold_res: a.new_cold_res,
        new_cold_res: b.new_cold_res,
        cold_res: b.new_cold_res - a.new_cold_res,
        new_cold_overcap: b.new_cold_overcap,
        old_light_res: a.new_light_res,
        new_light_res: b.new_light_res,
        light_res: b.new_light_res - a.new_light_res,
        new_light_overcap: b.new_light_overcap,
        old_chaos_res: a.new_chaos_res,
        new_chaos_res: b.new_chaos_res,
        chaos_res: b.new_chaos_res - a.new_chaos_res,
        new_chaos_overcap: b.new_chaos_overcap,

        // Thresholds & Avoidance
        old_stun_thresh: a.new_stun_thresh,
        new_stun_thresh: b.new_stun_thresh,
        old_ailment_thresh: a.new_ailment_thresh,
        new_ailment_thresh: b.new_ailment_thresh,
        old_crit_dr: a.new_crit_dr,
        new_crit_dr: b.new_crit_dr,

        // Utility & Attributes + Global Build Reqs
        old_ms_pct: a.new_ms_pct,
        new_ms_pct: b.new_ms_pct,
        move_speed_pct: b.new_ms_pct - a.new_ms_pct,
        old_light_radius_pct: a.new_light_radius_pct,
        new_light_radius_pct: b.new_light_radius_pct,
        light_radius_pct: b.new_light_radius_pct - a.new_light_radius_pct,
        old_rarity_pct: a.new_rarity_pct,
        new_rarity_pct: b.new_rarity_pct,
        old_presence_m: a.new_presence_m,
        new_presence_m: b.new_presence_m,
        old_str: a.new_str,
        new_str: b.new_str,
        str_delta: b.new_str - a.new_str,
        old_dex: a.new_dex,
        new_dex: b.new_dex,
        dex_delta: b.new_dex - a.new_dex,
        old_int: a.new_int,
        new_int: b.new_int,
        int_delta: b.new_int - a.new_int,
        build_req_str: b.build_req_str,
        build_req_dex: b.build_req_dex,
        build_req_int: b.build_req_int,

        // Dynamic resistance caps & infinite-stat flags
        fire_res_max_old: a.fire_res_max_new,
        cold_res_max_old: a.cold_res_max_new,
        light_res_max_old: a.light_res_max_new,
        chaos_res_max_old: a.chaos_res_max_new,
        fire_res_max_new: b.fire_res_max_new,
        cold_res_max_new: b.cold_res_max_new,
        light_res_max_new: b.light_res_max_new,
        chaos_res_max_new: b.chaos_res_max_new,
        old_ehp_inf: a.new_ehp_inf,
        new_ehp_inf: b.new_ehp_inf,
        old_chaos_max_hit_inf: a.new_chaos_max_hit_inf,
        new_chaos_max_hit_inf: b.new_chaos_max_hit_inf,
    };

    let score_diff = eval_b.score - eval_a.score;
    let a_unusable = decision_of(eval_a) == SlotDecision::Unusable
        || canonical_decision(eval_a) == VisualDecision::Unusable;
    let b_unusable = decision_of(eval_b) == SlotDecision::Unusable
        || canonical_decision(eval_b) == VisualDecision::Unusable;
    let (decision, verdict, badge) = if b_unusable {
        (SlotDecision::Unusable, eval_b.verdict, eval_b.badge.clone())
    } else if a_unusable || score_diff > 1.5 {
        (
            SlotDecision::Good,
            SlotVerdict::Upgrade,
            "▲ B WINS".to_string(),
        )
    } else if score_diff < -1.5 {
        (
            SlotDecision::Bad,
            SlotVerdict::Downgrade,
            "▼ A WINS".to_string(),
        )
    } else {
        (
            SlotDecision::Analyze,
            SlotVerdict::Sidegrade,
            "◆ EVEN / TRADE".to_string(),
        )
    };

    let a_label = if a_name.trim().is_empty() {
        "Baseline A"
    } else {
        a_name.trim()
    };
    let eff_dps_pct = if skills.len() > 1 && deltas.rotation_old_dps > 0.0 {
        deltas.rotation_dps_pct
    } else {
        deltas.dps_pct
    };
    let mut parts: Vec<String> = Vec::new();
    if deltas.old_dps > 0.0 && deltas.new_dps == 0.0 {
        parts.push("DPS OFF".to_string());
    } else if eff_dps_pct.abs() >= 0.5 {
        parts.push(format!("DPS {}", fmt_pct(eff_dps_pct)));
    }
    match (deltas.old_ehp_inf, deltas.new_ehp_inf) {
        (false, true) => parts.push("EHP → ∞".to_string()),
        (true, false) => parts.push("EHP ∞ → finite".to_string()),
        (true, true) => {}
        (false, false) if deltas.ehp_pct.abs() >= 0.5 => {
            parts.push(format!("EHP {}", fmt_pct(deltas.ehp_pct)));
        }
        (false, false) => {}
    }
    if deltas.move_speed_pct.abs() >= 1.0 {
        parts.push(format!("MS {}", fmt_diff(deltas.move_speed_pct, "%", None)));
    }
    if parts.is_empty() {
        let res_sum = deltas.fire_res + deltas.cold_res + deltas.light_res;
        if res_sum.abs() >= 5.0 {
            parts.push(format!("Res {}", fmt_diff(res_sum, "%", None)));
        }
    }
    let takeaway = match decision {
        SlotDecision::Unusable if a_unusable => {
            format!("Neither B nor A ({a_label}) can be equipped")
        }
        SlotDecision::Unusable => format!("B cannot be equipped: keep {a_label}"),
        SlotDecision::Good if a_unusable => {
            if parts.is_empty() {
                format!("B beats A ({a_label} is unusable)")
            } else {
                format!("B beats A ({a_label} is unusable): {}", parts.join(", "))
            }
        }
        SlotDecision::Good => {
            if parts.is_empty() {
                format!("B beats A ({a_label})")
            } else {
                format!("B beats A ({a_label}): {}", parts.join(", "))
            }
        }
        SlotDecision::Bad => {
            if parts.is_empty() {
                format!("A beats B: keep {a_label}")
            } else {
                format!("A beats B: keep {a_label} ({})", parts.join(", "))
            }
        }
        SlotDecision::Analyze | SlotDecision::Unspecified => {
            if parts.is_empty() {
                format!("Even with {a_label} (minimal stat change)")
            } else {
                format!("Close vs {a_label}: {}", parts.join(", "))
            }
        }
    };

    let mut out = eval_b.clone();
    out.score = score_diff;
    out.decision = decision;
    out.verdict = verdict;
    out.badge = badge;
    out.deltas = deltas;
    out.skills = skills;
    out.advice = vec![takeaway];
    out.potential = None;
    out.tier_report = None;
    out.upgrade_focus = None;
    out.blockers.retain(|b| b.starts_with('!'));
    out
}

pub(crate) fn clear_box(b: &GtkBox) {
    while let Some(child) = b.first_child() {
        b.remove(&child);
    }
}

pub(crate) fn rule() -> GtkBox {
    let r = GtkBox::new(Orientation::Horizontal, 0);
    r.add_css_class("rule");
    r
}

pub(crate) fn section_header_with_tip(txt: &str, tips: &TooltipManager) -> Label {
    let l = Label::new(Some(txt));
    l.set_xalign(0.0);
    l.set_ellipsize(EllipsizeMode::End);
    l.add_css_class("section-header");
    tips.attach(&l, explain_section_header(txt));
    l
}

pub(crate) fn wrap_scroll_scaled(body: &GtkBox, inner: &GtkBox, max_h: i32) {
    let sc = ScrolledWindow::new();
    sc.set_policy(PolicyType::Never, PolicyType::Automatic);
    sc.set_propagate_natural_width(false);
    sc.set_max_content_height(max_h.max(160));
    sc.set_propagate_natural_height(true);
    sc.set_overlay_scrolling(false);
    sc.set_child(Some(inner));
    body.append(&sc);
}

/// 4-column stat comparison table built from per-row horizontal `GtkBox`es aligned via 3
/// `gtk4::SizeGroup`s so each row needs only 1 `EventControllerMotion` and has zero inter-cell
/// horizontal hover flicker.
pub(crate) struct StatTable {
    pub(crate) container: GtkBox,
    sg_now: SizeGroup,
    sg_new: SizeGroup,
    sg_diff: SizeGroup,
}

pub(crate) fn new_table_grid(tips: &TooltipManager) -> StatTable {
    let container = GtkBox::new(Orientation::Vertical, 3);
    container.set_hexpand(true);
    let sg_now = SizeGroup::new(SizeGroupMode::Horizontal);
    let sg_new = SizeGroup::new(SizeGroupMode::Horizontal);
    let sg_diff = SizeGroup::new(SizeGroupMode::Horizontal);

    let hdr = GtkBox::new(Orientation::Horizontal, 10);
    hdr.set_hexpand(true);
    for (col, (txt, align)) in [
        ("Metric", Align::Start),
        ("Now", Align::End),
        ("New", Align::End),
        ("Change", Align::End),
    ]
    .iter()
    .enumerate()
    {
        let l = Label::new(Some(txt));
        l.add_css_class("tbl-hdr");
        if col == 0 {
            l.set_halign(*align);
            l.set_xalign(0.0);
            l.set_hexpand(true);
        } else {
            l.set_xalign(1.0);
            match col {
                1 => sg_now.add_widget(&l),
                2 => sg_new.add_widget(&l),
                _ => sg_diff.add_widget(&l),
            }
        }
        tips.attach(&l, explain_table_column(txt));
        hdr.append(&l);
    }
    container.append(&hdr);

    StatTable {
        container,
        sg_now,
        sg_new,
        sg_diff,
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn add_table_row(
    table: &StatTable,
    name: &str,
    name_class: &str,
    now_str: &str,
    new_str: &str,
    diff_str: &str,
    diff_class: &str,
) -> (GtkBox, Label) {
    let row_box = GtkBox::new(Orientation::Horizontal, 10);
    row_box.set_hexpand(true);

    let n = Label::new(Some(name));
    n.add_css_class("tbl-name");
    if !name_class.is_empty() {
        n.add_css_class(name_class);
    }
    n.set_xalign(0.0);
    n.set_hexpand(true);
    n.set_ellipsize(EllipsizeMode::End);

    let o = Label::new(Some(now_str));
    o.add_css_class("tbl-num");
    o.set_xalign(1.0);
    table.sg_now.add_widget(&o);

    let nw = Label::new(Some(new_str));
    nw.add_css_class("tbl-new");
    nw.set_xalign(1.0);
    table.sg_new.add_widget(&nw);

    let df = Label::new(Some(diff_str));
    df.add_css_class(diff_class);
    df.set_xalign(1.0);
    table.sg_diff.add_widget(&df);

    row_box.append(&n);
    row_box.append(&o);
    row_box.append(&nw);
    row_box.append(&df);
    table.container.append(&row_box);
    (row_box, n)
}

pub(crate) fn make_kpi(label: &str, value: &str, sub: &str, tone: &str, first: bool) -> GtkBox {
    let k = GtkBox::new(Orientation::Vertical, 0);
    k.add_css_class("kpi");
    k.add_css_class(if first { "first" } else { "sep" });
    let l = Label::new(Some(label));
    l.set_xalign(0.0);
    l.set_ellipsize(EllipsizeMode::End);
    l.add_css_class("kpi-label");
    let v = Label::new(Some(value));
    v.set_xalign(0.0);
    v.set_ellipsize(EllipsizeMode::End);
    v.add_css_class("kpi-val");
    if !tone.is_empty() {
        v.add_css_class(tone);
    }
    k.append(&l);
    k.append(&v);
    if !sub.is_empty() {
        let s = Label::new(Some(sub));
        s.set_xalign(0.0);
        s.set_ellipsize(EllipsizeMode::End);
        s.add_css_class("kpi-sub");
        k.append(&s);
    }
    k
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header_res(name: &str, base: &str) -> ComparisonResult {
        let mut r = ComparisonResult::default();
        r.item_header.name = name.to_string();
        r.item_header.base = base.to_string();
        r
    }

    #[test]
    fn title_lines_stack_name_over_base_like_trade_tooltips() {
        assert_eq!(
            item_title_lines(&header_res("Storm Emblem", "Effigial Tower Shield")),
            ("Storm Emblem".to_string(), Some("Effigial Tower Shield".to_string()))
        );
        assert_eq!(
            item_title_lines(&header_res("Divine Orb", "Divine Orb")),
            ("Divine Orb".to_string(), None)
        );
        assert_eq!(
            item_title_lines(&header_res("Shocking Ruby Ring of the Fox", "Ruby Ring")),
            ("Shocking Ruby Ring of the Fox".to_string(), None)
        );
        assert_eq!(
            item_title_lines(&header_res("Exalted Orb", "")),
            ("Exalted Orb".to_string(), None)
        );
        assert_eq!(
            item_title_lines(&header_res("", "Gold Ring")),
            ("Gold Ring".to_string(), None)
        );
        // Flat display name keeps the legacy "Name · Base" form for history / VS labels.
        assert_eq!(
            item_display_name(&header_res("Storm Emblem", "Effigial Tower Shield")),
            "Storm Emblem · Effigial Tower Shield"
        );
    }

    #[test]
    fn clean_zero_clamps_eps_and_non_finite() {
        assert_eq!(clean_zero(0.04, 0.05), 0.0);
        assert_eq!(clean_zero(-0.04, 0.05), 0.0);
        assert_eq!(clean_zero(f64::NAN, 0.05), 0.0);
        assert_eq!(clean_zero(f64::INFINITY, 0.05), 0.0);
        assert_eq!(clean_zero(12.5, 0.05), 12.5);
        assert_eq!(clean_zero(-12.5, 0.05), -12.5);
    }

    #[test]
    fn fmt_diff_formats_signs_units_and_pct() {
        assert_eq!(fmt_diff(0.01, "", None), "0");
        assert_eq!(fmt_diff(125.0, "", None), "+125");
        assert_eq!(fmt_diff(-42.0, "%", None), "-42%");
        assert_eq!(fmt_diff(12_500.0, "", Some(15.2)), "+12.5k (+15.2%)");
        assert_eq!(fmt_diff(-1_200.0, "", Some(-4.5)), "-1200 (-4.5%)");
        assert_eq!(fmt_diff(2.5, "%", None), "+2.5%");
        assert_eq!(fmt_diff(1_500_000.0, "", None), "+1.50M");
        assert_eq!(fmt_diff(-2_350_000.0, "", Some(-12.5)), "-2.35M (-12.5%)");
        assert_eq!(fmt_signed(0.0, 1, 0.05, "%"), "0.0%");
        assert_eq!(fmt_signed(-0.02, 1, 0.05, "%"), "0.0%");
        assert_eq!(fmt_signed(0.004, 2, 0.005, "/s"), "0.00/s");
        assert_eq!(fmt_signed(0.25, 2, 0.005, "/s"), "+0.25/s");
        assert_eq!(fmt_signed(-3.0, 0, 0.5, ""), "-3");
        // R12-07: exact ±0.5 under round-half-to-even and sub-half-ULP values must never emit "-0%" / "+0%"
        assert_eq!(fmt_signed(-0.5, 0, 0.5, "%"), "0%");
        assert_eq!(fmt_signed(0.5, 0, 0.5, "%"), "0%");
        assert_eq!(fmt_signed(-0.04, 1, 0.01, "%"), "0.0%");
        assert_eq!(fmt_signed(0.04, 1, 0.01, "%"), "0.0%");
        assert_eq!(fmt_signed(-0.004, 2, 0.001, "/s"), "0.00/s");
        assert_eq!(fmt_signed(0.004, 2, 0.001, "/s"), "0.00/s");
        assert_eq!(fmt_signed(-0.51, 0, 0.5, "%"), "-1%");
        assert_eq!(fmt_signed(0.51, 0, 0.5, "%"), "+1%");
    }

    #[test]
    fn key_changes_sanitizes_negative_zero_and_non_finite_values() {
        let d = StatDeltas {
            old_fire_res: -0.2,
            new_fire_res: 25.0,
            fire_res: 25.2,
            old_cold_res: 10.0,
            new_cold_res: -0.3,
            cold_res: -10.3,
            old_hit_chance: -0.2,
            new_hit_chance: 95.0,
            new_str: -0.1,
            build_req_str: 50.0,
            str_delta: -50.1,
            ..Default::default()
        };
        let changes = key_changes(&d);
        let find = |k: &str| {
            changes
                .iter()
                .find(|(name, _, _)| name == k)
                .map(|(_, val, _)| val.as_str())
                .unwrap_or("")
        };
        assert_eq!(find("Fire Res"), "0% → 25%");
        assert_eq!(find("Cold Res"), "10% → 0%");
        assert_eq!(find("Hit Chance"), "0% → 95%");
        assert_eq!(find("Strength"), "0 / 50");
    }

    #[test]
    fn res_cap_defaults_and_uncap_uses_old_vs_new_caps() {
        assert_eq!(res_cap(0.0), 75.0);
        assert_eq!(res_cap(-10.0), 75.0);
        assert_eq!(res_cap(80.0), 80.0);

        // Raising max cap from 75 to 77 while resist stays at 75 does NOT uncap (matches scoring.rs)
        assert!(!drops_res_cap(75.0, 75.0, 75.0, 77.0));
        // Tiny floating-point noise below old_res does NOT false-trigger uncap
        assert!(!drops_res_cap(75.0, 75.0, 74.98, 77.0));
        // Was already uncapped at 76/77, new cap lowered to 75 and res 74 -> NOT newly uncapped
        assert!(!drops_res_cap(76.0, 77.0, 74.0, 75.0));
        // Normal cap drop from 75/75 to 70/75
        assert!(drops_res_cap(75.0, 75.0, 70.0, 75.0));
        assert!(drops_res_cap(75.0, 0.0, 70.0, 0.0));
        // Stays capped at 80/80 or at lowered cap 75/75
        assert!(!drops_res_cap(80.0, 80.0, 80.0, 80.0));
        assert!(!drops_res_cap(77.0, 77.0, 75.0, 75.0));
    }

    #[test]
    fn slots_compatible_checks_same_and_paired_slots() {
        assert!(slots_compatible("Helmet", "Helmet"));
        assert!(slots_compatible("Ring 1", "Ring 2"));
        assert!(slots_compatible("Ring 2", "Ring 1"));
        assert!(slots_compatible("Ring 1", "Ring 3"));
        assert!(slots_compatible("Ring 2", "Ring 3"));
        assert!(slots_compatible("Weapon 1", "Weapon 1 Swap"));
        assert!(slots_compatible("Weapon 1", "Weapon 1 Set 3"));
        assert!(slots_compatible("Weapon 1 Swap", "Weapon 1 Set 3"));
        assert!(slots_compatible("Weapon 2", "Weapon 2 Swap"));
        assert!(slots_compatible("Weapon 2", "Weapon 2 Set 3"));
        assert!(slots_compatible("Weapon 2 Swap", "Weapon 2 Set 3"));
        assert!(!slots_compatible("Weapon 1", "Weapon 2"));
        assert!(!slots_compatible("Weapon 1 Swap", "Weapon 2 Swap"));
        assert!(!slots_compatible("Weapon 1 Set 3", "Weapon 2 Set 3"));
        assert!(!slots_compatible("Flask 1", "Flask 2"));
        assert!(slots_compatible("Flask 1", "Flask 1"));
        assert!(slots_compatible("Charm 1", "Charm 2"));
        assert!(!slots_compatible("Ring 2", "Boots"));
        assert!(!slots_compatible("Helmet", "Gloves"));
        assert!(!slots_compatible("Weapon 1", "Body Armour"));
        assert_eq!(slot_family("Ring 2"), "Ring");
        assert_eq!(slot_family("Ring 3"), "Ring");
        assert_eq!(slot_family("Weapon 1"), "Weapon 1");
        assert_eq!(slot_family("Weapon 1 Set 3"), "Weapon 1");
        assert_eq!(slot_family("Weapon 2"), "Weapon 2");
        assert_eq!(slot_family("Weapon 2 Set 3"), "Weapon 2");
        assert_eq!(slot_family("Flask 1"), "Flask 1");
        assert_eq!(slot_family("Flask 2"), "Flask 2");
        assert_eq!(slot_family("Boots"), "Boots");
    }

    #[test]
    fn canonical_decision_and_sell_eligibility_follow_tier_report() {
        use crate::types::UpgradeTierReport;
        let mk = |legacy: SlotDecision, code: UpgradeTierCode, label: &str| SlotEvaluation {
            decision: legacy,
            tier_report: Some(UpgradeTierReport {
                tier_code: code,
                label: label.into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let u4 = mk(SlotDecision::Bad, UpgradeTierCode::U4, "★ MASSIVE UPGRADE");
        assert_eq!(canonical_decision(&u4), VisualDecision::Good);
        assert_eq!(visual_decision(&u4), VisualDecision::Massive);
        assert_eq!(sell_decision_of(&u4), Some(SlotDecision::Good));

        let u2 = mk(SlotDecision::Bad, UpgradeTierCode::U2, "▲ UPGRADE");
        assert_eq!(canonical_decision(&u2), VisualDecision::Good);
        assert_eq!(visual_decision(&u2), VisualDecision::Good);

        let side = mk(SlotDecision::Good, UpgradeTierCode::Side, "◆ SIDEGRADE");
        assert_eq!(canonical_decision(&side), VisualDecision::Analyze);
        assert_eq!(visual_decision(&side), VisualDecision::Analyze);

        let d1 = mk(SlotDecision::Good, UpgradeTierCode::D1, "▼ DOWNGRADE");
        assert_eq!(canonical_decision(&d1), VisualDecision::Bad);
        assert_eq!(visual_decision(&d1), VisualDecision::Bad);
        assert_eq!(sell_decision_of(&d1), Some(SlotDecision::Bad));

        let locked = mk(
            SlotDecision::Unusable,
            UpgradeTierCode::Blocked,
            "🔒 MAJOR · Req Lv 78",
        );
        assert_eq!(canonical_decision(&locked), VisualDecision::Massive);
        assert_eq!(visual_decision(&locked), VisualDecision::Massive);
        assert!(is_locked_future_upgrade(&locked));
        assert_eq!(sell_decision_of(&locked), None);

        let blocked = mk(SlotDecision::Bad, UpgradeTierCode::Blocked, "✕ UNUSABLE");
        assert_eq!(canonical_decision(&blocked), VisualDecision::Unusable);
        assert_eq!(visual_decision(&blocked), VisualDecision::Unusable);
        assert_eq!(sell_decision_of(&blocked), Some(SlotDecision::Unusable));
    }

    #[test]
    fn diff_eval_vs_baseline_clears_tier_soft_blockers_and_handles_unusable_a() {
        use crate::types::UpgradeTierReport;
        let eval_a = SlotEvaluation {
            slot: "Ring 1".into(),
            score: 50.0,
            decision: SlotDecision::Unusable,
            verdict: SlotVerdict::Downgrade,
            badge: "✕ UNUSABLE".into(),
            blockers: vec!["!Needs Lv 85".into()],
            ..Default::default()
        };
        let eval_b = SlotEvaluation {
            slot: "Ring 1".into(),
            score: 5.0,
            decision: SlotDecision::Good,
            verdict: SlotVerdict::Upgrade,
            badge: "▲ UPGRADE".into(),
            blockers: vec![
                "!Needs 100 Str".into(),
                "Drops Fire Res below cap".into(),
            ],
            tier_report: Some(UpgradeTierReport {
                tier_code: UpgradeTierCode::U2,
                label: "▲ UPGRADE".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let diff = diff_eval_vs_baseline(&eval_b, &eval_a, "High-Lv Ring");
        assert_eq!(diff.decision, SlotDecision::Good, "unusable A cannot beat usable B");
        assert_eq!(diff.badge, "▲ B WINS");
        assert!(diff.advice[0].contains("High-Lv Ring is unusable"));
        assert!(diff.tier_report.is_none());
        assert_eq!(diff.blockers, vec!["!Needs 100 Str".to_string()]);
    }

    #[test]
    fn diff_eval_vs_baseline_compares_b_against_a() {
        let mut eval_a = SlotEvaluation {
            slot: "Weapon 1".into(),
            score: 10.0,
            decision: SlotDecision::Good,
            verdict: SlotVerdict::Upgrade,
            badge: "▲ UPGRADE".into(),
            ..Default::default()
        };
        eval_a.deltas.new_dps = 10_000.0;
        eval_a.deltas.new_ehp = 20_000.0;
        eval_a.deltas.new_life = 2_000.0;
        eval_a.deltas.new_armour = 5_000.0;
        eval_a.deltas.new_evasion = 1_000.0;
        eval_a.deltas.new_es = 500.0;
        eval_a.deltas.new_fire_res = 75.0;
        eval_a.deltas.fire_res_max_new = 75.0;
        eval_a.skills.push(SkillDelta {
            index: 1,
            name: "Earthshatter".into(),
            is_main: true,
            new_dps: 10_000.0,
            ..Default::default()
        });

        let mut eval_b = SlotEvaluation {
            slot: "Weapon 1".into(),
            score: 18.0,
            decision: SlotDecision::Good,
            verdict: SlotVerdict::Upgrade,
            badge: "▲ UPGRADE".into(),
            advice: vec!["Downgrade vs currently equipped weapon".into()],
            potential: Some(crate::types::PotentialSummary {
                label: "Q20".into(),
                dps_pct: 5.0,
                ..Default::default()
            }),
            ..Default::default()
        };
        eval_b.deltas.new_dps = 12_000.0;
        eval_b.deltas.new_ehp = 22_000.0;
        eval_b.deltas.new_life = 2_150.0;
        eval_b.deltas.new_armour = 4_500.0;
        eval_b.deltas.new_evasion = 1_200.0;
        eval_b.deltas.new_es = 400.0;
        eval_b.deltas.new_fire_res = 70.0;
        eval_b.deltas.fire_res_max_new = 77.0;
        eval_b.skills.push(SkillDelta {
            index: 1,
            name: "Earthshatter".into(),
            is_main: true,
            new_dps: 12_000.0,
            ..Default::default()
        });

        let diff = diff_eval_vs_baseline(&eval_b, &eval_a, "Iron Cleaver");
        assert_eq!(diff.decision, SlotDecision::Good);
        assert_eq!(diff.badge, "▲ B WINS");
        assert!(diff.potential.is_none());
        assert_eq!(diff.advice.len(), 1);
        assert!(diff.advice[0].contains("B beats A (Iron Cleaver)"));
        assert!(diff.advice[0].contains("DPS +20.0%"));
        assert!(diff.advice[0].contains("EHP +10.0%"));
        assert!(!diff.advice[0].contains("currently equipped"));
        assert!((diff.deltas.old_dps - 10_000.0).abs() < 1e-6);
        assert!((diff.deltas.new_dps - 12_000.0).abs() < 1e-6);
        assert!((diff.deltas.dps_delta - 2_000.0).abs() < 1e-6);
        assert!((diff.deltas.dps_pct - 20.0).abs() < 1e-6);
        assert!((diff.deltas.ehp_pct - 10.0).abs() < 1e-6);
        assert!((diff.deltas.life - 150.0).abs() < 1e-6);
        assert!((diff.deltas.armour - (-500.0)).abs() < 1e-6);
        assert!((diff.deltas.evasion - 200.0).abs() < 1e-6);
        assert!((diff.deltas.es - (-100.0)).abs() < 1e-6);
        assert!((diff.deltas.fire_res - (-5.0)).abs() < 1e-6);
        assert!((diff.deltas.fire_res_max_old - 75.0).abs() < 1e-6);
        assert!((diff.deltas.fire_res_max_new - 77.0).abs() < 1e-6);
        assert_eq!(diff.skills.len(), 1);
        assert!((diff.skills[0].dps_delta - 2_000.0).abs() < 1e-6);
        assert!((diff.skills[0].dps_pct - 20.0).abs() < 1e-6);
    }

    #[test]
    fn diff_eval_vs_baseline_handles_infinite_ehp_all_four_cases() {
        let make_eval = |ehp: f64, inf: bool, score: f64| {
            let mut ev = SlotEvaluation {
                slot: "Body Armour".into(),
                score,
                decision: SlotDecision::Good,
                ..Default::default()
            };
            ev.deltas.new_ehp = ehp;
            ev.deltas.new_ehp_inf = inf;
            ev
        };

        // (true, true): both infinite -> 0 delta, 0%
        let tt = diff_eval_vs_baseline(
            &make_eval(0.0, true, 10.0),
            &make_eval(0.0, true, 10.0),
            "Item A",
        );
        assert!(tt.deltas.old_ehp_inf && tt.deltas.new_ehp_inf);
        assert_eq!(tt.deltas.ehp, 0.0);
        assert_eq!(tt.deltas.ehp_pct, 0.0);

        // (true, false): losing infinite EHP -> -1.0 delta, -100%
        let tf = diff_eval_vs_baseline(
            &make_eval(25_000.0, false, 5.0),
            &make_eval(0.0, true, 15.0),
            "Item A",
        );
        assert!(tf.deltas.old_ehp_inf && !tf.deltas.new_ehp_inf);
        assert_eq!(tf.deltas.ehp, -1.0);
        assert_eq!(tf.deltas.ehp_pct, -100.0);
        assert!(tf.advice[0].contains("EHP ∞ → finite"));

        // (false, true): gaining infinite EHP -> +inf delta, +100%
        let ft = diff_eval_vs_baseline(
            &make_eval(0.0, true, 15.0),
            &make_eval(25_000.0, false, 5.0),
            "Item A",
        );
        assert!(!ft.deltas.old_ehp_inf && ft.deltas.new_ehp_inf);
        assert!(ft.deltas.ehp.is_infinite() && ft.deltas.ehp.is_sign_positive());
        assert_eq!(ft.deltas.ehp_pct, 100.0);
        assert!(ft.advice[0].contains("EHP → ∞"));

        // (false, false): finite vs finite -> normal pct_delta
        let ff = diff_eval_vs_baseline(
            &make_eval(22_000.0, false, 12.0),
            &make_eval(20_000.0, false, 10.0),
            "Item A",
        );
        assert!(!ff.deltas.old_ehp_inf && !ff.deltas.new_ehp_inf);
        assert!((ff.deltas.ehp - 2_000.0).abs() < 1e-6);
        assert!((ff.deltas.ehp_pct - 10.0).abs() < 1e-6);
    }

    #[test]
    fn format_price_ex_handles_exalts_divines_and_edge_cases() {
        // Non-finite and non-positive
        assert_eq!(format_price_ex(0.0, 300.0), "0 Ex");
        assert_eq!(format_price_ex(-10.0, 300.0), "0 Ex");
        assert_eq!(format_price_ex(f64::NAN, 300.0), "0 Ex");
        assert_eq!(format_price_ex(f64::INFINITY, 300.0), "0 Ex");

        // Sub-1 Exalt
        assert_eq!(format_price_ex(0.004, 300.0), "<0.01 Ex");
        assert_eq!(format_price_ex(0.25, 300.0), "0.25 Ex");
        assert_eq!(format_price_ex(0.5, 300.0), "0.5 Ex");

        // Single-digit & mid Exalts
        assert_eq!(format_price_ex(3.5, 300.0), "3.5 Ex");
        assert_eq!(format_price_ex(5.0, 300.0), "5 Ex");
        assert_eq!(format_price_ex(18.0, 300.0), "18 Ex");
        assert_eq!(format_price_ex(250.4, 300.0), "250 Ex");

        // Divines when >= divine_ex_rate
        assert_eq!(format_price_ex(300.0, 300.0), "1 Div");
        assert_eq!(format_price_ex(720.0, 300.0), "2.4 Div");
        assert_eq!(format_price_ex(600.0, 300.0), "2 Div");
        assert_eq!(format_price_ex(3_750.0, 300.0), "12.5 Div");
        assert_eq!(format_price_ex(36_000.0, 300.0), "120 Div");

        // Unknown / zero divine rate stays in Exalts
        assert_eq!(format_price_ex(715.0, 0.0), "715 Ex");
        assert_eq!(format_price_ex(15_000.0, 0.0), "15.0k Ex");
    }

    #[test]
    fn format_price_alt_and_range_and_sell_callout() {
        assert_eq!(format_price_alt(18.0, 300.0), "0.06 Div");
        assert_eq!(format_price_alt(715.0, 300.0), "715 Ex");
        assert_eq!(format_price_alt(1.0, 300.0), "<0.01 Div");
        assert_eq!(format_price_alt(18.0, 0.0), "");

        assert!(has_price_spread(12.0, 18.0, 28.0, 300.0));
        assert!(!has_price_spread(18.0, 18.0, 18.0, 300.0));
        assert!(!has_price_spread(17.5, 18.0, 18.5, 300.0));

        assert_eq!(format_price_range(12.0, 28.0, 300.0), "12–28 Ex");
        assert_eq!(format_price_range(540.0, 960.0, 300.0), "1.8–3.2 Div");
        assert_eq!(format_price_range(240.0, 360.0, 300.0), "240 Ex–1.2 Div");

        let valuable = PriceEstimate {
            ok: true,
            loading: false,
            fair_ex: 45.0,
            ..Default::default()
        };
        assert!(is_sell_callout(false, Some(SlotDecision::Bad), &valuable));
        assert!(is_sell_callout(false, Some(SlotDecision::Unusable), &valuable));
        assert!(!is_sell_callout(false, Some(SlotDecision::Good), &valuable));
        assert!(!is_sell_callout(false, Some(SlotDecision::Analyze), &valuable));
        assert!(!is_sell_callout(true, Some(SlotDecision::Bad), &valuable));

        let cheap = PriceEstimate {
            ok: true,
            loading: false,
            fair_ex: 15.0,
            ..Default::default()
        };
        assert!(!is_sell_callout(false, Some(SlotDecision::Bad), &cheap));
        assert!(is_sell_callout_threshold(false, Some(SlotDecision::Bad), &cheap, 10.0));
        assert!(!is_sell_callout_threshold(false, Some(SlotDecision::Bad), &cheap, 20.0));

        let hint = format_sell_threshold_hint(
            &SellDecision {
                should_sell: true,
                threshold_ex: 115.0,
                item_fair_ex: 150.0,
                wealth_ex: 3_600.0,
                wealth_share_pct: 4.17,
                strictness_label: "Balanced".to_string(),
                is_manual: false,
                reason: String::new(),
            },
            300.0,
        );
        assert_eq!(hint, "Gear ~12 Div · Balanced ≥115 Ex");

        let manual_hint = format_sell_threshold_hint(
            &SellDecision {
                threshold_ex: 50.0,
                wealth_ex: 0.0,
                strictness_label: "Manual".to_string(),
                is_manual: true,
                ..Default::default()
            },
            300.0,
        );
        assert_eq!(manual_hint, "Manual ≥50 Ex");

        // Progressive offline-to-live pill & conservative offline SELL! gating
        let stage0_offline = PriceEstimate {
            ok: true,
            loading: true,
            source: PriceSource::OfflineModel,
            divine_ex_rate: 100.0,
            quick_sell_ex: 80.0,
            fair_ex: 140.0,
            patient_ex: 240.0,
            ..Default::default()
        };
        assert!(is_offline_estimate(&stage0_offline));
        assert_eq!(format_price_pill_text(&stage0_offline, false), "~1.4 Div…");
        // Never trigger SELL! while live comps are still loading
        assert!(!is_sell_callout_threshold(
            false,
            Some(SlotDecision::Bad),
            &stage0_offline,
            30.0
        ));

        let mut offline_final = stage0_offline.clone();
        offline_final.loading = false;
        assert_eq!(format_price_pill_text(&offline_final, false), "~1.4 Div");
        // Conservative Q25 gating: Q25=80 Ex clears 30 Ex -> SELL!, does not clear 100 Ex
        assert!(is_sell_callout_threshold(
            false,
            Some(SlotDecision::Bad),
            &offline_final,
            30.0
        ));
        assert!(!is_sell_callout_threshold(
            false,
            Some(SlotDecision::Bad),
            &offline_final,
            100.0
        ));
        assert_eq!(
            format_price_pill_text(&offline_final, true),
            "SELL! ~1.4 Div"
        );

        let repricing_live = PriceEstimate {
            ok: true,
            loading: true,
            source: PriceSource::Trade2Comps,
            divine_ex_rate: 100.0,
            fair_ex: 140.0,
            ..Default::default()
        };
        assert_eq!(format_price_pill_text(&repricing_live, false), "~1.4 Div…");

        let loading_empty = PriceEstimate {
            ok: false,
            loading: true,
            ..Default::default()
        };
        assert_eq!(format_price_pill_text(&loading_empty, false), "Pricing…");

        // Certainty traffic-light classifier & compact pill formatting (no inline range clutter)
        let deep_tight = PriceEstimate {
            ok: true,
            source: PriceSource::Trade2Comps,
            divine_ex_rate: 345.0,
            quick_sell_ex: 1.3,
            fair_ex: 1.4,
            patient_ex: 1.6,
            confidence: PriceConfidence::High,
            confidence_pct: 89,
            total_matches: 4122,
            comp_count: 19,
            instant_count: 16,
            in_person_count: 3,
            filtered_outliers: 1,
            ..Default::default()
        };
        let c_deep = classify_price_certainty(&deep_tight);
        assert_eq!(c_deep.level, PriceCertainty::High);
        assert_eq!(c_deep.liquidity, MarketLiquidity::Deep);
        assert!(!c_deep.needs_tilde);
        assert_eq!(format_price_pill_text(&deep_tight, false), "1.4 Ex");

        let thin_market = PriceEstimate {
            comp_count: 3,
            instant_count: 2,
            total_matches: 3,
            confidence: PriceConfidence::Medium,
            confidence_pct: 60,
            ..deep_tight.clone()
        };
        let c_thin = classify_price_certainty(&thin_market);
        assert_eq!(c_thin.level, PriceCertainty::Moderate);
        assert_eq!(c_thin.liquidity, MarketLiquidity::Thin);
        assert!(c_thin.needs_tilde);
        assert_eq!(format_price_pill_text(&thin_market, false), "~1.4 Ex");

        let barren_market = PriceEstimate {
            comp_count: 1,
            instant_count: 0,
            total_matches: 1,
            confidence: PriceConfidence::Low,
            confidence_pct: 25,
            ..deep_tight.clone()
        };
        let c_barren = classify_price_certainty(&barren_market);
        assert_eq!(c_barren.level, PriceCertainty::Dead);
        assert_eq!(c_barren.liquidity, MarketLiquidity::Barren);
        assert!(c_barren.needs_tilde);

        let wide_iqr = PriceEstimate {
            quick_sell_ex: 10.0,
            fair_ex: 22.0,
            patient_ex: 40.0,
            ..deep_tight.clone()
        };
        assert_eq!(
            classify_price_certainty(&wide_iqr).level,
            PriceCertainty::Weak
        );

        let cartel_hit = PriceEstimate {
            comp_count: 6,
            filtered_outliers: 5,
            ..deep_tight.clone()
        };
        assert_eq!(
            classify_price_certainty(&cartel_hit).level,
            PriceCertainty::Weak
        );

        let league_quote = PriceEstimate {
            ok: true,
            source: PriceSource::PoeNinja,
            divine_ex_rate: 345.0,
            fair_ex: 345.0,
            ..Default::default()
        };
        let c_idx = classify_price_certainty(&league_quote);
        assert_eq!(c_idx.level, PriceCertainty::High);
        assert_eq!(c_idx.liquidity, MarketLiquidity::LeagueIndex);
        assert!(!c_idx.needs_tilde);
        assert_eq!(format_price_pill_text(&league_quote, false), "1 Div");

        // Stale multi-day listings without sellability downgrade to Moderate (Yellow)
        let stale_market = PriceEstimate {
            comps: vec![
                crate::types::ComparableListing {
                    similarity_pct: 88,
                    age_hours: 96.0,
                    is_instant: true,
                    ..Default::default()
                },
                crate::types::ComparableListing {
                    similarity_pct: 86,
                    age_hours: 120.0,
                    is_instant: true,
                    ..Default::default()
                },
            ],
            ..deep_tight.clone()
        };
        let c_stale = classify_price_certainty(&stale_market);
        assert_eq!(c_stale.level, PriceCertainty::Moderate);
        assert_eq!(c_stale.badge_label, "Slow Market");
        assert!(c_stale.needs_tilde);

        // Stalled asking price on real 20 Ex item -> Weak (Orange), distinct from Yellow & Red!
        let stalled_mid = PriceEstimate {
            fair_ex: 20.0,
            quick_sell_ex: 18.0,
            patient_ex: 22.0,
            sellability: Some(crate::types::SellabilityInfo {
                front_median_age_hours: 168.0,
                front_count: 12,
                dominating_front_count: 4,
                dominating_share: 0.33,
                choice_weight: 0.7,
                expected_sell_hours: 350.0,
                sell_prob_24h: 0.06,
                clear_price_ex: 9.5,
                below_trade_friction: false,
            }),
            ..deep_tight.clone()
        };
        let c_stalled = classify_price_certainty(&stalled_mid);
        assert_eq!(c_stalled.level, PriceCertainty::Weak);
        assert_eq!(c_stalled.badge_label, "Stalled Asking");

        // Dominated 1 Ex dump-tab floor below trade friction -> Dead (Red) & blocks SELL!
        let dead_floor = PriceEstimate {
            fair_ex: 1.0,
            quick_sell_ex: 0.95,
            patient_ex: 1.1,
            sellability: Some(crate::types::SellabilityInfo {
                front_median_age_hours: 240.0,
                front_count: 20,
                dominating_front_count: 16,
                dominating_share: 0.80,
                choice_weight: 0.2,
                expected_sell_hours: 3000.0,
                sell_prob_24h: 0.008,
                clear_price_ex: 0.28,
                below_trade_friction: true,
            }),
            ..deep_tight.clone()
        };
        let c_dead = classify_price_certainty(&dead_floor);
        assert_eq!(c_dead.level, PriceCertainty::Dead);
        assert_eq!(c_dead.badge_label, "Almost Unsellable");
        assert!(!is_sell_callout_threshold(
            false,
            Some(SlotDecision::Bad),
            &dead_floor,
            0.5
        ));

        // Loose comps (< 60% avg similarity) also flag Moderate (Yellow)
        let loose_market = PriceEstimate {
            comps: vec![crate::types::ComparableListing {
                similarity_pct: 52,
                age_hours: 3.0,
                is_instant: true,
                ..Default::default()
            }],
            ..deep_tight
        };
        let c_loose = classify_price_certainty(&loose_market);
        assert_eq!(c_loose.level, PriceCertainty::Moderate);
        assert_eq!(c_loose.badge_label, "Loose Comps");

        // Rate-limited offline fallback must show "Rate Ltd" (never a misleading ~55 Ex guess)
        let rate_limited_off = PriceEstimate {
            ok: true,
            source: PriceSource::OfflineModel,
            divine_ex_rate: 345.0,
            quick_sell_ex: 35.0,
            fair_ex: 55.0,
            patient_ex: 80.0,
            error: Some("GGG Trade rate-limited (retry in 12s) · Showing offline estimate".into()),
            ..Default::default()
        };
        assert!(is_rate_limited_price(&rate_limited_off));
        assert_eq!(format_price_pill_text(&rate_limited_off, false), "Rate Ltd");
        assert_eq!(
            classify_price_certainty(&rate_limited_off).level,
            PriceCertainty::Weak
        );
        assert!(!is_sell_callout_threshold(
            false,
            Some(SlotDecision::Bad),
            &rate_limited_off,
            10.0
        ));
    }

    #[test]
    fn vs_baseline_diff_uses_eval_b_rotation_subset_for_apples_to_apples_combo_dps() {
        let eval_a = SlotEvaluation {
            slot: "Weapon 1".into(),
            deltas: StatDeltas {
                new_dps: 1000.0,
                rotation_new_dps: 1500.0, // stale N=2 sum (1000 + 500)
                ..Default::default()
            },
            skills: vec![
                SkillDelta {
                    name: "Shield Wall".into(),
                    is_main: true,
                    in_rotation: true,
                    new_dps: 1000.0,
                    ..Default::default()
                },
                SkillDelta {
                    name: "Sunder".into(),
                    in_rotation: true,
                    new_dps: 500.0,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        // User unchecked Sunder while VS is active -> eval_b refreshed with Sunder in_rotation = false
        let eval_b = SlotEvaluation {
            slot: "Weapon 1".into(),
            deltas: StatDeltas {
                new_dps: 1200.0,
                rotation_new_dps: 1200.0,
                ..Default::default()
            },
            skills: vec![
                SkillDelta {
                    name: "Shield Wall".into(),
                    is_main: true,
                    in_rotation: true,
                    new_dps: 1200.0,
                    ..Default::default()
                },
                SkillDelta {
                    name: "Sunder".into(),
                    in_rotation: false,
                    new_dps: 600.0,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let diff = diff_eval_vs_baseline(&eval_b, &eval_a, "Item A");
        assert!(diff.skills[0].in_rotation);
        assert!(!diff.skills[1].in_rotation, "unchecked skill must stay unchecked in VS mode");
        assert!((diff.deltas.rotation_old_dps - 1000.0).abs() < 1e-6);
        assert!((diff.deltas.rotation_new_dps - 1200.0).abs() < 1e-6);
        assert!((diff.deltas.rotation_dps_delta - 200.0).abs() < 1e-6);
    }
}
