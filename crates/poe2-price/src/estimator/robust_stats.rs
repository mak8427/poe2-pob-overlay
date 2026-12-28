use super::market_filter::WeightedInlier;
use super::{ItemFeatures, format_price_ex, is_offline_model_category};
use poe2_core::text::{median_f64, median_f64_in_place};
use poe2_core::types::{ComparableListing, PriceBucket, SellabilityInfo};

/// First-principles Renewal Theory + McFadden Discrete Choice + Posted-Price Elasticity
/// sellability model.
///
/// Estimates:
/// 1. Baseline clearing hazard `lambda_front = ln(2) / t_floor` from the uncapped median survival
///    age of active-front listings (preferring binding Instant Buyouts when >= 3 exist).
/// 2. Buyer selection share `choice_weight = 1 / mean(exp(beta * adv_i))` measuring how strongly
///    surviving floor comps dominate (or trail) the target item at the same or lower price.
/// 3. Logarithmic queue congestion `1 + dom_share * ln(N / k)` when stronger unsold listings fill
///    deep competing supply (`total_matches`).
/// 4. Continuous implied fast-clear ("steal") price via posted-price hazard elasticity (`eta = 4.5`)
///    to reach ~12h expected clear time (`P_24 ~ 86%`), naturally revealing when clearing value
///    drops below PoE 2's ~1 Ex gear trade-friction floor without artificial price clamps.
#[allow(clippy::too_many_arguments)]
pub(super) fn compute_sellability_metrics_scratch(
    inliers: &[WeightedInlier],
    comps_inlier: &[ComparableListing],
    target: &ItemFeatures,
    h_target: f64,
    target_q: f64,
    use_domain_q: bool,
    fair_ex: f64,
    patient_ex: f64,
    total_matches: u64,
    front_idx: &mut Vec<usize>,
    age_buf: &mut Vec<f64>,
    inst_age_buf: &mut Vec<f64>,
) -> Option<SellabilityInfo> {
    if inliers.is_empty()
        || inliers.len() != comps_inlier.len()
        || !fair_ex.is_finite()
        || fair_ex <= 0.0
    {
        return None;
    }

    let front_cap = patient_ex.max(fair_ex) * 1.05;
    front_idx.clear();
    for (i, x) in inliers.iter().enumerate() {
        let age_h = comps_inlier[i].age_hours;
        if x.price_ex <= front_cap && age_h.is_finite() && age_h >= 0.0 {
            front_idx.push(i);
        }
    }
    if front_idx.len() < 3 {
        front_idx.clear();
        for (i, c) in comps_inlier.iter().enumerate() {
            if c.age_hours.is_finite() && c.age_hours >= 0.0 {
                front_idx.push(i);
            }
        }
    }
    if front_idx.is_empty() {
        return None;
    }

    // Prefer binding Instant Buyout listings on the active front when >= 3 exist.
    age_buf.clear();
    inst_age_buf.clear();
    for &i in front_idx.iter() {
        let age_h = comps_inlier[i].age_hours;
        age_buf.push(age_h);
        if inliers[i].is_instant {
            inst_age_buf.push(age_h);
        }
    }
    let front_median_age_hours = if inst_age_buf.len() >= 3 {
        median_in_place_unstable(inst_age_buf)
    } else {
        median_in_place_unstable(age_buf)
    };

    // McFadden discrete-choice buyer preference across surviving active-front listings,
    // including explicit price utility `-PRICE_LOGIT_ETA * ln(price_i / fair_ex)` so overpriced
    // stronger listings do not falsely crush buyer choice while cheaper undercuts do.
    let mut dominating_front_count = 0usize;
    let mut competing_front_count = 0usize;
    let mut exp_adv_sum = 0.0f64;
    let dom_price_cap = fair_ex * 1.15;
    const LOGIT_BETA: f64 = 1.5;
    const PRICE_LOGIT_ETA: f64 = 1.2;
    let skip_quality_adv =
        target.is_unique || target.unidentified || !is_offline_model_category(&target.category);

    for &i in front_idx.iter() {
        let x = &inliers[i];
        let adv = if skip_quality_adv {
            0.0
        } else {
            let q_log = 1.4 * (x.quality - target_q);
            if !use_domain_q {
                let h_diff = x.h_score - h_target;
                if q_log > 0.0 || h_diff > 0.0 {
                    q_log.max(h_diff)
                } else {
                    0.5 * (q_log + h_diff)
                }
            } else {
                q_log
            }
        };
        if x.price_ex <= dom_price_cap {
            if adv > 0.15 {
                dominating_front_count += 1;
            }
            if adv >= -0.15 {
                competing_front_count += 1;
            }
        }
        let price_term = if x.price_ex > 0.0 {
            (x.price_ex / fair_ex).ln().clamp(-1.0, 1.0)
        } else {
            0.0
        };
        let utility =
            (LOGIT_BETA * adv.clamp(-1.2, 2.0) - PRICE_LOGIT_ETA * price_term).clamp(-1.8, 3.0);
        exp_adv_sum += utility.exp();
    }

    let front_count = front_idx.len();
    let dominating_share = (dominating_front_count as f64 / front_count as f64).clamp(0.0, 1.0);
    let competing_share = (competing_front_count as f64 / front_count as f64).clamp(0.0, 1.0);
    let mean_exp_adv = (exp_adv_sum / front_count as f64).max(1e-6);
    let choice_weight = (1.0 / mean_exp_adv).clamp(0.05, 2.5);

    // Logarithmic queue congestion across competing equal-or-better listings in deep supply
    // (weighted stronger for strictly dominating listings, plus moderate congestion when
    // thousands of identical stale commodities sit unsold at the exact same floor).
    let n_total = total_matches.max(front_count as u64) as f64;
    let queue_ratio = (n_total / front_count as f64).max(1.0);
    let stale_equal_weight = ((front_median_age_hours - 18.0) / 54.0).clamp(0.0, 0.55);
    let eff_cong_share = dominating_share.max(competing_share * stale_equal_weight);
    let congestion = 1.0 + eff_cong_share * queue_ratio.ln();

    // Gamma-Poisson conjugate shrinkage on baseline survival age when `front_count < 4`, so a
    // single 10-minute-old listing cannot claim 100% 24h sell probability.
    let prior_age_h = 24.0_f64;
    let prior_pseudo = if front_count < 4 { 2.0 } else { 0.0 };
    let eff_median_age_hours = (front_count as f64 * front_median_age_hours.max(0.5)
        + prior_pseudo * prior_age_h)
        / (front_count as f64 + prior_pseudo);
    let lambda_front = std::f64::consts::LN_2 / eff_median_age_hours.max(0.5);
    let lambda_eff = (lambda_front * choice_weight / congestion).max(1e-6);
    let expected_sell_hours = 1.0 / lambda_eff;
    let sell_prob_24h = (1.0 - (-24.0 * lambda_eff).exp()).clamp(0.0, 1.0);

    const TAU_CLEAR_HOURS: f64 = 12.0;
    const PRICE_ELASTICITY: f64 = 4.5;
    let clear_price_ex = if expected_sell_hours <= TAU_CLEAR_HOURS {
        fair_ex
    } else {
        fair_ex * (TAU_CLEAR_HOURS / expected_sell_hours).powf(1.0 / PRICE_ELASTICITY)
    };

    // Real PoE 2 rare/gear trade friction (~1 Ex minimum practical clearing unit)
    let below_trade_friction = clear_price_ex < 0.95 && sell_prob_24h < 0.15;

    Some(SellabilityInfo {
        front_median_age_hours,
        front_count,
        dominating_front_count,
        dominating_share,
        choice_weight,
        expected_sell_hours,
        sell_prob_24h,
        clear_price_ex,
        below_trade_friction,
    })
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(super) fn compute_sellability_metrics(
    inliers: &[WeightedInlier],
    comps_inlier: &[ComparableListing],
    target: &ItemFeatures,
    h_target: f64,
    target_q: f64,
    use_domain_q: bool,
    fair_ex: f64,
    patient_ex: f64,
    total_matches: u64,
) -> Option<SellabilityInfo> {
    let mut front_idx = Vec::with_capacity(inliers.len());
    let mut age_buf = Vec::with_capacity(inliers.len());
    let mut inst_age_buf = Vec::with_capacity(inliers.len());
    compute_sellability_metrics_scratch(
        inliers,
        comps_inlier,
        target,
        h_target,
        target_q,
        use_domain_q,
        fair_ex,
        patient_ex,
        total_matches,
        &mut front_idx,
        &mut age_buf,
        &mut inst_age_buf,
    )
}

#[inline]
fn median_in_place_unstable(vals: &mut [f64]) -> f64 {
    let n = vals.len();
    if n == 0 {
        return 0.0;
    }
    let mid = n / 2;
    let (_, mid_val, _) = vals.select_nth_unstable_by(mid, f64::total_cmp);
    let hi = *mid_val;
    if !n.is_multiple_of(2) {
        hi
    } else {
        let lo = vals[..mid]
            .iter()
            .copied()
            .max_by(f64::total_cmp)
            .unwrap_or(hi);
        0.5 * (lo + hi)
    }
}

fn format_bucket_label(min_ex: f64, max_ex: f64, div_rate: f64) -> String {
    let lo = format_price_ex(min_ex, div_rate);
    if (max_ex - min_ex).abs() <= 1e-6 * max_ex.max(1.0) {
        return lo;
    }
    let hi = format_price_ex(max_ex, div_rate);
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

pub(super) fn build_price_histogram_inliers(
    inliers: &[WeightedInlier],
    div_rate: f64,
) -> Vec<PriceBucket> {
    if inliers.is_empty() {
        return Vec::new();
    }

    // 1. Sort positive finite inlier prices and merge identical / near-identical prices
    // (within 3% relative width or same formatted display label) into discrete price clusters.
    let mut sorted: Vec<(f64, bool)> = inliers
        .iter()
        .filter(|x| x.price_ex.is_finite() && x.price_ex > 0.0)
        .map(|x| (x.price_ex, x.is_instant))
        .collect();
    if sorted.is_empty() {
        return Vec::new();
    }
    sorted.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));

    struct PriceCluster {
        min_ex: f64,
        max_ex: f64,
        count: usize,
        instant_count: usize,
        anchor_label: String,
    }

    let mut clusters: Vec<PriceCluster> = Vec::new();
    for &(price, is_instant) in &sorted {
        if let Some(last) = clusters.last_mut() {
            if (price - last.min_ex) <= last.min_ex * 0.03 {
                last.max_ex = price;
                last.count += 1;
                if is_instant {
                    last.instant_count += 1;
                }
                continue;
            }
            let lbl = format_price_ex(price, div_rate);
            if last.anchor_label == lbl {
                last.max_ex = price;
                last.count += 1;
                if is_instant {
                    last.instant_count += 1;
                }
                continue;
            }
            clusters.push(PriceCluster {
                min_ex: price,
                max_ex: price,
                count: 1,
                instant_count: usize::from(is_instant),
                anchor_label: lbl,
            });
        } else {
            clusters.push(PriceCluster {
                min_ex: price,
                max_ex: price,
                count: 1,
                instant_count: usize::from(is_instant),
                anchor_label: format_price_ex(price, div_rate),
            });
        }
    }

    // 2. Collapsed / discrete markets (1, 2, or 3 distinct price points):
    // emit those exact 1–3 populated bars instead of slicing empty dead rows between them.
    if clusters.len() <= 3 {
        return clusters
            .into_iter()
            .map(|c| PriceBucket {
                label: format_bucket_label(c.min_ex, c.max_ex, div_rate),
                min_ex: c.min_ex,
                max_ex: c.max_ex,
                count: c.count,
                instant_count: c.instant_count,
            })
            .collect();
    }

    // 3. Continuous multi-price distribution: try uniform / log-spaced binning across [min, max].
    // Defer `format_bucket_label` string formatting until `empty_count <= 1` is confirmed.
    let min_p = sorted.first().expect("non-empty").0;
    let max_p = sorted.last().expect("non-empty").0;
    let num_buckets = clusters.len().min(6);
    let use_log = min_p > 0.0 && (max_p / min_p) > 2.5;
    let lo_coord = if use_log { min_p.ln() } else { min_p };
    let hi_coord = if use_log { max_p.ln() } else { max_p };
    let span = (hi_coord - lo_coord).max(1e-9);

    let mut raw_bins = [(0.0f64, 0.0f64, 0usize, 0usize); 6];
    for (i, bin) in raw_bins.iter_mut().enumerate().take(num_buckets) {
        let c0 = lo_coord + span * (i as f64) / (num_buckets as f64);
        let c1 = lo_coord + span * ((i + 1) as f64) / (num_buckets as f64);
        bin.0 = if use_log { c0.exp() } else { c0 };
        bin.1 = if use_log { c1.exp() } else { c1 };
    }

    for &(price, is_instant) in &sorted {
        let c = if use_log { price.ln() } else { price };
        let frac = ((c - lo_coord) / span).clamp(0.0, 1.0);
        let idx = ((frac * (num_buckets as f64)).floor() as usize).min(num_buckets - 1);
        raw_bins[idx].2 += 1;
        if is_instant {
            raw_bins[idx].3 += 1;
        }
    }

    // At most 1 empty bin preserves genuine bimodal valleys and continuous 6-bin distributions.
    let empty_count = raw_bins[..num_buckets].iter().filter(|b| b.2 == 0).count();
    if empty_count <= 1 {
        return raw_bins[..num_buckets]
            .iter()
            .map(|&(b_min, b_max, count, instant_count)| PriceBucket {
                label: format_bucket_label(b_min, b_max, div_rate),
                min_ex: b_min,
                max_ex: b_max,
                count,
                instant_count,
            })
            .collect();
    }

    // 4. Heavily gapped / outlier-stretched market (2+ dead empty bins):
    // partition the sorted clusters at the largest log-price gaps into up to 6 populated groups
    // so the real market body expands cleanly instead of getting squished behind walls of 0s.
    let target_k = clusters.len().min(6);
    if clusters.len() == target_k {
        return clusters
            .into_iter()
            .map(|c| PriceBucket {
                label: format_bucket_label(c.min_ex, c.max_ex, div_rate),
                min_ex: c.min_ex,
                max_ex: c.max_ex,
                count: c.count,
                instant_count: c.instant_count,
            })
            .collect();
    }

    let mut gaps: Vec<(usize, f64)> = (0..clusters.len() - 1)
        .map(|i| {
            let gap = (clusters[i + 1].min_ex / clusters[i].max_ex.max(1e-9))
                .ln()
                .max(0.0);
            (i + 1, gap)
        })
        .collect();
    gaps.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let mut splits: Vec<usize> = gaps
        .into_iter()
        .take(target_k - 1)
        .map(|(idx, _)| idx)
        .collect();
    splits.sort_unstable();

    let mut adaptive = Vec::with_capacity(target_k);
    let mut start = 0usize;
    for end in splits.into_iter().chain(std::iter::once(clusters.len())) {
        let slice = &clusters[start..end];
        let b_min = slice.first().expect("non-empty slice").min_ex;
        let b_max = slice.last().expect("non-empty slice").max_ex;
        let count: usize = slice.iter().map(|c| c.count).sum();
        let instant_count: usize = slice.iter().map(|c| c.instant_count).sum();
        adaptive.push(PriceBucket {
            label: format_bucket_label(b_min, b_max, div_rate),
            min_ex: b_min,
            max_ex: b_max,
            count,
            instant_count,
        });
        start = end;
    }
    adaptive
}

