use super::features::N_NONLINEAR_FEATS;
use super::metric_model::{LearnedMetricModel, learned_metric_model};
use super::robust_stats::{
    median_sorted, quantile_sorted, residual_core_theil_sen_slope_scratch,
    robust_half_mads_scratch, two_step_core_theil_sen_slope_scratch, weighted_quantile,
};
use super::{
    CurrencyRates, EstimatorParams, ItemFeatures, MarketListing, is_offline_model_category,
};
use poe2_core::text::median_f64_in_place;
use std::collections::HashMap;

#[derive(Debug)]
pub(super) struct DedupEntry {
    pub(super) listing_idx: usize,
    pub(super) seller_count: usize,
    pub(super) rejected_reason: Option<&'static str>,
}

#[derive(Debug)]
pub(super) struct WeightedInlier {
    pub(super) ln_price: f64,
    pub(super) price_ex: f64,
    pub(super) weight: f64,
    pub(super) evidence_mass: f64,
    pub(super) ceiling_mass: f64,
    pub(super) quality: f64,
    pub(super) h_score: f64,
    pub(super) sim_display: f64,
    pub(super) is_instant: bool,
    pub(super) is_fresh_or_instant: bool,
    pub(super) is_uncraftable: bool,
}

/// Reusable scratch buffers shared across Stages 1–6 of `estimate_market_price` to eliminate
/// repeated per-stage and per-call temporary `Vec` allocations.
#[derive(Debug, Default)]
pub struct EstScratch {
    pub(super) entries: Vec<DedupEntry>,
    pub(super) all_logs: Vec<f64>,
    pub(super) entry_quals: Vec<f64>,
    pub(super) entry_hs: Vec<f64>,
    pub(super) entry_d2_mahal: Vec<f64>,
    pub(super) idx_a: Vec<usize>,
    pub(super) idx_b: Vec<usize>,
    pub(super) order: Vec<(f64, usize)>,
    pub(super) f_a: Vec<f64>,
    pub(super) f_b: Vec<f64>,
    pub(super) f_c: Vec<f64>,
    pub(super) f_d: Vec<f64>,
    pub(super) res: Vec<f64>,
    pub(super) sort_buf: Vec<f64>,
    pub(super) slopes: Vec<f64>,
    pub(super) pairs: Vec<(f64, f64)>,
    pub(super) inliers: Vec<WeightedInlier>,
}

impl EstScratch {
    pub fn new() -> Self {
        Self::default()
    }

    pub(super) fn reserve_for(&mut self, n: usize, skip_rare_bufs: bool) {
        self.all_logs.clear();
        self.all_logs.reserve(n);
        self.entry_quals.clear();
        self.entry_quals.reserve(n);
        self.entry_hs.clear();
        self.entry_d2_mahal.clear();
        self.idx_a.reserve(n.saturating_sub(self.idx_a.len()));
        self.idx_b.reserve(n.saturating_sub(self.idx_b.len()));
        self.f_a.reserve(n.saturating_sub(self.f_a.len()));
        self.res.reserve(n.saturating_sub(self.res.len()));
        self.sort_buf.reserve(n.saturating_sub(self.sort_buf.len()));
        self.pairs.reserve(n.saturating_sub(self.pairs.len()));
        self.inliers.clear();
        self.inliers.reserve(n);
        if !skip_rare_bufs {
            self.order.reserve(n.saturating_sub(self.order.len()));
            self.f_b.reserve(n.saturating_sub(self.f_b.len()));
            self.f_c.reserve(n.saturating_sub(self.f_c.len()));
            self.f_d.reserve(n.saturating_sub(self.f_d.len()));
        }
    }
}

pub(super) struct HedonicPrecompute {
    pub(super) use_rare_prior: bool,
    pub(super) model_opt: Option<&'static LearnedMetricModel>,
    pub(super) target_q: f64,
    pub(super) v3_target_opt: Option<crate::model_v3::V3Prediction>,
    pub(super) h_prior_target: f64,
    pub(super) h_target: f64,
    pub(super) prior_sigma: f64,
    pub(super) use_v3_hedonic: bool,
    pub(super) max_slope_cap: f64,
}

pub(super) struct FilteredMarket {
    pub(super) pre: HedonicPrecompute,
    pub(super) use_domain_q: bool,
    pub(super) ts_shrink_model: f64,
    pub(super) filtered_outliers: usize,
    pub(super) fixer_warning: Option<String>,
    pub(super) dual_tier_ip_floor: bool,
    pub(super) ip_floor_q75_ln: f64,
}

pub(super) fn clean_age_hours(age_hours: f64, cap: f64) -> f64 {
    if age_hours.is_finite() {
        age_hours.clamp(0.0, cap)
    } else {
        4.0f64.min(cap)
    }
}

