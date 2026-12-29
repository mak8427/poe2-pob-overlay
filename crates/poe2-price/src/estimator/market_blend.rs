use super::market_filter::{
    EstScratch, FilteredMarket, WeightedInlier, clean_age_hours, filter_market_listings,
};
use super::robust_stats::{
    build_price_histogram_inliers, compute_sellability_metrics_scratch,
    residual_core_theil_sen_slope_scratch, weighted_core_theil_sen_slope_scratch,
    weighted_quantiles_2, weighted_quantiles_3,
};
use super::{
    CurrencyRates, EstimatorOutput, EstimatorParams, ItemFeatures, MarketListing, format_age_hours,
    format_price_ex,
};
use poe2_core::types::{ComparableListing, PriceConfidence};

struct CompStrings {
    price_display: String,
    summary: String,
    age_label: String,
    seller_hash: String,
    base_type: String,
    listing_url: Option<String>,
}

trait ListingSource {
    fn as_slice(&self) -> &[MarketListing];
    fn extract_comp_strings(
        &mut self,
        idx: usize,
        safe_age_raw: f64,
        divine_ex: f64,
    ) -> CompStrings;
}

impl ListingSource for &[MarketListing] {
    #[inline]
    fn as_slice(&self) -> &[MarketListing] {
        self
    }

    #[inline]
    fn extract_comp_strings(
        &mut self,
        idx: usize,
        safe_age_raw: f64,
        divine_ex: f64,
    ) -> CompStrings {
        let l = &self[idx];
        let price_display = if l.price_display.trim().is_empty() {
            format_price_ex(l.price_ex, divine_ex)
        } else {
            l.price_display.clone()
        };
        let summary = if l.summary.trim().is_empty() {
            l.features.summarize()
        } else {
            l.summary.clone()
        };
        let age_label = if l.age_label.trim().is_empty() {
            format_age_hours(safe_age_raw)
        } else {
            l.age_label.clone()
        };
        CompStrings {
            price_display,
            summary,
            age_label,
            seller_hash: l.seller_hash.clone(),
            base_type: l.features.base_type.clone(),
            listing_url: l.listing_url.clone(),
        }
    }
}

impl ListingSource for &mut [MarketListing] {
    #[inline]
    fn as_slice(&self) -> &[MarketListing] {
        self
    }

    #[inline]
    fn extract_comp_strings(
        &mut self,
        idx: usize,
        safe_age_raw: f64,
        divine_ex: f64,
    ) -> CompStrings {
        let l = &mut self[idx];
        let price_display = if l.price_display.trim().is_empty() {
            format_price_ex(l.price_ex, divine_ex)
        } else {
            std::mem::take(&mut l.price_display)
        };
        // Compute fallback summary BEFORE taking `l.features.base_type` (summarize reads it!).
        let summary = if l.summary.trim().is_empty() {
            l.features.summarize()
        } else {
            std::mem::take(&mut l.summary)
        };
        let age_label = if l.age_label.trim().is_empty() {
            format_age_hours(safe_age_raw)
        } else {
            std::mem::take(&mut l.age_label)
        };
        CompStrings {
            price_display,
            summary,
            age_label,
            seller_hash: std::mem::take(&mut l.seller_hash),
            base_type: std::mem::take(&mut l.features.base_type),
            listing_url: l.listing_url.take(),
        }
    }
}

/// Runs the deterministic 6-stage SOTA robust market valuation pipeline (v0.5.1):
/// 1. Account deduplication (1 vote per `seller_hash`, median price, instant preserved)
/// 2. Learned-hedonic residualized binding anchor & asymmetric stale/AFK/spam fixer killer
/// 3. Skew-guarded 2-pass asymmetric Log-MAD with unbloated one-sided half-MAD protection
/// 4. Bounded-influence diagonal Mahalanobis RBF kernel × binding × survival weighting
///    with tight single-comp concentration cap
/// 5. Core-trimmed `[10%, 80%]` residual Theil-Sen + cross-league Divine-normalized
///    precision-adaptive Empirical-Bayes fusion + locally-scaled Split-CQR `[Q25, Q75]`
/// 6. 6-bucket price histogram + calibrated `N_eff` / log-IQR confidence score
pub fn estimate_market_price(
    target: &ItemFeatures,
    listings: &[MarketListing],
    rates: &CurrencyRates,
    params: &EstimatorParams,
) -> EstimatorOutput {
    let mut scratch = EstScratch::new();
    estimate_market_price_core(target, listings, rates, params, &mut scratch)
}

/// Runs [`estimate_market_price`] reusing caller-owned [`EstScratch`] buffers across repeated
/// calls to amortize temporary vector allocations.
pub fn estimate_market_price_with_scratch(
    target: &ItemFeatures,
    listings: &[MarketListing],
    rates: &CurrencyRates,
    params: &EstimatorParams,
    scratch: &mut EstScratch,
) -> EstimatorOutput {
    estimate_market_price_core(target, listings, rates, params, scratch)
}