/// Outlier-immune Theil-Sen slope on the `[10%, trim_hi]` residual core of `logs - scores`.
/// Trimming top 20–25% of residuals guarantees immunity to Attack D (25% upper trolls).
pub(super) fn residual_core_theil_sen_slope_scratch(
    logs: &[f64],
    scores: &[f64],
    min_dx: f64,
    trim_hi: f64,
    order: &mut Vec<(f64, usize)>,
    pair_sw: &mut Vec<(f64, f64)>,
) -> Option<f64> {
    let n = logs.len();
    if n < 5 {
        return None;
    }
    order.clear();
    order.extend(
        logs.iter()
            .zip(scores.iter())
            .enumerate()
            .map(|(i, (&y, &h))| (y - h, i)),
    );
    order.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let lo = (0.10 * (n as f64)) as usize;
    let hi = ((trim_hi * (n as f64)) as usize).max(lo + 4).min(n);
    let core_raw = &order[lo..hi];
    let step = (core_raw.len() / 64).max(1);
    let mut core_pts = [(0.0f64, 0.0f64); 128];
    let mut k = 0usize;
    if step == 1 {
        for &(_, idx) in core_raw {
            if k < core_pts.len() {
                core_pts[k] = (logs[idx], scores[idx]);
                k += 1;
            }
        }
    } else {
        for &(_, idx) in core_raw.iter().step_by(step) {
            if k < core_pts.len() {
                core_pts[k] = (logs[idx], scores[idx]);
                k += 1;
            }
        }
    }
    pair_sw.clear();
    pair_sw.reserve((k * k.saturating_sub(1)) / 2);
    for a in 0..k {
        let (ya, ha) = core_pts[a];
        for &(yb, hb) in &core_pts[a + 1..k] {
            let dh = hb - ha;
            if dh.abs() >= min_dx {
                pair_sw.push(((yb - ya) / dh, dh.abs()));
            }
        }
    }
    if pair_sw.is_empty() {
        return None;
    }
    pair_sw.sort_by(|a, b| a.0.total_cmp(&b.0));
    Some(weighted_quantile(pair_sw, 0.50))
}

