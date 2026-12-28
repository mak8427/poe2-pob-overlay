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
        return EstimatorOutput {
            ok: false,
            confidence: PriceConfidence::Low,
            confidence_pct: 0,
            ..Default::default()
        };
    };

    let FilteredMarket {
        pre,
        use_domain_q,
        ts_shrink_model,
        filtered_outliers,
        fixer_warning,
    } = filtered;

    let n_entries = scratch.entries.len();

    // -------------------------------------------------------------------------
    // Stage 4: Bounded-Influence Mahalanobis RBF Kernel × Binding × Survival Weights
    // -------------------------------------------------------------------------
    let sim_sigma_mahal = pre.model_opt.map_or(0.85, |m| m.sim_sigma).max(0.25);
    let two_sm_sq = 2.0 * sim_sigma_mahal * sim_sigma_mahal;
    let sigma_arch = params.sim_sigma.max(0.15);
    let two_sa_sq = 2.0 * sigma_arch * sigma_arch;

    scratch.inliers.clear();
    let mut comps_inlier: Vec<ComparableListing> = Vec::with_capacity(n_entries);
    let mut comps_rejected: Vec<ComparableListing> = Vec::with_capacity(filtered_outliers);
    let mut instant_count = 0usize;
    let mut in_person_count = 0usize;

    for idx in 0..n_entries {
        let listing_idx = scratch.entries[idx].listing_idx;
        let rejected_reason = scratch.entries[idx].rejected_reason;

        // Read scalar listing metadata & compute similarity BEFORE moving strings out in the owned path.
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
            let (sw, sd) = if !use_domain_q {
                let d2 = scratch.entry_d2_mahal[idx];
                let rbf = (-(d2 + 0.04) / two_sm_sq).exp();
                // Bounded-influence kernel: 0.25 + 0.75 * exp(-(d_M^2 + 0.04) / (2 * sigma^2))
                // prevents cloned-feature fresh snipes (Attack C) from hijacking weight!
                (0.25 + 0.75 * rbf, (-d2 / two_sm_sq).exp())
            } else {
                let d = target.feature_distance(&l.features);
                let rbf = (-d * d / two_sa_sq).exp();
                // Hardened fallback bounded RBF floor (0.25) so cloned-feature snipes cannot hijack weight
                (0.25 + 0.75 * rbf, rbf)
            };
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
        let similarity_pct = (sim_display * 100.0).round().clamp(1.0, 100.0) as u8;
        let safe_age_raw = if age_hours.is_finite() {
            age_hours.max(0.0)
        } else {
            0.0
        };
        let CompStrings {
            price_display,
            summary,
            age_label,
            seller_hash,
            base_type,
            listing_url,
        } = listings.extract_comp_strings(listing_idx, safe_age_raw, rates.divine_ex);

        let comp = ComparableListing {
            price_ex,
            price_display,
            similarity_pct,
            is_instant,
            is_afk,
            age_label,
            age_hours: safe_age_raw,
            seller_hash,
            base_type,
            summary,
            rejected_reason: rejected_reason.map(str::to_string),
            listing_url,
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

        let ip_w = if !use_domain_q {
            params.in_person_weight.min(0.40)
        } else {
            params.in_person_weight
        };
        let w_bind = if is_instant {
            1.0
        } else if is_afk {
            params.afk_weight.min(0.45 * ip_w)
        } else if is_online {
            ip_w
        } else {
            params.afk_weight.min(0.25 * ip_w)
        };

        // Keep 96h cap strictly for relative `w_survival`; use uncapped `age_ev` (720h) for
        // evidence decay and freshness gating so 10–15d stale dump tabs decay cleanly.
        let age = clean_age_hours(age_hours, 96.0);
        let age_ev = clean_age_hours(age_hours, 720.0);
        let w_survival = if is_instant {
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

        let weight = (w_bind * w_survival * sim_weight).max(1e-9);
        // No-arbitrage asymmetric evidence mass (separate from sharp relative ranking `weight`):
        // - `evidence_mass` (for upward pulls above prior): fresh Instant Buyout listings (<= 72h)
        //   carry full evidence (`1.0`), decaying exponentially once stale (> 3d: `0.51` at 4d,
        //   `0.26` at 5d, `0.009` at 10d) because an Instant Buyout sitting unsold for 10+ days
        //   at an inflated ask is strong proof that nobody is paying that price.
        // - `ceiling_mass` (for downward ceilings below prior): a binding Instant Buyout sitting
        //   unsold at a *lower* price is buyable right now — age does not erase an available
        //   substitute ceiling! (Offline/AFK listings still carry tiny ceiling mass.)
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
        let ceiling_mass = bind_ceiling_evidence.max(1e-9);
        // Only treat fresh/recent binding listings (Instant <= 144h or fresh online non-AFK <= 24h)
        // as active upward consensus so 10–15d stale dump-tab listings cannot override priors upward.
        let is_fresh_or_instant =
            (is_instant && age_ev <= 144.0) || (is_online && !is_afk && age_ev <= 24.0);

        scratch.inliers.push(WeightedInlier {
            ln_price: scratch.all_logs[idx],
            price_ex,
            weight,
            evidence_mass,
            ceiling_mass,
            quality: scratch.entry_quals[idx],
            h_score: if scratch.entry_hs.is_empty() {
                0.0
            } else {
                scratch.entry_hs[idx]
            },
            sim_display,
            is_instant,
            is_fresh_or_instant,
            is_uncraftable,
        });
        comps_inlier.push(comp);
    }

    if scratch.inliers.is_empty() {
        return EstimatorOutput {
            ok: false,
            confidence: PriceConfidence::Low,
            confidence_pct: 0,
            filtered_outliers,
            fixer_warning,
            comps: comps_rejected,
            ..Default::default()
        };
    }

    // Pigeonhole-safe single-comp concentration cap: guarantees `cap_frac > 1.0 / n_surv`
    // for all `n_surv >= 4` so weights are never flattened for n = 4..7 while crushing Attack C!
    let n_surv = scratch.inliers.len();
    if n_surv >= 4 {
        let cap_frac = if !use_domain_q {
            (1.6 / (n_surv as f64)).min(0.45)
        } else {
            (1.8 / (n_surv as f64)).min(0.45)
        };
        for _ in 0..4 {
            let mut tot_w = 0.0f64;
            let mut max_w = 0.0f64;
            for x in &scratch.inliers {
                tot_w += x.weight;
                if x.weight > max_w {
                    max_w = x.weight;
                }
            }
            let cap = cap_frac * tot_w;
            if max_w <= cap * 1.001 {
                break;
            }
            for x in &mut scratch.inliers {
                if x.weight > cap {
                    x.weight = cap;
                }
            }
        }
    }

    // Compute raw (unadjusted) inlier price median & IQR so flat commodity floors (e.g. 15 comps
    // all at 0.99-1.00 Ex) don't fabricate fake hedonic spread or get discarded by loose-query
    // gating, while high round-price non-floor pools keep full hedonic adjustment.
    scratch.pairs.clear();
    for x in &scratch.inliers {
        scratch.pairs.push((x.ln_price, x.weight));
    }
    scratch.pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
    let (raw_price_q25_ln, raw_price_q50_ln, raw_price_q75_ln) =
        weighted_quantiles_3(&scratch.pairs, 0.25, 0.50, 0.75);
    let raw_price_iqr = (raw_price_q75_ln - raw_price_q25_ln).max(0.0);

    // -------------------------------------------------------------------------
    // Stage 5: Core-Trimmed [10%, 80%] Residual Theil-Sen + Precision-Adaptive
    //          Empirical-Bayes Fusion + Locally-Scaled Split-CQR [Q25, Q75]
    // -------------------------------------------------------------------------
    if !use_domain_q {
        let mut beta_use = if ts_shrink_model > 1e-9 && n_surv >= 5 {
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
                Some(raw_ts) => {
                    ((1.0 - ts_shrink_model) * 1.0 + ts_shrink_model * raw_ts).clamp(0.35, 1.45)
                }
                None => 1.0,
            }
        } else {
            1.0
        };
        let low_ilvl_ood_floor = target.ilvl > 0
            && target.ilvl < 55
            && !target.is_unique
            && target.plus_skills < 3.0
            && target.move_speed < 30.0
            && raw_price_iqr <= 0.75
            && raw_price_q50_ln <= 5.0_f64.ln();
        let floor_prior_ok = (pre.h_prior_target <= 25.0_f64.ln() && pre.h_target <= 25.0_f64.ln())
            || low_ilvl_ood_floor;
        let target_uncraftable = target.is_uncraftable();
        if n_surv >= 4
            && raw_price_iqr < 0.35
            && raw_price_q50_ln <= 2.5_f64.ln()
            && raw_price_q50_ln <= pre.h_prior_target + 0.25
        {
            // Only damp hedonic extrapolation on a genuine low-price flat floor:
            // - Always allow when ML itself confirms equal-or-better comps (`>= h_target - 0.65`)
            //   sit at the `<= 2.5 Ex` floor, OR
            // - When `floor_prior_ok` (`<= 25 Ex` or low-iLv < 55 leveling gear with OOD ML prior),
            //   also allow domain-verified equal-or-better comps.
            // Never damp on round-price non-floor pools (e.g. 5 comps at 1 Div) or on high-value
            // items facing weak junk comps!
            scratch.pairs.clear();
            let mut n_ml_floor = 0usize;
            let mut n_ml_inst_floor = 0usize;
            let mut n_dom_floor = 0usize;
            let mut n_dom_inst_floor = 0usize;
            for x in &scratch.inliers {
                scratch.pairs.push((x.h_score, x.weight));
                if x.ln_price <= raw_price_q50_ln + 0.35 {
                    let dom_eq_better = floor_prior_ok
                        && pre.target_q >= 0.25
                        && (!x.is_uncraftable || target_uncraftable)
                        && x.quality >= pre.target_q - 0.05
                        && (low_ilvl_ood_floor || x.h_score >= pre.h_target - 1.50);
                    if x.h_score >= pre.h_target - 0.65 {
                        n_ml_floor += 1;
                    }
                    if x.h_score >= pre.h_target - 0.65 || dom_eq_better {
                        n_dom_floor += 1;
                    }
                    if x.is_instant && x.h_score >= pre.h_target - 0.85 {
                        n_ml_inst_floor += 1;
                    }
                    if x.is_instant && (x.h_score >= pre.h_target - 0.85 || dom_eq_better) {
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
        scratch.pairs.clear();
        let hedonic_clamp = if pre.use_v3_hedonic { 4.0 } else { 2.5 };
        for x in &scratch.inliers {
            let adj = x.ln_price
                + beta_use * (pre.h_target - x.h_score).clamp(-hedonic_clamp, hedonic_clamp);
            scratch.pairs.push((adj, x.weight));
        }
    } else if !pre.use_rare_prior {
        // Uniques, Unidentified items, and non-equipment (Waystones, Tablets, Flasks, Gems)
        // must not run Rare equipment quality extrapolation.
        scratch.pairs.clear();
        for x in &scratch.inliers {
            scratch.pairs.push((x.ln_price, x.weight));
        }
    } else {
        let beta = if n_surv >= 5 && pre.max_slope_cap > 0.0 {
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
                pre.max_slope_cap,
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
                x.ln_price + beta * (pre.target_q - x.quality).clamp(-dq_clamp, dq_clamp)
            } else {
                x.ln_price
            };
            scratch.pairs.push((adj, x.weight));
        }
    }
    scratch.pairs.sort_by(|a, b| a.0.total_cmp(&b.0));

    let (raw_q25_ln, q50_live_ln, raw_q75_ln) =
        weighted_quantiles_3(&scratch.pairs, 0.25, 0.50, 0.75);

    let mut sum_w = 0.0f64;
    let mut sum_w2 = 0.0f64;
    let mut sum_evidence = 0.0f64;
    let mut sum_ceiling = 0.0f64;
    let mut sum_evidence_fresh = 0.0f64;
    for x in &scratch.inliers {
        sum_w += x.weight;
        sum_w2 += x.weight * x.weight;
        sum_evidence += x.evidence_mass;
        sum_ceiling += x.ceiling_mass;
        if x.is_fresh_or_instant {
            sum_evidence_fresh += x.evidence_mass;
        }
    }
    let n_eff_kish = if sum_w2 > 0.0 {
        (sum_w * sum_w) / sum_w2
    } else {
        0.0
    };
    // Ground-up effective evidence mass with no-arbitrage asymmetry:
    // - Upward pulls above the prior use `n_mass_aged` (stale unsold asks decay sharply!).
    // - Downward ceilings below the prior use `n_mass_ceiling` (binding unsold Instant Buyouts
    //   at a lower price prove a real available substitute regardless of listing age!).
    let n_mass_aged = n_eff_kish.min(sum_evidence);
    let n_mass_ceiling = n_eff_kish.min(sum_ceiling);
    let n_fresh_mass = n_eff_kish.min(sum_evidence_fresh);
    let infl = (1.0 + 1.0 / n_eff_kish.max(2.0)).sqrt();

    let (q25_ln, q50_ln, q75_ln, effective_live_lam, n_eff) = if let (false, Some(model)) =
        (use_domain_q, pre.model_opt)
    {
        // Two-sided comparability + one-sided ceiling dominance in `q_gate`:
        // Overpriced endgame listings (`h_score >> h_target` AND `ln_price >> h_prior_target`)
        // must NEVER unlock `q_gate = 1.0` on a low-value target, whereas equal-or-better listings
        // priced at or below the prior DO prove a real competitive substitution ceiling.
        let sum_w_safe = sum_w.max(1e-9);
        let low_ilvl_ood_floor = target.ilvl > 0
            && target.ilvl < 55
            && !target.is_unique
            && target.plus_skills < 3.0
            && target.move_speed < 30.0
            && raw_price_iqr <= 0.75
            && raw_price_q50_ln <= 5.0_f64.ln();
        let floor_prior_ok = (pre.h_prior_target <= 25.0_f64.ln() && pre.h_target <= 25.0_f64.ln())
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
        for x in &scratch.inliers {
            let at_floor = x.ln_price <= raw_price_q50_ln + 0.35;
            let dom_equal_or_better = floor_prior_ok
                && pre.target_q >= 0.25
                && (!x.is_uncraftable || target_uncraftable)
                && x.quality >= pre.target_q - 0.05
                && (low_ilvl_ood_floor || x.h_score >= pre.h_target - 1.50);
            let two_sided_match = (x.h_score - pre.h_target).abs() <= 1.25 || x.sim_display >= 0.45;
            let ceiling_substitute =
                x.h_score >= pre.h_target - 0.65 && x.ln_price <= pre.h_prior_target + 0.35;
            if two_sided_match || ceiling_substitute {
                n_comp_or_better += 1;
                w_comp_or_better += x.weight;
            }
            if at_floor && x.h_score >= pre.h_target - 0.65 {
                n_ml_at_floor += 1;
            }
            if at_floor && (x.h_score >= pre.h_target - 0.65 || dom_equal_or_better) {
                n_comp_at_floor += 1;
                w_dom_substitutes += x.weight;
            }
            let two_sided_inst = (x.h_score - pre.h_target).abs() <= 1.40 || x.sim_display >= 0.35;
            let ceiling_inst =
                x.h_score >= pre.h_target - 0.85 && x.ln_price <= pre.h_prior_target + 0.35;
            if x.is_instant && (two_sided_inst || ceiling_inst) {
                n_inst_comp += 1;
                w_inst_comp += x.weight;
            }
            if x.is_instant && at_floor && x.h_score >= pre.h_target - 0.85 {
                n_ml_inst_at_floor += 1;
            }
            if x.is_instant && at_floor && (x.h_score >= pre.h_target - 0.85 || dom_equal_or_better)
            {
                n_inst_comp_at_floor += 1;
            }
        }
        let comp_weight_share = (w_comp_or_better / sum_w_safe).clamp(0.0, 1.0);
        let inst_comp_weight_share = (w_inst_comp / sum_w_safe).clamp(0.0, 1.0);
        let is_commodity_floor = n_surv >= 5
            && raw_price_iqr <= 0.35
            && raw_price_q50_ln <= 2.5_f64.ln()
            && raw_price_q50_ln <= pre.h_prior_target + 0.25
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

        // No-arbitrage asymmetric evidence mass:
        // - Flooded commodity floor below prior: `n_eff_kish`.
        // - Any live market priced BELOW the ML prior (`q50_live_ln <= h_prior_target + 0.25`):
        //   binding unsold Instant Buyouts at a cheaper price are buyable right now, so use
        //   `n_mass_ceiling` (not age-decayed!).
        // - Upward pulls ABOVE the ML prior: strictly use `n_mass_aged` / `n_fresh_mass` so
        //   1–2 stale 10–15d dump-tab asks retain near-zero hijack power!
        let live_below_prior = q50_live_ln <= pre.h_prior_target + 0.25;
        let n_evidence = if is_commodity_floor && live_below_prior {
            n_eff_kish
        } else if live_below_prior {
            n_mass_ceiling
        } else {
            n_mass_aged
        };
        let n_gate_mass = if is_commodity_floor && live_below_prior {
            n_eff_kish
        } else if live_below_prior {
            n_mass_ceiling
        } else {
            n_fresh_mass
        };

        // Empirical-Bayes variance shrinkage on `comp_sig`: decays smoothly as `0.40 / n_evidence`
        // so 1–2 stale/identical dump-tab listings (`n_evidence <= 1`) cannot claim near-zero
        // variance and explode the Student-t ramp, while genuine `n_evidence >= 5` markets retain
        // tight IQR precision.
        let comp_sig_emp = if n_surv >= 2 {
            ((raw_q75_ln - raw_q25_ln) / 1.349).max(0.18)
        } else {
            pre.prior_sigma.max(0.25)
        };
        let nu0 = (0.40 / n_evidence.max(0.20)).min(2.0);
        let comp_sig = ((n_evidence * comp_sig_emp * comp_sig_emp
            + nu0 * pre.prior_sigma * pre.prior_sigma)
            / (n_evidence + nu0))
            .sqrt()
            .max(0.18);

        // Unified continuous conjugate-Bayes shrinkage across ALL n >= 1:
        // - Stale 10–15d dump tabs (`n_fresh_mass = 0`, `n_mass_aged <= 0.12`) get `gate = 0`,
        //   `lam <= 0.007` (zero hijack!).
        // - A single fresh, binding, high-similarity twin (`n_surv == 1`, `n_gate_mass ~ 0.9`,
        //   `is_instant && (live_below_prior || is_fresh_or_instant)`) smoothly blends by its
        //   actual gated evidence mass `0.45 * n_gate_mass`.
        let lam_raw = if target.is_unique {
            1.0
        } else if n_evidence <= 1e-6 {
            0.0
        } else if n_surv == 1 {
            let s1 = scratch.inliers[0].sim_display.clamp(0.05, 1.0);
            if scratch.inliers[0].is_instant
                && (live_below_prior || scratch.inliers[0].is_fresh_or_instant)
            {
                (0.45 * n_gate_mass * s1).clamp(0.0, 0.48)
            } else {
                (0.15 * n_gate_mass * s1).clamp(0.0, 0.15)
            }
        } else {
            let se_live = comp_sig / n_evidence.max(0.5).sqrt();
            let z_shift = (q50_live_ln - pre.h_prior_target).abs()
                / (pre.prior_sigma * pre.prior_sigma + se_live * se_live).sqrt();
            let gate = ((n_gate_mass - 1.5) / 2.5).clamp(0.0, 1.0) * q_gate;
            let tightness = 1.0 / (1.0 + (comp_sig / 0.70).powi(2));
            let tau_eff = pre.prior_sigma
                * (1.0 + gate * tightness * model.kappa_shift * z_shift * z_shift).sqrt();
            n_evidence / (n_evidence + model.prior_c * (comp_sig / tau_eff.max(0.20)).powi(2))
        };
        let lam = if target.is_unique {
            1.0
        } else {
            (lam_raw * q_gate).clamp(0.0, 1.0)
        };

        let mut y50 = (1.0 - lam) * pre.h_prior_target + lam * q50_live_ln;
        // Economic no-arbitrage substitution ceiling: when verified equal-or-better substitutes
        // (`n_comp_at_floor >= 3`) sit actively available below our hedonic blend, smoothly pull
        // `y50` toward the competitive substitute median so OOD ML priors cannot float far above
        // strictly better available listings.
        let eff_sub_mass = if is_commodity_floor {
            n_comp_at_floor as f64
        } else {
            w_dom_substitutes
        };
        if !target.is_unique
            && n_comp_at_floor >= 3
            && eff_sub_mass >= 2.5
            && raw_price_q50_ln < y50 - 0.15
        {
            let ceil_ln = raw_price_q50_ln + 0.15;
            let pull = ((eff_sub_mass - 2.0) / 4.0).clamp(0.0, 0.85);
            y50 = y50 * (1.0 - pull) + ceil_ln * pull;
        }

        // Locally-scaled Split-CQR predictive interval: uses v3's real asymmetric CQR half-widths
        // when `v3_pred` is present, falling back to `learned_metric_model` otherwise!
        let half_lo_live = (q50_live_ln - raw_q25_ln).max(0.05) * infl;
        let half_hi_live = (raw_q75_ln - q50_live_ln).max(0.05) * infl;
        let (half_prior_lo, half_prior_hi, cqr_extra) = if let Some(v3_t) = pre.v3_target_opt {
            (
                (v3_t.q50_ln - v3_t.q25_ln).max(0.10),
                (v3_t.q75_ln - v3_t.q50_ln).max(0.10),
                0.0,
            )
        } else {
            let hp = 0.6745 * pre.prior_sigma;
            let scale_cqr = (comp_sig / pre.prior_sigma.max(0.25)).clamp(0.15, 1.0);
            (hp, hp, model.cqr_margin * scale_cqr)
        };
        let iqr_w = if pre.use_v3_hedonic {
            lam * lam
        } else {
            model.iqr_blend.max(lam * lam)
        };
        let s_lo = (iqr_w * half_lo_live + (1.0 - iqr_w) * half_prior_lo + cqr_extra).max(0.04);
        let s_hi = (iqr_w * half_hi_live + (1.0 - iqr_w) * half_prior_hi + cqr_extra).max(0.04);
        (y50 - s_lo, y50, y50 + s_hi, lam, n_evidence)
    } else {
        // Prevent single-listing Unique/non-equipment comps from fabricating 0% IQR spread.
        let min_half = if n_surv <= 1 { 0.22 } else { 0.0 };
        let q25 = q50_live_ln - (infl * (q50_live_ln - raw_q25_ln)).max(min_half);
        let q75 = q50_live_ln + (infl * (raw_q75_ln - q50_live_ln)).max(min_half);
        (q25, q50_live_ln, q75, 1.0, n_eff_kish)
    };

    if !q25_ln.is_finite() || !q50_ln.is_finite() || !q75_ln.is_finite() {
        return EstimatorOutput {
            ok: false,
            confidence: PriceConfidence::Low,
            confidence_pct: 0,
            filtered_outliers,
            fixer_warning,
            comps: comps_rejected,
            ..Default::default()
        };
    }

    let q50_ln = q50_ln.clamp(-10.0, 20.0);
    let q25_ln = q25_ln.min(q50_ln).clamp(-10.0, 20.0);
    let q75_ln = q75_ln.max(q50_ln).clamp(-10.0, 20.0);

    let quick_sell_ex = q25_ln.exp();
    let fair_ex = q50_ln.exp();
    let patient_ex = q75_ln.exp();
    if !fair_ex.is_finite()
        || fair_ex <= 0.0
        || !quick_sell_ex.is_finite()
        || !patient_ex.is_finite()
    {
        return EstimatorOutput {
            ok: false,
            confidence: PriceConfidence::Low,
            confidence_pct: 0,
            filtered_outliers,
            fixer_warning,
            comps: comps_rejected,
            ..Default::default()
        };
    }

    // -------------------------------------------------------------------------
    // Stage 6: 6-Bucket Price Histogram + Calibrated Confidence
    // -------------------------------------------------------------------------
    let histogram = build_price_histogram_inliers(&scratch.inliers, rates.divine_ex);

    let log_iqr = (q75_ln - q25_ln).max(0.0);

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
        // When live comps were heavily downweighted in favor of the offline prior, cap (never
        // inflate!) confidence instead of claiming MED/HIGH live certainty.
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

    // Compute first-principles Renewal Theory + McFadden discrete-choice sellability metrics
    // while `scratch.inliers` and `comps_inlier` are still 1-to-1 aligned (before sorting by price).
    // Skip when the estimate is dominated by the offline prior (`live_weight < 0.15`) so comp
    // ages from a different price tier are never misattributed to the prior estimate.
    let sellability = if effective_live_lam >= 0.15 {
        compute_sellability_metrics_scratch(
            &scratch.inliers,
            &comps_inlier,
            target,
            pre.h_target,
            pre.target_q,
            use_domain_q,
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

    // Sort comps: legitimate inliers by ascending price first, then rejected listings at bottom.
    comps_inlier.sort_by(|a, b| a.price_ex.total_cmp(&b.price_ex));
    comps_rejected.sort_by(|a, b| a.price_ex.total_cmp(&b.price_ex));
    let mut comps = comps_inlier;
    comps.extend(comps_rejected);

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
        filtered_outliers,
        fixer_warning,
        histogram,
        comps,
        sellability,
    }
}
