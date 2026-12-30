mod extract_clipboard;
mod extract_trade;
mod features;
mod market_blend;
mod market_filter;
mod metric_model;
mod robust_stats;
#[cfg(test)]
mod tests;

pub use features::ItemFeatures;
pub use market_blend::{
    estimate_market_price, estimate_market_price_owned, estimate_market_price_owned_with_scratch,
    estimate_market_price_with_scratch,
};
pub use market_filter::EstScratch;
pub use poe2_core::fmt::{format_age_hours, format_price_ex};
pub use poe2_core::item_text::map_item_class_to_category;

use metric_model::learned_metric_model;
use poe2_core::text::starts_with_ascii_ci;
use poe2_core::types::{ComparableListing, PriceBucket, PriceConfidence, SellabilityInfo};
use serde::{Deserialize, Serialize};

/// Output of [`estimate_offline_price`]: `<1 ms` pure-Rust offline market prior + Split-CQR band.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OfflinePriceEstimate {
    pub quick_sell_ex: f64,
    pub fair_ex: f64,
    pub patient_ex: f64,
    pub confidence: PriceConfidence,
    pub confidence_pct: u8,
}

/// Returns `true` for PoE 2 equipment, jewel, flask, and charm categories modeled by the
/// embedded offline pricing prior.
pub fn is_offline_model_category(category: &str) -> bool {
    let cat = category.trim();
    starts_with_ascii_ci(cat, "armour.")
        || starts_with_ascii_ci(cat, "weapon.")
        || starts_with_ascii_ci(cat, "accessory.")
        || cat.eq_ignore_ascii_case("jewel")
        || cat.eq_ignore_ascii_case("flask")
        || starts_with_ascii_ci(cat, "flask.")
        || cat.eq_ignore_ascii_case("charm")
}

/// Produces an instant `<1 ms` pure-Rust offline market estimate (Q25 Quick-Sell, Q50 Fair Value,
/// Q75 Patient) using the embedded Divine-equivariant learned-Huber prior and Split-CQR margin.
///
/// Returns `None` for Uniques/Relics (priced via economy index or live Trade2 by exact name),
/// non-equipment categories (Currency/Gems/Waystones/Flasks), or invalid outputs.
pub fn estimate_offline_price(
    target: &ItemFeatures,
    rates: &CurrencyRates,
) -> Option<OfflinePriceEstimate> {
    if target.is_unique || target.unidentified || !is_offline_model_category(&target.category) {
        return None;
    }

    // Fast path: full zero-copy `POE2M5`/`POE2M4` 0..1 CDF ensemble with exact finite-sample
    // disjoint Split-CQR `[Q25, Q75]` and smooth monotone FX elasticity.
    if let Some(v3) = target.v3_pred {
        let live_div = if rates.divine_ex.is_finite() && rates.divine_ex > 1.0 {
            rates.divine_ex
        } else {
            v3.ref_divine_ex
        };
        let q50_ln = v3.fx_to_live(v3.q50_ln, live_div).clamp(-10.0, 20.0);
        let q25_ln = v3
            .fx_to_live(v3.q25_ln, live_div)
            .min(q50_ln)
            .clamp(-10.0, 20.0);
        let q75_ln = v3
            .fx_to_live(v3.q75_ln, live_div)
            .max(q50_ln)
            .clamp(-10.0, 20.0);
        let quick_sell_ex = q25_ln.exp();
        let fair_ex = q50_ln.exp();
        let patient_ex = q75_ln.exp();
        if fair_ex.is_finite()
            && fair_ex > 0.0
            && quick_sell_ex.is_finite()
            && quick_sell_ex > 0.0
            && patient_ex.is_finite()
            && patient_ex > 0.0
        {
            let confidence_pct =
                (((-0.55 * v3.cat_sigma.max(0.25)).exp() * 65.0).round() as u8).clamp(20, 44);
            return Some(OfflinePriceEstimate {
                quick_sell_ex: quick_sell_ex.min(fair_ex),
                fair_ex,
                patient_ex: patient_ex.max(fair_ex),
                confidence: PriceConfidence::Low,
                confidence_pct,
            });
        }
    }

    // Fallback for raw-JSON synthetic inputs without clipboard/Trade2 payload (`v3_pred == None`).
    let model = learned_metric_model()?;
    let cm = model.category_model(&target.category);
    let live_div = if rates.divine_ex.is_finite() && rates.divine_ex > 1.0 {
        rates.divine_ex
    } else {
        model.ref_divine_ex
    };
    let shift = (live_div / model.ref_divine_ex).ln();
    let x_t = target.nonlinear_features();
    let y50_raw = cm.score(&x_t) + shift;
    if !y50_raw.is_finite() {
        return None;
    }

    let prior_sigma = cm.sigma_res.max(0.25);
    let half_band = (0.6745 * prior_sigma + model.cqr_margin.max(0.0)).clamp(0.18, 1.35);
    let q50_ln = y50_raw.clamp(-10.0, 20.0);
    let q25_ln = (q50_ln - half_band).clamp(-10.0, 20.0);
    let q75_ln = (q50_ln + half_band).clamp(-10.0, 20.0);

    let quick_sell_ex = q25_ln.exp();
    let fair_ex = q50_ln.exp();
    let patient_ex = q75_ln.exp();
    if !fair_ex.is_finite()
        || fair_ex <= 0.0
        || !quick_sell_ex.is_finite()
        || quick_sell_ex <= 0.0
        || !patient_ex.is_finite()
        || patient_ex <= 0.0
    {
        return None;
    }

    // Honest offline-only confidence: clearly capped in LOW range until live comps confirm it.
    let confidence_pct = (((-0.55 * prior_sigma).exp() * 65.0).round() as u8).clamp(20, 42);
    Some(OfflinePriceEstimate {
        quick_sell_ex: quick_sell_ex.min(fair_ex),
        fair_ex,
        patient_ex: patient_ex.max(fair_ex),
        confidence: PriceConfidence::Low,
        confidence_pct,
    })
}