/// Weighted core-trimmed `[10%, trim_hi]` residual Theil-Sen slope for the hardened fallback path.
#[allow(clippy::too_many_arguments)]
pub(super) fn weighted_core_theil_sen_slope_scratch(
    logs: &[f64],
    quals: &[f64],
    weights: &[f64],
    min_dq: f64,
    max_slope: f64,
    trim_hi: f64,
    order: &mut Vec<(f64, usize)>,
    slopes: &mut Vec<f64>,
    pair_sw: &mut Vec<(f64, f64)>,
) -> f64 {
    let n = logs.len();
    if n < 5 || max_slope <= 0.0 {
        return 0.0;
    }
    let b0 = core_trimmed_theil_sen_slope_scratch(logs, quals, max_slope, order, slopes);
    order.clear();
    order.extend(
        logs.iter()
            .zip(quals.iter())
            .enumerate()
            .map(|(i, (&y, &q))| (y - b0 * q, i)),
    );
    order.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let lo = (0.10 * (n as f64)) as usize;
    let hi = ((trim_hi * (n as f64)) as usize).max(lo + 4).min(n);
    let core_raw = &order[lo..hi];
    let step = (core_raw.len() / 64).max(1);
    let mut core_pts = [(0.0f64, 0.0f64, 0.0f64); 128];
    let mut k = 0usize;
    if step == 1 {
        for &(_, idx) in core_raw {
            if k < core_pts.len() {
                core_pts[k] = (logs[idx], quals[idx], weights[idx].max(1e-9).sqrt());
                k += 1;
            }
        }
    } else {
        for &(_, idx) in core_raw.iter().step_by(step) {
            if k < core_pts.len() {
                core_pts[k] = (logs[idx], quals[idx], weights[idx].max(1e-9).sqrt());
                k += 1;
            }
        }
    }
    pair_sw.clear();
    pair_sw.reserve((k * k.saturating_sub(1)) / 2);
    for a in 0..k {
        let (ya, qa, swa) = core_pts[a];
        for &(yb, qb, swb) in &core_pts[a + 1..k] {
            let dq = qb - qa;
            if dq.abs() >= min_dq {
                let s = (yb - ya) / dq;
                let w = swa * swb * dq.abs();
                if s.is_finite() && w.is_finite() && w > 0.0 {
                    pair_sw.push((s, w));
                }
            }
        }
    }
    if pair_sw.is_empty() {
        return b0;
    }
    pair_sw.sort_by(|a, b| a.0.total_cmp(&b.0));
    weighted_quantile(pair_sw, 0.50).clamp(0.0, max_slope)
}