/// Runs [`estimate_market_price`] taking ownership of `listings` so comparable-listing display
/// strings (`price_display`, `summary`, `age_label`, `seller_hash`, `base_type`, `listing_url`)
/// are moved into [`EstimatorOutput`] with zero `String` clones.
pub fn estimate_market_price_owned(
    target: &ItemFeatures,
    listings: Vec<MarketListing>,
    rates: &CurrencyRates,
    params: &EstimatorParams,
) -> EstimatorOutput {
    let mut scratch = EstScratch::new();
    estimate_market_price_owned_with_scratch(target, listings, rates, params, &mut scratch)
}

/// Runs [`estimate_market_price_owned`] reusing caller-owned [`EstScratch`] buffers across
/// repeated batch calls (zero listing-string clones and zero per-call scratch allocations).
pub fn estimate_market_price_owned_with_scratch(
    target: &ItemFeatures,
    mut listings: Vec<MarketListing>,
    rates: &CurrencyRates,
    params: &EstimatorParams,
    scratch: &mut EstScratch,
) -> EstimatorOutput {
    estimate_market_price_core(target, listings.as_mut_slice(), rates, params, scratch)
}

struct InlierWeightResult {
    comps_inlier: Vec<ComparableListing>,
    comps_rejected: Vec<ComparableListing>,
    instant_count: usize,
    in_person_count: usize,
}

#[allow(clippy::too_many_arguments)]
fn compute_listing_evidence_and_weight(
    ln_price: f64,
    sim_weight: f64,
    is_instant: bool,
    is_online: bool,
    is_afk: bool,
    age_hours: f64,
    use_domain_q: bool,
    dual_tier_ip_floor: bool,
    ip_floor_q75_ln: f64,
    params: &EstimatorParams,
) -> (f64, f64, f64, bool) {
    let ip_w = if !use_domain_q {
        params.in_person_weight.min(0.40)
    } else {
        params.in_person_weight
    };
    let mut w_bind = if is_instant {
        1.0
    } else if is_afk {
        params.afk_weight.min(0.45 * ip_w)
    } else if is_online {
        ip_w
    } else {
        params.afk_weight.min(0.25 * ip_w)
    };

    let age = clean_age_hours(age_hours, 96.0);
    let age_ev = clean_age_hours(age_hours, 720.0);
    let mut w_survival = if is_instant {
        let decay = if !use_domain_q {
            0.08
        } else {
            params.instant_age_decay
        };
        (-decay * age.min(72.0)).exp().max(0.06)
    } else {
        let decay = if !use_domain_q {
            0.04
        } else {
            params.in_person_age_decay
        };
        (-decay * age).exp().max(0.08)
    };

    let bind_age_evidence = if is_instant {
        (-((age_ev - 72.0).max(0.0) / 36.0)).exp()
    } else if is_online && !is_afk {
        0.75 * (-(age_ev / 48.0)).exp()
    } else {
        0.12 / (1.0 + (age_ev / 24.0).powi(2))
    };
    let bind_ceiling_evidence = if is_instant {
        1.0
    } else if is_online && !is_afk {
        0.65 / (1.0 + (age_ev / 72.0).powi(2))
    } else {
        0.10 / (1.0 + (age_ev / 24.0).powi(2))
    };
    let evidence_mass = bind_age_evidence.max(1e-9);
    let mut ceiling_mass = bind_ceiling_evidence.max(1e-9);

    // Dual-tier microstructure grounding (P-FIX):
    // Segregated upper-tier Instant dump-tab listings MUST NOT get a ~12x advantage over the
    // multi-seller lower-tier In-Person floor; active lower-tier IP offers are real ceilings.
    if dual_tier_ip_floor {
        let floor_cutoff_ln = ip_floor_q75_ln + std::f64::consts::LN_2;
        if is_instant && ln_price > floor_cutoff_ln {
            w_bind = w_bind.min(ip_w * 0.5);
            w_survival = w_survival.min(0.15);
        } else if !is_instant && is_online && !is_afk && ln_price <= floor_cutoff_ln {
            w_survival = w_survival.max(0.35);
            ceiling_mass = ceiling_mass.max(0.70);
        }
    }

    let weight = (w_bind * w_survival * sim_weight).max(1e-9);
    let is_fresh_or_instant =
        (is_instant && age_ev <= 144.0) || (is_online && !is_afk && age_ev <= 24.0);
    (weight, evidence_mass, ceiling_mass, is_fresh_or_instant)
}

fn compute_listing_similarity(
    target: &ItemFeatures,
    listing: &MarketListing,
    idx: usize,
    use_domain_q: bool,
    two_sm_sq: f64,
    two_sa_sq: f64,
    entry_d2_mahal: &[f64],
) -> (f64, f64) {
    if !use_domain_q {
        let d2 = entry_d2_mahal[idx];
        let rbf = (-(d2 + 0.04) / two_sm_sq).exp();
        (0.25 + 0.75 * rbf, (-d2 / two_sm_sq).exp())
    } else {
        let d = target.feature_distance(&listing.features);
        let rbf = (-d * d / two_sa_sq).exp();
        (0.25 + 0.75 * rbf, rbf)
    }
}