/// Live exchange rates normalized into Exalted Orbs.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CurrencyRates {
    pub divine_ex: f64,
    pub chaos_ex: f64,
}

impl Default for CurrencyRates {
    fn default() -> Self {
        Self {
            divine_ex: 100.0,
            chaos_ex: 3.0,
        }
    }
}

/// Normalized market listing input to the robust valuation estimator.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MarketListing {
    pub price_ex: f64,
    pub price_display: String,
    pub seller_hash: String,
    pub is_instant: bool,
    pub is_online: bool,
    pub is_afk: bool,
    pub age_hours: f64,
    pub age_label: String,
    pub features: ItemFeatures,
    pub summary: String,
    #[serde(default)]
    pub listing_url: Option<String>,
}

/// Tunable parameters for the 5-stage SOTA robust market valuation pipeline.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct EstimatorParams {
    pub fixer_ratio: f64,
    pub fixer_min_age_hours: f64,
    pub mad_floor: f64,
    pub mad_z_low: f64,
    pub mad_z_high: f64,
    pub in_person_weight: f64,
    pub afk_weight: f64,
    pub instant_age_decay: f64,
    pub in_person_age_decay: f64,
    pub sim_sigma: f64,
    pub theil_sen_min_dq: f64,
    pub theil_sen_max_slope: f64,
    pub theil_sen_max_shift: f64,
    /// Total Trade2 search matches (`live.total_matches`), used to gate loose-query comp weight
    /// (`q_gate = 1 / (1 + total_matches / 150)`) so broad 5,000-match queries never degrade `v3`.
    #[serde(default)]
    pub query_total: Option<u64>,
}

impl Default for EstimatorParams {
    fn default() -> Self {
        Self {
            fixer_ratio: 0.48,
            fixer_min_age_hours: 0.75,
            mad_floor: 0.16,
            mad_z_low: 2.5,
            mad_z_high: 3.05,
            in_person_weight: 0.65,
            afk_weight: 0.25,
            instant_age_decay: 0.12,
            in_person_age_decay: 0.05,
            sim_sigma: 0.55,
            theil_sen_min_dq: 0.08,
            theil_sen_max_slope: 2.5,
            theil_sen_max_shift: 1.25,
            query_total: None,
        }
    }
}

/// Output produced by [`estimate_market_price`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EstimatorOutput {
    pub ok: bool,
    pub quick_sell_ex: f64,
    pub fair_ex: f64,
    pub patient_ex: f64,
    pub confidence: PriceConfidence,
    pub confidence_pct: u8,
    /// Effective live comparable blend weight `lam` (`0.0..=1.0`); values `< 0.15` indicate
    /// the estimate is dominated by the offline prior rather than live Trade2 comps.
    #[serde(default)]
    pub live_weight: f64,
    pub comp_count: usize,
    pub instant_count: usize,
    pub in_person_count: usize,
    pub filtered_outliers: usize,
    pub fixer_warning: Option<String>,
    pub histogram: Vec<PriceBucket>,
    pub comps: Vec<ComparableListing>,
    #[serde(default)]
    pub sellability: Option<SellabilityInfo>,
}