/// Unattenuated AND Attack-D-immune 2-step residual-core Theil-Sen slope for domain quality scores.
pub(super) fn two_step_core_theil_sen_slope_scratch(
    logs: &[f64],
    quals: &[f64],
    max_slope: f64,
    trim_hi: f64,
    order: &mut Vec<(f64, usize)>,
    slopes: &mut Vec<f64>,
    pair_sw: &mut Vec<(f64, f64)>,
) -> f64 {
    let n = logs.len();
    if n < 5 || max_slope <= 0.0 {
        return 0.0;
    }
    let b0 = core_trimmed_theil_sen_slope_scratch(logs, quals, max_slope, order, slopes);
    order.clear();
    order.extend(
        logs.iter()
            .zip(quals.iter())
            .enumerate()
            .map(|(i, (&y, &q))| (y - b0 * q, i)),
    );
    order.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let lo = (0.10 * (n as f64)) as usize;
    let hi = ((trim_hi * (n as f64)) as usize).max(lo + 4).min(n);
    let core_raw = &order[lo..hi];
    let step = (core_raw.len() / 64).max(1);
    let mut core_pts = [(0.0f64, 0.0f64); 128];
    let mut k = 0usize;
    if step == 1 {
        for &(_, idx) in core_raw {
            if k < core_pts.len() {
                core_pts[k] = (logs[idx], quals[idx]);
                k += 1;
            }
        }
    } else {
        for &(_, idx) in core_raw.iter().step_by(step) {
            if k < core_pts.len() {
                core_pts[k] = (logs[idx], quals[idx]);
                k += 1;
            }
        }
    }
    pair_sw.clear();
    pair_sw.reserve((k * k.saturating_sub(1)) / 2);
    for a in 0..k {
        let (ya, qa) = core_pts[a];
        for &(yb, qb) in &core_pts[a + 1..k] {
            let dq = qb - qa;
            if dq.abs() >= 0.10 {
                pair_sw.push(((yb - ya) / dq, dq.abs()));
            }
        }
    }
    if pair_sw.is_empty() {
        return b0;
    }
    pair_sw.sort_by(|a, b| a.0.total_cmp(&b.0));
    weighted_quantile(pair_sw, 0.50).clamp(0.0, max_slope)
}