fn build_weighted_inliers_and_comps<L: ListingSource>(
    target: &ItemFeatures,
    listings: &mut L,
    rates: &CurrencyRates,
    params: &EstimatorParams,
    filtered: &FilteredMarket,
    scratch: &mut EstScratch,
) -> InlierWeightResult {
    let n_entries = scratch.entries.len();
    let sim_sigma_mahal = filtered
        .pre
        .model_opt
        .map_or(0.85, |m| m.sim_sigma)
        .max(0.25);
    let two_sm_sq = 2.0 * sim_sigma_mahal * sim_sigma_mahal;
    let sigma_arch = params.sim_sigma.max(0.15);
    let two_sa_sq = 2.0 * sigma_arch * sigma_arch;

    scratch.inliers.clear();
    let mut comps_inlier: Vec<ComparableListing> = Vec::with_capacity(n_entries);
    let mut comps_rejected: Vec<ComparableListing> = Vec::with_capacity(filtered.filtered_outliers);
    let mut instant_count = 0usize;
    let mut in_person_count = 0usize;

    for idx in 0..n_entries {
        let listing_idx = scratch.entries[idx].listing_idx;
        let rejected_reason = scratch.entries[idx].rejected_reason;
        let (
            sim_weight,
            sim_display,
            price_ex,
            is_instant,
            is_online,
            is_afk,
            age_hours,
            is_uncraftable,
        ) = {
            let l = &listings.as_slice()[listing_idx];
            let (sw, sd) = compute_listing_similarity(
                target,
                l,
                idx,
                filtered.use_domain_q,
                two_sm_sq,
                two_sa_sq,
                &scratch.entry_d2_mahal,
            );
            (
                sw,
                sd,
                l.price_ex,
                l.is_instant,
                l.is_online,
                l.is_afk,
                l.age_hours,
                l.features.is_uncraftable(),
            )
        };
        let safe_age_raw = if age_hours.is_finite() {
            age_hours.max(0.0)
        } else {
            0.0
        };
        let cs = listings.extract_comp_strings(listing_idx, safe_age_raw, rates.divine_ex);
        let comp = ComparableListing {
            price_ex,
            price_display: cs.price_display,
            similarity_pct: (sim_display * 100.0).round().clamp(1.0, 100.0) as u8,
            is_instant,
            is_afk,
            age_label: cs.age_label,
            age_hours: safe_age_raw,
            seller_hash: cs.seller_hash,
            base_type: cs.base_type,
            summary: cs.summary,
            rejected_reason: rejected_reason.map(str::to_string),
            listing_url: cs.listing_url,
        };
        if rejected_reason.is_some() {
            comps_rejected.push(comp);
            continue;
        }
        if is_instant {
            instant_count += 1;
        } else {
            in_person_count += 1;
        }
        let (weight, evidence_mass, ceiling_mass, is_fresh_or_instant) =
            compute_listing_evidence_and_weight(
                scratch.all_logs[idx],
                sim_weight,
                is_instant,
                is_online,
                is_afk,
                age_hours,
                filtered.use_domain_q,
                filtered.dual_tier_ip_floor,
                filtered.ip_floor_q75_ln,
                params,
            );
        scratch.inliers.push(WeightedInlier {
            ln_price: scratch.all_logs[idx],
            price_ex,
            weight,
            evidence_mass,
            ceiling_mass,
            quality: scratch.entry_quals[idx],
            h_score: scratch.entry_hs.get(idx).copied().unwrap_or(0.0),
            sim_display,
            is_instant,
            is_fresh_or_instant,
            is_uncraftable,
        });
        comps_inlier.push(comp);
    }

    InlierWeightResult {
        comps_inlier,
        comps_rejected,
        instant_count,
        in_person_count,
    }
}

fn apply_single_comp_concentration_cap(inliers: &mut [WeightedInlier], use_domain_q: bool) {
    let n_surv = inliers.len();
    if n_surv < 4 {
        return;
    }
    let cap_frac = if !use_domain_q {
        (1.6 / (n_surv as f64)).min(0.45)
    } else {
        (1.8 / (n_surv as f64)).min(0.45)
    };
    for _ in 0..4 {
        let mut tot_w = 0.0f64;
        let mut max_w = 0.0f64;
        for x in inliers.iter() {
            tot_w += x.weight;
            if x.weight > max_w {
                max_w = x.weight;
            }
        }
        let cap = cap_frac * tot_w;
        if max_w <= cap * 1.001 {
            break;
        }
        for x in inliers.iter_mut() {
            if x.weight > cap {
                x.weight = cap;
            }
        }
    }
}

fn is_low_ilvl_ood_floor_target(
    target: &ItemFeatures,
    raw_price_iqr: f64,
    raw_price_q50_ln: f64,
) -> bool {
    target.ilvl > 0
        && target.ilvl < 55
        && !target.is_unique
        && target.plus_skills < 3.0
        && target.move_speed < 30.0
        && raw_price_iqr <= 0.75
        && raw_price_q50_ln <= 5.0_f64.ln()
}