/// Runs Stages 1–3 of the robust valuation pipeline:
/// 1. Deterministic account deduplication (1 vote per `seller_hash`)
/// 2. Hedonic precomputation + residualized binding anchor & asymmetric stale/AFK fixer killer
/// 3. Post-Stage-2 dimensionless regime elasticity check & skew-guarded 2-pass asymmetric Log-MAD
///
/// Returns `None` when `listings` contains no positive finite prices. All per-entry buffers live
/// inside `scratch` for zero-allocation reuse across Stages 4–6 and repeated calls.
pub(super) fn filter_market_listings(
    target: &ItemFeatures,
    listings: &[MarketListing],
    rates: &CurrencyRates,
    params: &EstimatorParams,
    scratch: &mut EstScratch,
) -> Option<FilteredMarket> {
    let (deduped_total, deduped_max_per_seller) =
        deduplicate_sellers(listings, &mut scratch.entries)?;
    let pre = precompute_hedonic(target, listings, rates, params, scratch);

    let (filtered_fixers, dual_tier_ip_floor, ip_floor_q75_ln) =
        run_stage2_fixer_killer(listings, &pre, params, scratch);
    let use_domain_q = check_regime_elasticity(&pre, scratch);
    let ts_shrink_model = pre.model_opt.map_or(0.30, |m| m.ts_shrink);
    let (filtered_low_outliers, filtered_high_outliers) = run_stage3_asymmetric_mad(
        listings,
        &pre,
        params,
        use_domain_q,
        ts_shrink_model,
        dual_tier_ip_floor,
        ip_floor_q75_ln,
        scratch,
    );

    let filtered_outliers = filtered_fixers + filtered_low_outliers + filtered_high_outliers;
    let fixer_warning = if filtered_fixers > 0 && filtered_low_outliers > 0 {
        Some(format!(
            "Filtered {filtered_fixers} likely price-fixer(s) and {filtered_low_outliers} lowball outlier(s)"
        ))
    } else if filtered_fixers > 0 {
        Some(format!(
            "Filtered {filtered_fixers} likely price-fixer(s) (stale/AFK lowballs)"
        ))
    } else if filtered_low_outliers > 0 {
        Some(format!(
            "Filtered {filtered_low_outliers} suspiciously low outlier listing(s)"
        ))
    } else if deduped_max_per_seller >= 4 {
        Some(format!(
            "Collapsed {deduped_total} multi-listing duplicate(s) from same seller account"
        ))
    } else {
        None
    };

    Some(FilteredMarket {
        pre,
        use_domain_q,
        ts_shrink_model,
        filtered_outliers,
        fixer_warning,
        dual_tier_ip_floor,
        ip_floor_q75_ln,
    })
}

/// Stage 1: Deterministic Account Deduplication (1 vote per `seller_hash`).
/// Zero seller-hash `String` clones and zero `MarketListing` clones; uses zero-hash linear scan
/// for `listings.len() <= 24`.
fn deduplicate_sellers(
    listings: &[MarketListing],
    entries: &mut Vec<DedupEntry>,
) -> Option<(usize, usize)> {
    struct SellerGroup<'a> {
        key: &'a str,
        first_idx: usize,
        extra: Option<Vec<usize>>,
    }

    let mut groups: Vec<SellerGroup<'_>> = Vec::with_capacity(listings.len());
    let mut valid_count = 0usize;

    if listings.len() <= 24 {
        for (idx, l) in listings.iter().enumerate() {
            if !(l.price_ex.is_finite() && l.price_ex > 0.0) {
                continue;
            }
            valid_count += 1;
            let seller_key = l.seller_hash.trim();
            if seller_key.is_empty() {
                groups.push(SellerGroup {
                    key: "",
                    first_idx: idx,
                    extra: None,
                });
            } else if let Some(grp) = groups
                .iter_mut()
                .find(|g| !g.key.is_empty() && g.key == seller_key)
            {
                grp.extra
                    .get_or_insert_with(|| Vec::with_capacity(4))
                    .push(idx);
            } else {
                groups.push(SellerGroup {
                    key: seller_key,
                    first_idx: idx,
                    extra: None,
                });
            }
        }
    } else {
        let mut seller_idx: HashMap<&str, usize> = HashMap::with_capacity(listings.len());
        for (idx, l) in listings.iter().enumerate() {
            if !(l.price_ex.is_finite() && l.price_ex > 0.0) {
                continue;
            }
            valid_count += 1;
            let seller_key = l.seller_hash.trim();
            if seller_key.is_empty() {
                groups.push(SellerGroup {
                    key: "",
                    first_idx: idx,
                    extra: None,
                });
            } else if let Some(&g_idx) = seller_idx.get(seller_key) {
                groups[g_idx]
                    .extra
                    .get_or_insert_with(|| Vec::with_capacity(4))
                    .push(idx);
            } else {
                let g_idx = groups.len();
                seller_idx.insert(seller_key, g_idx);
                groups.push(SellerGroup {
                    key: seller_key,
                    first_idx: idx,
                    extra: None,
                });
            }
        }
    }

    if valid_count == 0 {
        entries.clear();
        return None;
    }

    let mut deduped_total = 0usize;
    let mut deduped_max_per_seller = 1usize;
    entries.clear();
    entries.reserve(groups.len());
    let mut seller_scratch: Vec<usize> = Vec::new();

    for grp in groups {
        let Some(extra) = grp.extra else {
            entries.push(DedupEntry {
                listing_idx: grp.first_idx,
                seller_count: 1,
                rejected_reason: None,
            });
            continue;
        };
        let group_len = 1 + extra.len();
        deduped_max_per_seller = deduped_max_per_seller.max(group_len);
        deduped_total += extra.len();

        // When a seller has ANY binding Instant Buyout listings, take the median strictly among
        // their Instant Buyouts; NEVER promote a non-binding In-Person listing to `is_instant = true`!
        let has_instant =
            listings[grp.first_idx].is_instant || extra.iter().any(|&i| listings[i].is_instant);
        seller_scratch.clear();
        if has_instant {
            if listings[grp.first_idx].is_instant {
                seller_scratch.push(grp.first_idx);
            }
            for &i in &extra {
                if listings[i].is_instant {
                    seller_scratch.push(i);
                }
            }
        } else {
            seller_scratch.push(grp.first_idx);
            seller_scratch.extend_from_slice(&extra);
        }
        seller_scratch.sort_by(|&a, &b| listings[a].price_ex.total_cmp(&listings[b].price_ex));
        let rep_idx = seller_scratch[seller_scratch.len() / 2];
        entries.push(DedupEntry {
            listing_idx: rep_idx,
            seller_count: group_len,
            rejected_reason: None,
        });
    }

    Some((deduped_total, deduped_max_per_seller))
}