/// Returns `(median, sig_all, sig_left, sig_right)` using unbloated one-sided half-MAD scales,
/// computing `sig_all` in O(N/2) by merging the two already-sorted halves around `med` with
/// zero secondary sort and zero deviation buffer.
pub(super) fn robust_half_mads_scratch(
    res: &[f64],
    floor: f64,
    sort_buf: &mut Vec<f64>,
) -> (f64, f64, f64, f64) {
    sort_buf.clear();
    sort_buf.extend_from_slice(res);
    sort_buf.sort_unstable_by(f64::total_cmp);
    let n = sort_buf.len();
    let med = median_sorted(sort_buf);

    // Since `sort_buf` is ascending and `med` splits `sort_buf[0..mid]` (<= med) from
    // `sort_buf[mid..n]` (>= med), `med - sort_buf[0..mid]` in reverse and `sort_buf[mid..n] - med`
    // forward are both already sorted non-decreasing. Merge up to `mid` in O(N/2).
    let med_abs = if n <= 1 {
        0.0
    } else {
        let mid = n / 2;
        let mut li = mid;
        let mut ri = mid;
        let mut prev = 0.0f64;
        let mut curr = 0.0f64;
        for _ in 0..=mid {
            prev = curr;
            let take_left = if li == 0 {
                false
            } else if ri == n {
                true
            } else {
                (med - sort_buf[li - 1]) <= (sort_buf[ri] - med)
            };
            if take_left {
                li -= 1;
                curr = med - sort_buf[li];
            } else {
                curr = sort_buf[ri] - med;
                ri += 1;
            }
        }
        if !n.is_multiple_of(2) {
            curr
        } else {
            0.5 * (prev + curr)
        }
    };
    let sig_all = (1.4826 * med_abs).max(floor);

    // For sorted ascending values `s[i] <= med`, `med - s[i]` is descending, so its ascending
    // order is exact reverse of `sort_buf[0..left_len]`.
    let left_len = sort_buf.partition_point(|&r| r <= med);
    let sig_left = if left_len >= 3 {
        let mid = left_len / 2;
        let med_l = if !left_len.is_multiple_of(2) {
            med - sort_buf[mid]
        } else {
            0.5 * ((med - sort_buf[mid]) + (med - sort_buf[mid - 1]))
        };
        (1.4826 * med_l).max(floor)
    } else {
        sig_all
    };

    // For sorted ascending values `s[i] >= med`, `s[i] - med` is already ascending!
    let right_start = sort_buf.partition_point(|&r| r < med);
    let right_len = n - right_start;
    let sig_right = if right_len >= 3 {
        let mid = right_len / 2;
        let med_r = if !right_len.is_multiple_of(2) {
            sort_buf[right_start + mid] - med
        } else {
            0.5 * ((sort_buf[right_start + mid - 1] - med) + (sort_buf[right_start + mid] - med))
        };
        (1.4826 * med_r).max(floor)
    } else {
        sig_all
    };

    (med, sig_all, sig_left, sig_right)
}