fn compute_model_hedonic_beta(
    target: &ItemFeatures,
    filtered: &FilteredMarket,
    raw_price_q50_ln: f64,
    raw_price_iqr: f64,
    scratch: &mut EstScratch,
) -> f64 {
    let n_surv = scratch.inliers.len();
    let mut beta_use = if filtered.ts_shrink_model > 1e-9 && n_surv >= 5 {
        scratch.f_a.clear();
        scratch.f_b.clear();
        for x in &scratch.inliers {
            scratch.f_a.push(x.ln_price);
            scratch.f_b.push(x.h_score);
        }
        match residual_core_theil_sen_slope_scratch(
            &scratch.f_a,
            &scratch.f_b,
            0.08,
            0.80,
            &mut scratch.order,
            &mut scratch.pairs,
        ) {
            Some(raw_ts) => ((1.0 - filtered.ts_shrink_model) * 1.0
                + filtered.ts_shrink_model * raw_ts)
                .clamp(0.35, 1.45),
            None => 1.0,
        }
    } else {
        1.0
    };

    let low_ilvl_ood_floor = is_low_ilvl_ood_floor_target(target, raw_price_iqr, raw_price_q50_ln);
    let floor_prior_ok = (filtered.pre.h_prior_target <= 25.0_f64.ln()
        && filtered.pre.h_target <= 25.0_f64.ln())
        || low_ilvl_ood_floor;
    let target_uncraftable = target.is_uncraftable();
    if n_surv >= 4
        && raw_price_iqr < 0.35
        && raw_price_q50_ln <= 2.5_f64.ln()
        && raw_price_q50_ln <= filtered.pre.h_prior_target + 0.25
    {
        scratch.pairs.clear();
        let mut n_ml_floor = 0usize;
        let mut n_ml_inst_floor = 0usize;
        let mut n_dom_floor = 0usize;
        let mut n_dom_inst_floor = 0usize;
        for x in &scratch.inliers {
            scratch.pairs.push((x.h_score, x.weight));
            if x.ln_price <= raw_price_q50_ln + 0.35 {
                let dom_eq_better = floor_prior_ok
                    && filtered.pre.target_q >= 0.25
                    && (!x.is_uncraftable || target_uncraftable)
                    && x.quality >= filtered.pre.target_q - 0.05
                    && (low_ilvl_ood_floor || x.h_score >= filtered.pre.h_target - 1.50);
                if x.h_score >= filtered.pre.h_target - 0.65 {
                    n_ml_floor += 1;
                }
                if x.h_score >= filtered.pre.h_target - 0.65 || dom_eq_better {
                    n_dom_floor += 1;
                }
                if x.is_instant && x.h_score >= filtered.pre.h_target - 0.85 {
                    n_ml_inst_floor += 1;
                }
                if x.is_instant && (x.h_score >= filtered.pre.h_target - 0.85 || dom_eq_better) {
                    n_dom_inst_floor += 1;
                }
            }
        }
        scratch.pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
        let (h_q25, h_q75) = weighted_quantiles_2(&scratch.pairs, 0.25, 0.75);
        let h_iqr = (h_q75 - h_q25).max(0.0);
        let ml_confirmed_floor = n_ml_floor >= 3 || n_ml_inst_floor >= 2;
        let dom_confirmed_floor = floor_prior_ok && (n_dom_floor >= 3 || n_dom_inst_floor >= 2);
        let is_tight_1ex_floor = raw_price_q50_ln <= 1.5_f64.ln()
            && raw_price_iqr <= 0.10
            && (ml_confirmed_floor || dom_confirmed_floor);
        if ((floor_prior_ok || ml_confirmed_floor) && h_iqr >= 0.40) || is_tight_1ex_floor {
            beta_use *= (raw_price_iqr / 0.35).clamp(0.0, 1.0);
        }
    }
    beta_use
}

fn populate_hedonic_adjusted_pairs(
    target: &ItemFeatures,
    filtered: &FilteredMarket,
    params: &EstimatorParams,
    raw_price_q50_ln: f64,
    raw_price_iqr: f64,
    scratch: &mut EstScratch,
) {
    let n_surv = scratch.inliers.len();
    if !filtered.use_domain_q {
        let beta_use =
            compute_model_hedonic_beta(target, filtered, raw_price_q50_ln, raw_price_iqr, scratch);
        scratch.pairs.clear();
        let hedonic_clamp = if filtered.pre.use_v3_hedonic {
            4.0
        } else {
            2.5
        };
        for x in &scratch.inliers {
            let adj = x.ln_price
                + beta_use
                    * (filtered.pre.h_target - x.h_score).clamp(-hedonic_clamp, hedonic_clamp);
            scratch.pairs.push((adj, x.weight));
        }
    } else if !filtered.pre.use_rare_prior {
        scratch.pairs.clear();
        for x in &scratch.inliers {
            scratch.pairs.push((x.ln_price, x.weight));
        }
    } else {
        let beta = if n_surv >= 5 && filtered.pre.max_slope_cap > 0.0 {
            scratch.f_a.clear();
            scratch.f_b.clear();
            scratch.f_c.clear();
            for x in &scratch.inliers {
                scratch.f_a.push(x.ln_price);
                scratch.f_b.push(x.quality);
                scratch.f_c.push(x.weight);
            }
            weighted_core_theil_sen_slope_scratch(
                &scratch.f_a,
                &scratch.f_b,
                &scratch.f_c,
                params.theil_sen_min_dq.max(0.01),
                filtered.pre.max_slope_cap,
                0.80,
                &mut scratch.order,
                &mut scratch.slopes,
                &mut scratch.pairs,
            )
        } else {
            0.0
        };
        let dq_clamp = params.theil_sen_max_shift.abs().max(0.45);
        scratch.pairs.clear();
        for x in &scratch.inliers {
            let adj = if beta > 1e-9 {
                x.ln_price + beta * (filtered.pre.target_q - x.quality).clamp(-dq_clamp, dq_clamp)
            } else {
                x.ln_price
            };
            scratch.pairs.push((adj, x.weight));
        }
    }
    scratch.pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
}