/// Precompute Learned Hedonic Scores, Mahalanobis `d^2`, Log Prices & Quality into `scratch`.
fn precompute_hedonic(
    target: &ItemFeatures,
    listings: &[MarketListing],
    rates: &CurrencyRates,
    params: &EstimatorParams,
    scratch: &mut EstScratch,
) -> HedonicPrecompute {
    let n_entries = scratch.entries.len();
    // Strictly restrict Rare-trained ML/Huber priors to identified Rare/Magic equipment & jewels
    // so Uniques, Unidentified items, Waystones, Tablets, Flasks, Charms, Gems, and Currency
    // NEVER leak into the global Rare equipment fallback!
    let use_rare_prior =
        !target.is_unique && !target.unidentified && is_offline_model_category(&target.category);
    scratch.reserve_for(n_entries, !use_rare_prior);

    let model_opt = if use_rare_prior {
        learned_metric_model()
    } else {
        None
    };
    let target_q = target.quality_score();
    for e in &scratch.entries {
        let l = &listings[e.listing_idx];
        scratch.all_logs.push(l.price_ex.ln());
        scratch.entry_quals.push(l.features.quality_score());
    }

    let v3_target_opt = if use_rare_prior { target.v3_pred } else { None };
    let cm_opt = model_opt.map(|m| m.category_model(&target.category));
    let (h_prior_target, h_target, prior_sigma, use_v3_hedonic) = if let Some(v3_t) = v3_target_opt
    {
        let live_div = if rates.divine_ex.is_finite() && rates.divine_ex > 1.0 {
            rates.divine_ex
        } else {
            v3_t.ref_divine_ex
        };
        let shift_v3 = (live_div / v3_t.ref_divine_ex).ln();
        let h_prior = v3_t.q50_ln + shift_v3;
        let h_res = v3_t.nat_q50_ln + shift_v3;
        scratch.entry_hs.reserve(n_entries);
        scratch.entry_d2_mahal.reserve(n_entries);
        let mut x_t_cache: Option<[f64; N_NONLINEAR_FEATS]> = None;
        let mut v1_t_cache: Option<f64> = None;
        for (i, e) in scratch.entries.iter().enumerate() {
            let l = &listings[e.listing_idx];
            // Gently blend structural feature distance into hedonic d^2 so corrupted,
            // Runeforged, or mismatched-variant comps lose similarity without crushing
            // valid same-tier comps under `exp(-d2 / (2 * 0.45^2))`.
            let struct_d = target.feature_distance(&l.features);
            let struct_d2 = 0.12 * struct_d.min(2.5).powi(2);
            if let Some(v3_c) = l.features.v3_pred {
                let hc = v3_c.nat_q50_ln + shift_v3;
                scratch.entry_hs.push(hc);
                scratch
                    .entry_d2_mahal
                    .push(((h_res - hc) / 0.85).powi(2) + struct_d2);
            } else if l.features.unidentified {
                scratch.entry_hs.push(h_res);
                scratch.entry_d2_mahal.push(1.0 + struct_d2);
            } else if let Some(cm) = cm_opt {
                let x_t = *x_t_cache
                    .get_or_insert_with(|| target.nonlinear_features_with_quality(target_q));
                let v1_t = *v1_t_cache.get_or_insert_with(|| cm.score(&x_t));
                let x_c = l
                    .features
                    .nonlinear_features_with_quality(scratch.entry_quals[i]);
                let (v1_c, d2) = cm.score_and_mahal_d2(&x_t, &x_c);
                scratch.entry_hs.push(h_res + (v1_c - v1_t));
                scratch.entry_d2_mahal.push(d2);
            } else {
                scratch.entry_hs.push(h_res);
                scratch.entry_d2_mahal.push(1.0 + struct_d2);
            }
        }
        let cqr_sig = ((v3_t.q75_ln - v3_t.q25_ln) / 1.349).max(0.0);
        let eff_prior_sigma = v3_t
            .cat_sigma
            .max(cqr_sig)
            .hypot(v3_t.family_sigma)
            .max(0.25);
        (h_prior, h_res, eff_prior_sigma, true)
    } else if let (Some(model), Some(cm)) = (model_opt, cm_opt) {
        let live_div = if rates.divine_ex.is_finite() && rates.divine_ex > 1.0 {
            rates.divine_ex
        } else {
            model.ref_divine_ex
        };
        let shift = (live_div / model.ref_divine_ex).ln();
        let x_t = target.nonlinear_features_with_quality(target_q);
        let ht = cm.score(&x_t) + shift;
        scratch.entry_hs.reserve(n_entries);
        scratch.entry_d2_mahal.reserve(n_entries);
        for (i, e) in scratch.entries.iter().enumerate() {
            let l = &listings[e.listing_idx];
            let x_c = l
                .features
                .nonlinear_features_with_quality(scratch.entry_quals[i]);
            let (sc, d2) = cm.score_and_mahal_d2(&x_t, &x_c);
            scratch.entry_hs.push(sc + shift);
            scratch.entry_d2_mahal.push(d2);
        }
        (ht, ht, cm.sigma_res, false)
    } else {
        (0.0, 0.0, 1.0, false)
    };
    let max_slope_cap = params.theil_sen_max_slope.max(0.0);

    HedonicPrecompute {
        use_rare_prior,
        model_opt,
        target_q,
        v3_target_opt,
        h_prior_target,
        h_target,
        prior_sigma,
        use_v3_hedonic,
        max_slope_cap,
    }
}