/// Outlier-immune preliminary Theil-Sen slope estimated on the `[10%, 75%]` price core.
/// Excluding the bottom 10% (lowball snipes) and top 25% (upper-tail troll dump tabs)
/// prevents large coordinated attacks from contaminating hedonic residual MAD estimation.
fn core_trimmed_theil_sen_slope_scratch(
    logs: &[f64],
    quals: &[f64],
    max_slope: f64,
    order: &mut Vec<(f64, usize)>,
    slopes: &mut Vec<f64>,
) -> f64 {
    let n = logs.len();
    if n < 5 || max_slope <= 0.0 {
        return 0.0;
    }
    order.clear();
    order.extend(logs.iter().enumerate().map(|(i, &y)| (y, i)));
    order.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let lo = (0.10 * (n as f64)) as usize;
    let hi = ((0.75 * (n as f64)) as usize).max(lo + 4).min(n);
    let core_raw = &order[lo..hi];
    let step = (core_raw.len() / 64).max(1);
    let mut core_pts = [(0.0f64, 0.0f64); 128];
    let mut k = 0usize;
    if step == 1 {
        for &(_, idx) in core_raw {
            if k < core_pts.len() {
                core_pts[k] = (logs[idx], quals[idx]);
                k += 1;
            }
        }
    } else {
        for &(_, idx) in core_raw.iter().step_by(step) {
            if k < core_pts.len() {
                core_pts[k] = (logs[idx], quals[idx]);
                k += 1;
            }
        }
    }
    slopes.clear();
    slopes.reserve((k * k.saturating_sub(1)) / 2);
    for a in 0..k {
        let (ya, qa) = core_pts[a];
        for &(yb, qb) in &core_pts[a + 1..k] {
            let dq = qb - qa;
            if dq.abs() >= 0.12 {
                slopes.push((yb - ya) / dq);
            }
        }
    }
    if slopes.is_empty() {
        return 0.0;
    }
    median_f64_in_place(slopes).clamp(0.0, max_slope)
}