struct ComparabilityStats {
    is_commodity_floor: bool,
    q_gate: f64,
    n_comp_at_floor: usize,
    w_dom_substitutes: f64,
}

fn compute_comparability_and_floor_stats(
    target: &ItemFeatures,
    filtered: &FilteredMarket,
    params: &EstimatorParams,
    inliers: &[WeightedInlier],
    sum_w: f64,
    raw_price_q50_ln: f64,
    raw_price_iqr: f64,
) -> ComparabilityStats {
    let n_surv = inliers.len();
    let sum_w_safe = sum_w.max(1e-9);
    let low_ilvl_ood_floor = is_low_ilvl_ood_floor_target(target, raw_price_iqr, raw_price_q50_ln);
    let floor_prior_ok = (filtered.pre.h_prior_target <= 25.0_f64.ln()
        && filtered.pre.h_target <= 25.0_f64.ln())
        || low_ilvl_ood_floor;
    let target_uncraftable = target.is_uncraftable();
    let mut n_comp_or_better = 0usize;
    let mut w_comp_or_better = 0.0f64;
    let mut n_ml_at_floor = 0usize;
    let mut n_comp_at_floor = 0usize;
    let mut n_inst_comp = 0usize;
    let mut w_inst_comp = 0.0f64;
    let mut n_ml_inst_at_floor = 0usize;
    let mut n_inst_comp_at_floor = 0usize;
    let mut w_dom_substitutes = 0.0f64;

    for x in inliers {
        let at_floor = x.ln_price <= raw_price_q50_ln + 0.35;
        let dom_equal_or_better = floor_prior_ok
            && filtered.pre.target_q >= 0.25
            && (!x.is_uncraftable || target_uncraftable)
            && x.quality >= filtered.pre.target_q - 0.05
            && (low_ilvl_ood_floor || x.h_score >= filtered.pre.h_target - 1.50);
        let two_sided_match =
            (x.h_score - filtered.pre.h_target).abs() <= 1.25 || x.sim_display >= 0.45;
        let ceiling_substitute = x.h_score >= filtered.pre.h_target - 0.65
            && x.ln_price <= filtered.pre.h_prior_target + 0.35;
        if two_sided_match || ceiling_substitute {
            n_comp_or_better += 1;
            w_comp_or_better += x.weight;
        }
        if at_floor && x.h_score >= filtered.pre.h_target - 0.65 {
            n_ml_at_floor += 1;
        }
        if at_floor && (x.h_score >= filtered.pre.h_target - 0.65 || dom_equal_or_better) {
            n_comp_at_floor += 1;
            w_dom_substitutes += if filtered.dual_tier_ip_floor {
                x.ceiling_mass
            } else {
                x.weight
            };
        }
        let two_sided_inst =
            (x.h_score - filtered.pre.h_target).abs() <= 1.40 || x.sim_display >= 0.35;
        let ceiling_inst = x.h_score >= filtered.pre.h_target - 0.85
            && x.ln_price <= filtered.pre.h_prior_target + 0.35;
        if x.is_instant && (two_sided_inst || ceiling_inst) {
            n_inst_comp += 1;
            w_inst_comp += x.weight;
        }
        if x.is_instant && at_floor && x.h_score >= filtered.pre.h_target - 0.85 {
            n_ml_inst_at_floor += 1;
        }
        if x.is_instant
            && at_floor
            && (x.h_score >= filtered.pre.h_target - 0.85 || dom_equal_or_better)
        {
            n_inst_comp_at_floor += 1;
        }
    }

    let comp_weight_share = (w_comp_or_better / sum_w_safe).clamp(0.0, 1.0);
    let inst_comp_weight_share = (w_inst_comp / sum_w_safe).clamp(0.0, 1.0);
    let is_commodity_floor = n_surv >= 5
        && raw_price_iqr <= 0.35
        && raw_price_q50_ln <= 2.5_f64.ln()
        && raw_price_q50_ln <= filtered.pre.h_prior_target + 0.25
        && ((n_ml_at_floor >= 3 || n_ml_inst_at_floor >= 2)
            || (floor_prior_ok && (n_comp_at_floor >= 3 || n_inst_comp_at_floor >= 2)));
    let q_gate = if is_commodity_floor
        || (n_comp_or_better >= 4 && comp_weight_share >= 0.50)
        || (n_inst_comp >= 2 && inst_comp_weight_share >= 0.50)
    {
        1.0
    } else {
        let base_q = params
            .query_total
            .map_or(1.0, |qt| 1.0 / (1.0 + (qt as f64) / 150.0));
        let share_boost = comp_weight_share
            .max(inst_comp_weight_share)
            .min((n_comp_or_better.max(n_inst_comp) as f64 / 4.0).clamp(0.0, 1.0));
        base_q.max(share_boost)
    };
    ComparabilityStats {
        is_commodity_floor,
        q_gate,
        n_comp_at_floor,
        w_dom_substitutes,
    }
}