/// Stage 2: Hedonic-Residualized Binding Anchor & Asymmetric Stale/AFK Fixer Killer.
///
/// Detects dual-tier markets where Instant Buyouts sit segregated in an upper dump-tab tier
/// while `>= 5` distinct single-listing In-Person sellers (`>= 4` active online non-AFK,
/// `>= 35%` of unique sellers, `>= 75%` of single-listing IP sellers) form a genuine lower-tier
/// market floor below `0.5x` of Instant Q25. In that regime, anchors Stage 2 on the active IP
/// floor instead of massacring real floor sellers as price-fixers.
fn run_stage2_fixer_killer(
    listings: &[MarketListing],
    pre: &HedonicPrecompute,
    params: &EstimatorParams,
    scratch: &mut EstScratch,
) -> (usize, bool, f64) {
    let n_entries = scratch.entries.len();
    let mut filtered_fixers = 0usize;
    if n_entries < 3 {
        return (0, false, 0.0);
    }

    scratch.idx_a.clear();
    scratch.idx_b.clear();
    for (i, e) in scratch.entries.iter().enumerate() {
        let l = &listings[e.listing_idx];
        if l.is_instant {
            scratch.idx_a.push(i);
        }
        if l.is_online && !l.is_afk && clean_age_hours(l.age_hours, 96.0) < 2.0 {
            scratch.idx_b.push(i);
        }
    }

    let use_inst_bind = scratch.idx_a.len() >= 3;
    let (dual_tier_ip_floor, ip_floor_q75_ln, inst_q25_ln) = if use_inst_bind {
        scratch.sort_buf.clear();
        for &i in &scratch.idx_a {
            scratch.sort_buf.push(scratch.all_logs[i]);
        }
        scratch.sort_buf.sort_unstable_by(f64::total_cmp);
        let q25_inst = quantile_sorted(&scratch.sort_buf, 0.25);

        let mut n_single_ip_total = 0usize;
        let mut n_single_ip_below = 0usize;
        let mut n_active_ip_below = 0usize;
        scratch.sort_buf.clear();
        for (i, e) in scratch.entries.iter().enumerate() {
            let l = &listings[e.listing_idx];
            if !l.is_instant && e.seller_count == 1 {
                n_single_ip_total += 1;
                if scratch.all_logs[i] < q25_inst - std::f64::consts::LN_2 {
                    n_single_ip_below += 1;
                    scratch.sort_buf.push(scratch.all_logs[i]);
                    if l.is_online && !l.is_afk {
                        n_active_ip_below += 1;
                    }
                }
            }
        }
        let is_dual = n_active_ip_below >= 4
            && n_single_ip_below >= 5
            && (n_single_ip_below as f64) >= 0.35 * (n_entries as f64)
            && (n_single_ip_below as f64) >= 0.75 * (n_single_ip_total as f64);
        if is_dual {
            scratch.sort_buf.sort_unstable_by(f64::total_cmp);
            (true, quantile_sorted(&scratch.sort_buf, 0.75), q25_inst)
        } else {
            (false, 0.0, q25_inst)
        }
    } else {
        (false, 0.0, 0.0)
    };

    if dual_tier_ip_floor {
        scratch.idx_b.clear();
        for (i, e) in scratch.entries.iter().enumerate() {
            let l = &listings[e.listing_idx];
            if !l.is_instant
                && e.seller_count == 1
                && l.is_online
                && !l.is_afk
                && scratch.all_logs[i] < inst_q25_ln - std::f64::consts::LN_2
            {
                scratch.idx_b.push(i);
            }
        }
    }

    let use_inst_anchor = use_inst_bind && !dual_tier_ip_floor;
    let use_ip_floor_anchor = dual_tier_ip_floor;
    let use_fresh_bind = !use_inst_bind && scratch.idx_b.len() >= 3;

    // Pick tighter residualizer on the fixer-immune binding subset (Instant Buyouts / active IP
    // floor in dual-tier markets / fresh online)
    scratch.res.clear();
    let anchor_r = if use_inst_anchor || use_ip_floor_anchor || use_fresh_bind {
        let b_idxs: &[usize] = if use_inst_anchor {
            &scratch.idx_a
        } else {
            &scratch.idx_b
        };
        if !pre.use_rare_prior {
            scratch.res.extend_from_slice(&scratch.all_logs);
        } else {
            scratch.f_a.clear();
            scratch.f_b.clear();
            for &i in b_idxs {
                scratch.f_a.push(scratch.all_logs[i]);
                scratch.f_b.push(scratch.entry_quals[i]);
            }
            let bq_b = two_step_core_theil_sen_slope_scratch(
                &scratch.f_a,
                &scratch.f_b,
                pre.max_slope_cap.min(2.2),
                0.75,
                &mut scratch.order,
                &mut scratch.slopes,
                &mut scratch.pairs,
            );

            let use_q_s2 = if pre.model_opt.is_some() && b_idxs.len() >= 4 {
                scratch.f_c.clear();
                scratch.f_d.clear();
                for &i in b_idxs {
                    scratch
                        .f_c
                        .push(scratch.all_logs[i] - (scratch.entry_hs[i] - pre.h_target));
                    scratch.f_d.push(
                        scratch.all_logs[i]
                            - bq_b * (scratch.entry_quals[i] - pre.target_q).clamp(-1.25, 1.25),
                    );
                }
                let (_, _, sl_hb, _) =
                    robust_half_mads_scratch(&scratch.f_c, 0.14, &mut scratch.sort_buf);
                let (_, _, sl_qb, _) =
                    robust_half_mads_scratch(&scratch.f_d, 0.14, &mut scratch.sort_buf);
                // Require sl_qb to genuinely beat sl_hb so narrow live Trade2 queries stay
                // on Learned-Huber-Metric-kNN instead of falling back blindly.
                bq_b > 0.20 && sl_qb < 0.72 * sl_hb && sl_qb < (0.45 * pre.prior_sigma).min(0.88)
            } else {
                pre.model_opt.is_none()
            };

            if use_q_s2 {
                for i in 0..n_entries {
                    scratch.res.push(
                        scratch.all_logs[i]
                            - bq_b * (scratch.entry_quals[i] - pre.target_q).clamp(-1.25, 1.25),
                    );
                }
            } else {
                for i in 0..n_entries {
                    scratch
                        .res
                        .push(scratch.all_logs[i] - (scratch.entry_hs[i] - pre.h_target));
                }
            }
        }

        if use_inst_anchor {
            let decay = params.instant_age_decay.clamp(0.04, 0.18);
            scratch.pairs.clear();
            for &i in &scratch.idx_a {
                let l = &listings[scratch.entries[i].listing_idx];
                let w = (-decay * clean_age_hours(l.age_hours, 72.0)).exp();
                scratch.pairs.push((scratch.res[i], w));
            }
            scratch.pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
            weighted_quantile(&scratch.pairs, 0.50)
        } else {
            scratch.sort_buf.clear();
            for &i in &scratch.idx_b {
                scratch.sort_buf.push(scratch.res[i]);
            }
            median_f64_in_place(&mut scratch.sort_buf)
        }
    } else {
        if pre.model_opt.is_some() {
            for i in 0..n_entries {
                scratch
                    .res
                    .push(scratch.all_logs[i] - (scratch.entry_hs[i] - pre.h_target));
            }
        } else {
            scratch.res.extend_from_slice(&scratch.all_logs);
        }
        scratch.pairs.clear();
        for &r in &scratch.res {
            scratch.pairs.push((r, 1.0));
        }
        scratch.pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
        weighted_quantile(&scratch.pairs, 0.60)
    };

    // Raw (unadjusted) market price anchor computed on the EXACT same subset/quantile as
    // `anchor_r` (`idx_a` if `use_inst_anchor`, `idx_b` if `use_ip_floor_anchor || use_fresh_bind`,
    // else Q60 of `all_logs`), so >50% stale/AFK cartels can NEVER capture `raw_anchor_ln` to
    // bypass Stage 2, while tight/flat 1-Ex commodity pools stay immune to false fixer stripping.
    let (raw_anchor_ln, is_flat_s2) = if use_inst_anchor {
        scratch.sort_buf.clear();
        for &i in &scratch.idx_a {
            scratch.sort_buf.push(scratch.all_logs[i]);
        }
        scratch.sort_buf.sort_unstable_by(f64::total_cmp);
        let anchor = median_sorted(&scratch.sort_buf);
        let iqr = (quantile_sorted(&scratch.sort_buf, 0.75)
            - quantile_sorted(&scratch.sort_buf, 0.25))
        .max(0.0);
        (anchor, iqr <= 0.35)
    } else if use_ip_floor_anchor || use_fresh_bind {
        scratch.sort_buf.clear();
        for &i in &scratch.idx_b {
            scratch.sort_buf.push(scratch.all_logs[i]);
        }
        scratch.sort_buf.sort_unstable_by(f64::total_cmp);
        let anchor = median_sorted(&scratch.sort_buf);
        let iqr = (quantile_sorted(&scratch.sort_buf, 0.75)
            - quantile_sorted(&scratch.sort_buf, 0.25))
        .max(0.0);
        (anchor, iqr <= 0.35)
    } else {
        scratch.sort_buf.clear();
        scratch.sort_buf.extend_from_slice(&scratch.all_logs);
        scratch.sort_buf.sort_unstable_by(f64::total_cmp);
        let iqr = (quantile_sorted(&scratch.sort_buf, 0.75)
            - quantile_sorted(&scratch.sort_buf, 0.25))
        .max(0.0);
        scratch.pairs.clear();
        for &y in &scratch.sort_buf {
            scratch.pairs.push((y, 1.0));
        }
        let anchor = weighted_quantile(&scratch.pairs, 0.60);
        (anchor, iqr <= 0.35)
    };

    let stale_log_thresh = params.fixer_ratio.clamp(0.10, 0.90).ln();
    let res_all = &scratch.res;
    let all_logs = &scratch.all_logs;
    let is_fixer = |idx: usize, e: &DedupEntry| {
        if is_flat_s2 && all_logs[idx] >= raw_anchor_ln - 0.25 {
            return false;
        }
        let l = &listings[e.listing_idx];
        let delta = res_all[idx] - anchor_r;
        let spam_lowball = e.seller_count >= 3 && delta < -0.60;
        let stale_or_afk_lowball = !l.is_instant
            && (clean_age_hours(l.age_hours, 96.0) >= params.fixer_min_age_hours
                || l.is_afk
                || !l.is_online)
            && delta < stale_log_thresh;
        let extreme_ip_bait = !l.is_instant && delta < -1.05;
        stale_or_afk_lowball || spam_lowball || extreme_ip_bait
    };
    let would_survive = scratch
        .entries
        .iter()
        .enumerate()
        .filter(|(idx, e)| !is_fixer(*idx, e))
        .count();

    if would_survive >= 1 {
        for (idx, e) in scratch.entries.iter_mut().enumerate() {
            if is_fixer(idx, e) {
                e.rejected_reason = Some("Likely price-fixer (stale/AFK lowball)");
                filtered_fixers += 1;
            }
        }
    }

    (filtered_fixers, dual_tier_ip_floor, ip_floor_q75_ln)
}