#[inline]
pub(super) fn median_sorted(sorted: &[f64]) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let mid = sorted.len() / 2;
    if !sorted.len().is_multiple_of(2) {
        sorted[mid]
    } else {
        0.5 * (sorted[mid - 1] + sorted[mid])
    }
}

#[inline]
pub(super) fn quantile_sorted(sorted: &[f64], q: f64) -> f64 {
    let n = sorted.len();
    if n == 0 {
        return 0.0;
    }
    if n == 1 {
        return sorted[0];
    }
    let pos = q.clamp(0.0, 1.0) * ((n - 1) as f64);
    let lo = pos.floor() as usize;
    let hi = (lo + 1).min(n - 1);
    let frac = pos - (lo as f64);
    sorted[lo] * (1.0 - frac) + sorted[hi] * frac
}

/// Symmetric midpoint-interpolated weighted quantile over ascending `(value, weight)` pairs.
pub(super) fn weighted_quantile(sorted: &[(f64, f64)], q: f64) -> f64 {
    weighted_quantiles_sorted(sorted, [q])[0]
}

/// Single-pass symmetric midpoint-interpolated weighted quantiles for 2 ascending probabilities `q0 <= q1`.
pub(super) fn weighted_quantiles_2(sorted: &[(f64, f64)], q0: f64, q1: f64) -> (f64, f64) {
    let [r0, r1] = weighted_quantiles_sorted(sorted, [q0, q1]);
    (r0, r1)
}