#[allow(clippy::too_many_arguments)]
fn compute_split_cqr_interval(
    y50: f64,
    q50_live_ln: f64,
    raw_q25_ln: f64,
    raw_q75_ln: f64,
    infl: f64,
    lam: f64,
    comp_sig: f64,
    filtered: &FilteredMarket,
    model_cqr_margin: f64,
    model_iqr_blend: f64,
) -> (f64, f64) {
    let half_lo_live = (q50_live_ln - raw_q25_ln).max(0.05) * infl;
    let half_hi_live = (raw_q75_ln - q50_live_ln).max(0.05) * infl;
    let (half_prior_lo, half_prior_hi, cqr_extra) = if let Some(v3_t) = filtered.pre.v3_target_opt {
        (
            (v3_t.q50_ln - v3_t.q25_ln).max(0.10),
            (v3_t.q75_ln - v3_t.q50_ln).max(0.10),
            0.0,
        )
    } else {
        let hp = 0.6745 * filtered.pre.prior_sigma;
        let scale_cqr = (comp_sig / filtered.pre.prior_sigma.max(0.25)).clamp(0.15, 1.0);
        (hp, hp, model_cqr_margin * scale_cqr)
    };
    let iqr_w = if filtered.pre.use_v3_hedonic {
        lam * lam
    } else {
        model_iqr_blend.max(lam * lam)
    };
    let s_lo = (iqr_w * half_lo_live + (1.0 - iqr_w) * half_prior_lo + cqr_extra).max(0.04);
    let s_hi = (iqr_w * half_hi_live + (1.0 - iqr_w) * half_prior_hi + cqr_extra).max(0.04);
    (y50 - s_lo, y50 + s_hi)
}