/// Post-Stage-2 Dimensionless Regime Elasticity Check (Attack-D Immune!).
///
/// Compares Attack-D-immune left half-MAD of learned `h(x)` residuals vs domain `quality_score`
/// residuals. Stays on Learned-Huber-Metric k-NN across real PoE 2 leagues (including tight
/// filtered Trade2 searches), and adapts seamlessly if a shifted meta or synthetic economy
/// follows drastically tighter local quality elasticities (`sl_q < 0.72 * sl_h && sl_q < 0.45 * sigma_res`).
fn check_regime_elasticity(pre: &HedonicPrecompute, scratch: &mut EstScratch) -> bool {
    if pre.model_opt.is_none() {
        return true;
    }

    scratch.idx_a.clear();
    for (i, e) in scratch.entries.iter().enumerate() {
        if e.rejected_reason.is_none() {
            scratch.idx_a.push(i);
        }
    }
    if scratch.idx_a.len() < 5 {
        return false;
    }

    scratch.f_a.clear();
    scratch.f_b.clear();
    scratch.f_c.clear();
    for &i in &scratch.idx_a {
        let y = scratch.all_logs[i];
        scratch.f_a.push(y);
        scratch.f_b.push(scratch.entry_quals[i]);
        scratch.f_c.push(y - (scratch.entry_hs[i] - pre.h_target));
    }
    let bq2 = two_step_core_theil_sen_slope_scratch(
        &scratch.f_a,
        &scratch.f_b,
        pre.max_slope_cap.max(2.5),
        0.75,
        &mut scratch.order,
        &mut scratch.slopes,
        &mut scratch.pairs,
    );
    scratch.f_d.clear();
    for (&y, &q) in scratch.f_a.iter().zip(scratch.f_b.iter()) {
        scratch
            .f_d
            .push(y - bq2 * (q - pre.target_q).clamp(-1.25, 1.25));
    }
    let (_, _, sl_h, _) = robust_half_mads_scratch(&scratch.f_c, 0.14, &mut scratch.sort_buf);
    let (_, _, sl_q, _) = robust_half_mads_scratch(&scratch.f_d, 0.14, &mut scratch.sort_buf);
    // Require solid sample support (>= 7 surviving comps), meaningful quality-price
    // slope (bq2 > 0.20), AND `sl_q` decisively beating `sl_h` so tiny 5–6 comp pools
    // never abandon ML shrinkage on noise while shifted-economy regimes adapt cleanly.
    scratch.idx_a.len() >= 7
        && bq2 > 0.20
        && sl_q < 0.72 * sl_h
        && sl_q < (0.45 * pre.prior_sigma).min(0.88)
}