/// Single-pass symmetric midpoint-interpolated weighted quantiles for 3 ascending probabilities `q0 <= q1 <= q2`.
pub(super) fn weighted_quantiles_3(
    sorted: &[(f64, f64)],
    q0: f64,
    q1: f64,
    q2: f64,
) -> (f64, f64, f64) {
    let [r0, r1, r2] = weighted_quantiles_sorted(sorted, [q0, q1, q2]);
    (r0, r1, r2)
}

fn weighted_quantiles_sorted<const K: usize>(sorted: &[(f64, f64)], qs: [f64; K]) -> [f64; K] {
    if sorted.is_empty() {
        return [0.0; K];
    }
    if sorted.len() == 1 {
        let v = if sorted[0].0.is_finite() {
            sorted[0].0
        } else {
            0.0
        };
        return [v; K];
    }
    let mut q_clamped = [0.0f64; K];
    for i in 0..K {
        q_clamped[i] = if qs[i].is_finite() {
            qs[i].clamp(0.0, 1.0)
        } else {
            0.5
        };
    }
    let mut total_w = 0.0f64;
    for &(_, w) in sorted {
        if w.is_finite() && w > 0.0 {
            total_w += w;
        }
    }
    if !total_w.is_finite() || total_w <= 0.0 {
        let vals: Vec<f64> = sorted
            .iter()
            .map(|(x, _)| *x)
            .filter(|x| x.is_finite())
            .collect();
        let med = median_f64(&vals);
        return [med; K];
    }

    let mut out = [sorted.last().map_or(0.0, |(x, _)| *x); K];
    let mut qi = 0usize;
    let mut cum = 0.0f64;
    let mut prev_c = 0.0f64;
    let mut prev_x = sorted[0].0;

    for (idx, &(x, raw_w)) in sorted.iter().enumerate() {
        let w = if raw_w.is_finite() && raw_w > 0.0 {
            raw_w
        } else {
            0.0
        };
        let c = (cum + 0.5 * w) / total_w;
        while qi < K && q_clamped[qi] <= c {
            out[qi] = if idx == 0 {
                x
            } else {
                let denom = (c - prev_c).max(1e-12);
                let t = ((q_clamped[qi] - prev_c) / denom).clamp(0.0, 1.0);
                prev_x + t * (x - prev_x)
            };
            qi += 1;
        }
        if qi >= K {
            break;
        }
        cum += w;
        prev_c = c;
        prev_x = x;
    }
    out
}