#[allow(clippy::too_many_arguments)]
fn blend_model_prior_and_live_comps(
    target: &ItemFeatures,
    filtered: &FilteredMarket,
    params: &EstimatorParams,
    inliers: &[WeightedInlier],
    raw_price_q50_ln: f64,
    raw_price_iqr: f64,
    raw_q25_ln: f64,
    q50_live_ln: f64,
    raw_q75_ln: f64,
) -> (f64, f64, f64, f64, f64) {
    let n_surv = inliers.len();
    let (mut sum_w, mut sum_w2, mut sum_ev, mut sum_ceil, mut sum_ev_fresh) =
        (0.0f64, 0.0f64, 0.0f64, 0.0f64, 0.0f64);
    for x in inliers {
        sum_w += x.weight;
        sum_w2 += x.weight * x.weight;
        sum_ev += x.evidence_mass;
        sum_ceil += x.ceiling_mass;
        if x.is_fresh_or_instant {
            sum_ev_fresh += x.evidence_mass;
        }
    }
    let n_eff_kish = if sum_w2 > 0.0 {
        (sum_w * sum_w) / sum_w2
    } else {
        0.0
    };
    let infl = (1.0 + 1.0 / n_eff_kish.max(2.0)).sqrt();

    let (false, Some(model)) = (filtered.use_domain_q, filtered.pre.model_opt) else {
        let min_half = if n_surv <= 1 { 0.22 } else { 0.0 };
        let q25 = q50_live_ln - (infl * (q50_live_ln - raw_q25_ln)).max(min_half);
        let q75 = q50_live_ln + (infl * (raw_q75_ln - q50_live_ln)).max(min_half);
        return (q25, q50_live_ln, q75, 1.0, n_eff_kish);
    };

    let stats = compute_comparability_and_floor_stats(
        target,
        filtered,
        params,
        inliers,
        sum_w,
        raw_price_q50_ln,
        raw_price_iqr,
    );
    let live_below_prior = q50_live_ln <= filtered.pre.h_prior_target + 0.25;
    let (n_evidence, n_gate_mass) = if stats.is_commodity_floor && live_below_prior {
        (n_eff_kish, n_eff_kish)
    } else if live_below_prior {
        let m = n_eff_kish.min(sum_ceil);
        (m, m)
    } else {
        (n_eff_kish.min(sum_ev), n_eff_kish.min(sum_ev_fresh))
    };

    let comp_sig_emp = if n_surv >= 2 {
        ((raw_q75_ln - raw_q25_ln) / 1.349).max(0.18)
    } else {
        filtered.pre.prior_sigma.max(0.25)
    };
    let nu0 = (0.40 / n_evidence.max(0.20)).min(2.0);
    let comp_sig = ((n_evidence * comp_sig_emp * comp_sig_emp
        + nu0 * filtered.pre.prior_sigma * filtered.pre.prior_sigma)
        / (n_evidence + nu0))
        .sqrt()
        .max(0.18);

    let lam_raw = if target.is_unique {
        1.0
    } else if n_evidence <= 1e-6 {
        0.0
    } else if n_surv == 1 {
        let s1 = inliers[0].sim_display.clamp(0.05, 1.0);
        if inliers[0].is_instant && (live_below_prior || inliers[0].is_fresh_or_instant) {
            (0.45 * n_gate_mass * s1).clamp(0.0, 0.48)
        } else {
            (0.15 * n_gate_mass * s1).clamp(0.0, 0.15)
        }
    } else {
        let se_live = comp_sig / n_evidence.max(0.5).sqrt();
        let z_shift = (q50_live_ln - filtered.pre.h_prior_target).abs()
            / (filtered.pre.prior_sigma * filtered.pre.prior_sigma + se_live * se_live).sqrt();
        let gate = ((n_gate_mass - 1.5) / 2.5).clamp(0.0, 1.0) * stats.q_gate;
        let tightness = 1.0 / (1.0 + (comp_sig / 0.70).powi(2));
        let tau_eff = filtered.pre.prior_sigma
            * (1.0 + gate * tightness * model.kappa_shift * z_shift * z_shift).sqrt();
        n_evidence / (n_evidence + model.prior_c * (comp_sig / tau_eff.max(0.20)).powi(2))
    };
    let lam = if target.is_unique {
        1.0
    } else {
        (lam_raw * stats.q_gate).clamp(0.0, 1.0)
    };

    let mut y50 = (1.0 - lam) * filtered.pre.h_prior_target + lam * q50_live_ln;
    let eff_sub_mass = if stats.is_commodity_floor {
        stats.n_comp_at_floor as f64
    } else {
        stats.w_dom_substitutes
    };
    if !target.is_unique
        && stats.n_comp_at_floor >= 3
        && eff_sub_mass >= 2.5
        && raw_price_q50_ln < y50 - 0.15
    {
        let pull = ((eff_sub_mass - 2.0) / 4.0).clamp(0.0, 0.85);
        y50 = y50 * (1.0 - pull) + (raw_price_q50_ln + 0.15) * pull;
    }

    let (q25_ln, q75_ln) = compute_split_cqr_interval(
        y50,
        q50_live_ln,
        raw_q25_ln,
        raw_q75_ln,
        infl,
        lam,
        comp_sig,
        filtered,
        model.cqr_margin,
        model.iqr_blend,
    );
    (q25_ln, y50, q75_ln, lam, n_evidence)
}

fn compute_calibrated_confidence(
    n_eff: f64,
    log_iqr: f64,
    instant_count: usize,
    effective_live_lam: f64,
    n_surv: usize,
) -> (PriceConfidence, u8) {
    let s_n = 1.0 - (-n_eff / 6.0).exp();
    let s_spread = (-0.85 * log_iqr).exp();
    let s_inst = if instant_count >= 3 {
        1.0
    } else if instant_count >= 1 {
        0.85
    } else {
        0.72
    };
    let mut conf_raw = (0.55 * s_n + 0.35 * s_spread + 0.10 * s_inst) * 100.0;
    if effective_live_lam < 0.50 {
        let w = (effective_live_lam / 0.50).clamp(0.0, 1.0);
        conf_raw = conf_raw.min(w * conf_raw + (1.0 - w) * 35.0);
    }
    if n_surv == 1 {
        conf_raw = conf_raw.min(40.0);
    } else if n_surv == 2 {
        conf_raw = conf_raw.min(58.0);
    }
    let confidence_pct = conf_raw.round().clamp(5.0, 98.0) as u8;
    let confidence = if confidence_pct >= 72 {
        PriceConfidence::High
    } else if confidence_pct >= 45 {
        PriceConfidence::Medium
    } else {
        PriceConfidence::Low
    };
    (confidence, confidence_pct)
}

fn failed_estimator_output(
    filtered_outliers: usize,
    fixer_warning: Option<String>,
    comps: Vec<ComparableListing>,
) -> EstimatorOutput {
    EstimatorOutput {
        ok: false,
        confidence: PriceConfidence::Low,
        confidence_pct: 0,
        filtered_outliers,
        fixer_warning,
        comps,
        ..Default::default()
    }
}