/// Stage 3: Skew-Guarded 2-Pass Asymmetric Log-MAD with Unbloated Half-MAD.
#[allow(clippy::too_many_arguments)]
fn run_stage3_asymmetric_mad(
    listings: &[MarketListing],
    pre: &HedonicPrecompute,
    params: &EstimatorParams,
    use_domain_q: bool,
    ts_shrink_model: f64,
    dual_tier_ip_floor: bool,
    ip_floor_q75_ln: f64,
    scratch: &mut EstScratch,
) -> (usize, usize) {
    let mut filtered_low_outliers = 0usize;
    let mut filtered_high_outliers = 0usize;
    let mad_floor = params.mad_floor.max(0.16);

    for pass_no in 0..2usize {
        let min_surv = if pass_no == 0 { 3 } else { 5 };
        scratch.idx_a.clear();
        for (i, e) in scratch.entries.iter().enumerate() {
            if e.rejected_reason.is_none() {
                scratch.idx_a.push(i);
            }
        }
        if scratch.idx_a.len() < min_surv {
            break;
        }
        scratch.f_a.clear();
        for &i in &scratch.idx_a {
            scratch.f_a.push(scratch.all_logs[i]);
        }

        scratch.res.clear();
        let (prior_cap, z_lo_base, z_hi_base) = if !use_domain_q {
            scratch.f_b.clear();
            for &i in &scratch.idx_a {
                scratch.f_b.push(scratch.entry_hs[i]);
            }
            let raw_b = residual_core_theil_sen_slope_scratch(
                &scratch.f_a,
                &scratch.f_b,
                0.10,
                0.75,
                &mut scratch.order,
                &mut scratch.pairs,
            );
            let beta_mad = match raw_b {
                Some(rb) => {
                    ((1.0 - ts_shrink_model) * 1.0 + ts_shrink_model * rb).clamp(0.40, 1.45)
                }
                None => 1.0,
            };
            for (&y, &h) in scratch.f_a.iter().zip(scratch.f_b.iter()) {
                scratch
                    .res
                    .push(y - beta_mad * (h - pre.h_target) - pre.h_target);
            }
            (1.25 * pre.prior_sigma.max(0.25), 2.20, 2.35)
        } else if !pre.use_rare_prior {
            let z_lo = params.mad_z_low.clamp(1.8, 2.8);
            let z_hi = params.mad_z_high.max(2.65).min(z_lo + 0.65);
            scratch.res.extend_from_slice(&scratch.f_a);
            (9.0, z_lo, z_hi)
        } else {
            scratch.f_b.clear();
            for &i in &scratch.idx_a {
                scratch.f_b.push(scratch.entry_quals[i]);
            }
            let beta_mad = two_step_core_theil_sen_slope_scratch(
                &scratch.f_a,
                &scratch.f_b,
                pre.max_slope_cap.max(2.5),
                0.75,
                &mut scratch.order,
                &mut scratch.slopes,
                &mut scratch.pairs,
            );
            for (&y, &q) in scratch.f_a.iter().zip(scratch.f_b.iter()) {
                scratch.res.push(y - beta_mad * (q - pre.target_q));
            }
            let z_lo = params.mad_z_low.clamp(1.8, 2.8);
            let z_hi = params.mad_z_high.max(2.65).min(z_lo + 0.65);
            (9.0, z_lo, z_hi)
        };

        // Unbloated one-sided half-MAD protection: 25% Attack D upper trolls cannot inflate
        // sig_hi, and 25% lower fixers cannot inflate sig_lo!
        let (med_r, sig_all, sig_left, sig_right) =
            robust_half_mads_scratch(&scratch.res, mad_floor, &mut scratch.sort_buf);
        let sig_hi = sig_all.min(1.05 * sig_left).min(prior_cap).max(mad_floor);
        let sig_lo = sig_all.min(1.05 * sig_right).min(prior_cap).max(mad_floor);

        let z_low = z_lo_base + if pass_no == 1 { 0.15 } else { 0.0 };
        let z_high = z_hi_base + if pass_no == 1 { 0.15 } else { 0.0 };

        // Skew guard on Pass 1: if a large one-sided attack skews the median, sweep ONLY
        // the contaminated tail in Pass 1 so clean items on the opposite side are never lost.
        let upper_attack_skew = pass_no == 0 && sig_right > 1.65 * sig_left;
        let lower_attack_skew = pass_no == 0 && sig_left > 1.65 * sig_right;

        // In dual-tier markets, the combined bimodal median is pulled upward by segregated
        // upper-tier Instant dump tabs; evaluate lowball rejection against the lower-tier floor
        // median so genuine In-Person floor sellers are never massacred as lowball tails.
        let low_ref_r = if dual_tier_ip_floor {
            scratch.sort_buf.clear();
            for (&idx, &r) in scratch.idx_a.iter().zip(scratch.res.iter()) {
                if scratch.all_logs[idx] <= ip_floor_q75_ln + std::f64::consts::LN_2 {
                    scratch.sort_buf.push(r);
                }
            }
            if !scratch.sort_buf.is_empty() {
                median_f64_in_place(&mut scratch.sort_buf).min(med_r)
            } else {
                med_r
            }
        } else {
            med_r
        };

        // Raw price median & IQR across currently surviving comps: in tight/flat commodity pools
        // (e.g. all comps at 0.92-1.0 Ex), guard BOTH tails symmetrically so stronger-roll 1-Ex
        // comps are never stripped as lowballs and weaker-roll 1-Ex comps are never stripped as
        // extreme high listings; in wide pools, full hedonic residual screening stays active.
        scratch.sort_buf.clear();
        for &idx in &scratch.idx_a {
            scratch.sort_buf.push(scratch.all_logs[idx]);
        }
        scratch.sort_buf.sort_unstable_by(f64::total_cmp);
        let raw_med_s3 = median_sorted(&scratch.sort_buf);
        let raw_iqr_s3 = (quantile_sorted(&scratch.sort_buf, 0.75)
            - quantile_sorted(&scratch.sort_buf, 0.25))
        .max(0.0);
        let is_flat_s3 = raw_iqr_s3 <= 0.35;

        let mut remaining = 0usize;
        for (&idx, &r) in scratch.idx_a.iter().zip(scratch.res.iter()) {
            let l = &listings[scratch.entries[idx].listing_idx];
            // A mature unbought binding Instant Buyout (>= 30m) is real executable supply and
            // cannot be a fake lowball or accidental snipe (Attack C is 3m < 30m).
            let mature_instant_floor = l.is_instant && clean_age_hours(l.age_hours, 720.0) >= 0.5;
            let low_raw_ok = !is_flat_s3 || scratch.all_logs[idx] < raw_med_s3 - 0.25;
            let high_raw_ok = !is_flat_s3 || scratch.all_logs[idx] > raw_med_s3 + 0.25;
            let is_low = r < low_ref_r
                && low_raw_ok
                && !mature_instant_floor
                && !upper_attack_skew
                && (r - low_ref_r) / sig_lo < -z_low;
            let is_high =
                r >= med_r && high_raw_ok && !lower_attack_skew && (r - med_r) / sig_hi > z_high;
            if !is_low && !is_high {
                remaining += 1;
            }
        }

        let mut dropped = 0usize;
        if remaining >= 1 {
            for (&idx, &r) in scratch.idx_a.iter().zip(scratch.res.iter()) {
                if r < low_ref_r {
                    let l = &listings[scratch.entries[idx].listing_idx];
                    let mature_instant_floor =
                        l.is_instant && clean_age_hours(l.age_hours, 720.0) >= 0.5;
                    let low_raw_ok = !is_flat_s3 || scratch.all_logs[idx] < raw_med_s3 - 0.25;
                    if low_raw_ok
                        && !mature_instant_floor
                        && !upper_attack_skew
                        && (r - low_ref_r) / sig_lo < -z_low
                    {
                        scratch.entries[idx].rejected_reason = Some("Outlier (lowball tail)");
                        dropped += 1;
                        filtered_low_outliers += 1;
                    }
                } else if r >= med_r {
                    let high_raw_ok = !is_flat_s3 || scratch.all_logs[idx] > raw_med_s3 + 0.25;
                    if high_raw_ok && !lower_attack_skew && (r - med_r) / sig_hi > z_high {
                        scratch.entries[idx].rejected_reason =
                            Some("Outlier (extreme high listing)");
                        dropped += 1;
                        filtered_high_outliers += 1;
                    }
                }
            }
        }
        if dropped == 0 {
            break;
        }
    }

    (filtered_low_outliers, filtered_high_outliers)
}