#[allow(clippy::too_many_arguments)]
fn finalize_estimator_output(
    target: &ItemFeatures,
    filtered: FilteredMarket,
    rates: &CurrencyRates,
    params: &EstimatorParams,
    scratch: &mut EstScratch,
    inlier_res: InlierWeightResult,
    q25_ln: f64,
    q50_ln: f64,
    q75_ln: f64,
    effective_live_lam: f64,
    n_eff: f64,
) -> EstimatorOutput {
    let InlierWeightResult {
        mut comps_inlier,
        mut comps_rejected,
        instant_count,
        in_person_count,
    } = inlier_res;
    if !q25_ln.is_finite() || !q50_ln.is_finite() || !q75_ln.is_finite() {
        return failed_estimator_output(
            filtered.filtered_outliers,
            filtered.fixer_warning,
            comps_rejected,
        );
    }
    let q50_ln = q50_ln.clamp(-10.0, 20.0);
    let q25_ln = q25_ln.min(q50_ln).clamp(-10.0, 20.0);
    let q75_ln = q75_ln.max(q50_ln).clamp(-10.0, 20.0);
    let (quick_sell_ex, fair_ex, patient_ex) = (q25_ln.exp(), q50_ln.exp(), q75_ln.exp());
    if !fair_ex.is_finite()
        || fair_ex <= 0.0
        || !quick_sell_ex.is_finite()
        || !patient_ex.is_finite()
    {
        return failed_estimator_output(
            filtered.filtered_outliers,
            filtered.fixer_warning,
            comps_rejected,
        );
    }

    let n_surv = scratch.inliers.len();
    let histogram = build_price_histogram_inliers(&scratch.inliers, rates.divine_ex);
    let (confidence, confidence_pct) = compute_calibrated_confidence(
        n_eff,
        (q75_ln - q25_ln).max(0.0),
        instant_count,
        effective_live_lam,
        n_surv,
    );
    let sellability = if effective_live_lam >= 0.15 {
        compute_sellability_metrics_scratch(
            &scratch.inliers,
            &comps_inlier,
            target,
            filtered.pre.h_target,
            filtered.pre.target_q,
            filtered.use_domain_q,
            fair_ex,
            patient_ex,
            params.query_total.unwrap_or(n_surv as u64),
            &mut scratch.idx_a,
            &mut scratch.sort_buf,
            &mut scratch.f_a,
        )
    } else {
        None
    };

    comps_inlier.sort_by(|a, b| a.price_ex.total_cmp(&b.price_ex));
    comps_rejected.sort_by(|a, b| a.price_ex.total_cmp(&b.price_ex));
    comps_inlier.extend(comps_rejected);
    EstimatorOutput {
        ok: true,
        quick_sell_ex,
        fair_ex,
        patient_ex,
        confidence,
        confidence_pct,
        live_weight: effective_live_lam,
        comp_count: n_surv,
        instant_count,
        in_person_count,
        filtered_outliers: filtered.filtered_outliers,
        fixer_warning: filtered.fixer_warning,
        histogram,
        comps: comps_inlier,
        sellability,
    }
}

fn estimate_market_price_core<L: ListingSource>(
    target: &ItemFeatures,
    mut listings: L,
    rates: &CurrencyRates,
    params: &EstimatorParams,
    scratch: &mut EstScratch,
) -> EstimatorOutput {
    let Some(filtered) =
        filter_market_listings(target, listings.as_slice(), rates, params, scratch)
    else {
        return failed_estimator_output(0, None, Vec::new());
    };

    let inlier_res =
        build_weighted_inliers_and_comps(target, &mut listings, rates, params, &filtered, scratch);
    if scratch.inliers.is_empty() {
        return failed_estimator_output(
            filtered.filtered_outliers,
            filtered.fixer_warning,
            inlier_res.comps_rejected,
        );
    }

    apply_single_comp_concentration_cap(&mut scratch.inliers, filtered.use_domain_q);
    scratch.pairs.clear();
    for x in &scratch.inliers {
        scratch.pairs.push((x.ln_price, x.weight));
    }
    scratch.pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
    let (raw_price_q25_ln, raw_price_q50_ln, raw_price_q75_ln) =
        weighted_quantiles_3(&scratch.pairs, 0.25, 0.50, 0.75);
    let raw_price_iqr = (raw_price_q75_ln - raw_price_q25_ln).max(0.0);

    populate_hedonic_adjusted_pairs(
        target,
        &filtered,
        params,
        raw_price_q50_ln,
        raw_price_iqr,
        scratch,
    );
    let (raw_q25_ln, q50_live_ln, raw_q75_ln) =
        weighted_quantiles_3(&scratch.pairs, 0.25, 0.50, 0.75);
    let (q25_ln, q50_ln, q75_ln, effective_live_lam, n_eff) = blend_model_prior_and_live_comps(
        target,
        &filtered,
        params,
        &scratch.inliers,
        raw_price_q50_ln,
        raw_price_iqr,
        raw_q25_ln,
        q50_live_ln,
        raw_q75_ln,
    );
    finalize_estimator_output(
        target,
        filtered,
        rates,
        params,
        scratch,
        inlier_res,
        q25_ln,
        q50_ln,
        q75_ln,
        effective_live_lam,
        n_eff,
    )
}
