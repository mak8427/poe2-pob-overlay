use super::market_filter::WeightedInlier;
use super::{ItemFeatures, format_price_ex};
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
    if inliers.is_empty()
        || inliers.len() != comps_inlier.len()
        || !fair_ex.is_finite()
        || fair_ex <= 0.0
    {
        return None;
    }

    let front_cap = patient_ex.max(fair_ex) * 1.05;
    let mut front_idx: Vec<usize> = inliers
        .iter()
        .enumerate()
        .filter(|(i, x)| {
            x.price_ex <= front_cap
                && comps_inlier[*i].age_hours.is_finite()
                && comps_inlier[*i].age_hours >= 0.0
        })
        .map(|(i, _)| i)
        .collect();
    if front_idx.len() < 3 {
        front_idx = (0..inliers.len())
            .filter(|&i| comps_inlier[i].age_hours.is_finite() && comps_inlier[i].age_hours >= 0.0)
            .collect();
    }
    if front_idx.is_empty() {
        return None;
    }

    // Prefer binding Instant Buyout listings on the active front when >= 3 exist
    let mut inst_ages: Vec<f64> = front_idx
        .iter()
        .filter(|&&i| inliers[i].is_instant)
        .map(|&i| comps_inlier[i].age_hours)
        .collect();
    let mut age_sample = if inst_ages.len() >= 3 {
        std::mem::take(&mut inst_ages)
    } else {
        front_idx
            .iter()
            .map(|&i| comps_inlier[i].age_hours)
            .collect()
    };
    age_sample.sort_by(f64::total_cmp);
    let front_median_age_hours = median_sorted(&age_sample);

    // McFadden discrete-choice buyer preference across surviving active-front listings,
    // including explicit price utility `-PRICE_LOGIT_ETA * ln(price_i / fair_ex)` so overpriced
    // stronger listings do not falsely crush buyer choice while cheaper undercuts do.
    let mut dominating_front_count = 0usize;
    let mut competing_front_count = 0usize;
    let mut exp_adv_sum = 0.0f64;
    let dom_price_cap = fair_ex * 1.15;
    const LOGIT_BETA: f64 = 1.5;
    const PRICE_LOGIT_ETA: f64 = 1.2;

    for &i in &front_idx {
        let x = &inliers[i];
        let adv = if target.is_unique {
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
    // (same formatted display label or within 3% relative width) into discrete price clusters.
    let mut sorted: Vec<(f64, bool)> = inliers
        .iter()
        .filter(|x| x.price_ex.is_finite() && x.price_ex > 0.0)
        .map(|x| (x.price_ex, x.is_instant))
        .collect();
    if sorted.is_empty() {
        return Vec::new();
    }
    sorted.sort_by(|a, b| a.0.total_cmp(&b.0));

    struct PriceCluster {
        min_ex: f64,
        max_ex: f64,
        count: usize,
        instant_count: usize,
        anchor_label: String,
    }

    let mut clusters: Vec<PriceCluster> = Vec::new();
    for &(price, is_instant) in &sorted {
        let lbl = format_price_ex(price, div_rate);
        if let Some(last) = clusters.last_mut() {
            let same_label = last.anchor_label == lbl;
            let within_tol = (price - last.min_ex) <= last.min_ex * 0.03;
            if same_label || within_tol {
                last.max_ex = price;
                last.count += 1;
                if is_instant {
                    last.instant_count += 1;
                }
                continue;
            }
        }
        clusters.push(PriceCluster {
            min_ex: price,
            max_ex: price,
            count: 1,
            instant_count: usize::from(is_instant),
            anchor_label: lbl,
        });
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
    let min_p = sorted.first().expect("non-empty").0;
    let max_p = sorted.last().expect("non-empty").0;
    let num_buckets = clusters.len().min(6);
    let use_log = min_p > 0.0 && (max_p / min_p) > 2.5;
    let lo_coord = if use_log { min_p.ln() } else { min_p };
    let hi_coord = if use_log { max_p.ln() } else { max_p };
    let span = (hi_coord - lo_coord).max(1e-9);

    let mut buckets: Vec<PriceBucket> = Vec::with_capacity(num_buckets);
    for i in 0..num_buckets {
        let c0 = lo_coord + span * (i as f64) / (num_buckets as f64);
        let c1 = lo_coord + span * ((i + 1) as f64) / (num_buckets as f64);
        let b_min = if use_log { c0.exp() } else { c0 };
        let b_max = if use_log { c1.exp() } else { c1 };
        buckets.push(PriceBucket {
            label: format_bucket_label(b_min, b_max, div_rate),
            min_ex: b_min,
            max_ex: b_max,
            count: 0,
            instant_count: 0,
        });
    }

    for &(price, is_instant) in &sorted {
        let c = if use_log { price.ln() } else { price };
        let frac = ((c - lo_coord) / span).clamp(0.0, 1.0);
        let idx = ((frac * (num_buckets as f64)).floor() as usize).min(num_buckets - 1);
        buckets[idx].count += 1;
        if is_instant {
            buckets[idx].instant_count += 1;
        }
    }

    // At most 1 empty bin preserves genuine bimodal valleys and continuous 6-bin distributions.
    let empty_count = buckets.iter().filter(|b| b.count == 0).count();
    if empty_count <= 1 {
        return buckets;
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
    gaps.sort_by(|a, b| b.1.total_cmp(&a.1));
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
    order: &mut Vec<usize>,
    pair_sw: &mut Vec<(f64, f64)>,
) -> Option<f64> {
    let n = logs.len();
    if n < 5 {
        return None;
    }
    order.clear();
    order.extend(0..n);
    order.sort_by(|&a, &b| (logs[a] - scores[a]).total_cmp(&(logs[b] - scores[b])));
    let lo = (0.10 * (n as f64)) as usize;
    let hi = ((trim_hi * (n as f64)) as usize).max(lo + 4).min(n);
    let core_raw = &order[lo..hi];
    let step = (core_raw.len() / 64).max(1);
    let k = core_raw.len().div_ceil(step);
    pair_sw.clear();
    pair_sw.reserve((k * k.saturating_sub(1)) / 2);
    for (a, &ia) in core_raw.iter().step_by(step).enumerate() {
        let ha = scores[ia];
        let ya = logs[ia];
        for &ib in core_raw.iter().step_by(step).skip(a + 1) {
            let dh = scores[ib] - ha;
            if dh.abs() >= min_dx {
                pair_sw.push(((logs[ib] - ya) / dh, dh.abs()));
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
    order: &mut Vec<usize>,
    slopes: &mut Vec<f64>,
    pair_sw: &mut Vec<(f64, f64)>,
) -> f64 {
    let n = logs.len();
    if n < 5 || max_slope <= 0.0 {
        return 0.0;
    }
    let b0 = core_trimmed_theil_sen_slope_scratch(logs, quals, max_slope, order, slopes);
    order.clear();
    order.extend(0..n);
    order.sort_by(|&a, &b| (logs[a] - b0 * quals[a]).total_cmp(&(logs[b] - b0 * quals[b])));
    let lo = (0.10 * (n as f64)) as usize;
    let hi = ((trim_hi * (n as f64)) as usize).max(lo + 4).min(n);
    let core_raw = &order[lo..hi];
    let step = (core_raw.len() / 64).max(1);
    let k = core_raw.len().div_ceil(step);
    pair_sw.clear();
    pair_sw.reserve((k * k.saturating_sub(1)) / 2);
    for (a, &ia) in core_raw.iter().step_by(step).enumerate() {
        let qa = quals[ia];
        let ya = logs[ia];
        let wa = weights[ia].max(1e-9);
        for &ib in core_raw.iter().step_by(step).skip(a + 1) {
            let dq = quals[ib] - qa;
            if dq.abs() >= min_dq {
                let s = (logs[ib] - ya) / dq;
                let w = (wa * weights[ib].max(1e-9)).sqrt() * dq.abs();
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
    order: &mut Vec<usize>,
    slopes: &mut Vec<f64>,
    pair_sw: &mut Vec<(f64, f64)>,
) -> f64 {
    let n = logs.len();
    if n < 5 || max_slope <= 0.0 {
        return 0.0;
    }
    let b0 = core_trimmed_theil_sen_slope_scratch(logs, quals, max_slope, order, slopes);
    order.clear();
    order.extend(0..n);
    order.sort_by(|&a, &b| (logs[a] - b0 * quals[a]).total_cmp(&(logs[b] - b0 * quals[b])));
    let lo = (0.10 * (n as f64)) as usize;
    let hi = ((trim_hi * (n as f64)) as usize).max(lo + 4).min(n);
    let core_raw = &order[lo..hi];
    let step = (core_raw.len() / 64).max(1);
    let k = core_raw.len().div_ceil(step);
    pair_sw.clear();
    pair_sw.reserve((k * k.saturating_sub(1)) / 2);
    for (a, &ia) in core_raw.iter().step_by(step).enumerate() {
        let qa = quals[ia];
        let ya = logs[ia];
        for &ib in core_raw.iter().step_by(step).skip(a + 1) {
            let dq = quals[ib] - qa;
            if dq.abs() >= 0.10 {
                pair_sw.push(((logs[ib] - ya) / dq, dq.abs()));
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
/// reusing scratch buffers and computing one-sided medians in O(log N) directly from sorted values.
pub(super) fn robust_half_mads_scratch(
    res: &[f64],
    floor: f64,
    sort_buf: &mut Vec<f64>,
    dev_buf: &mut Vec<f64>,
) -> (f64, f64, f64, f64) {
    sort_buf.clear();
    sort_buf.extend_from_slice(res);
    sort_buf.sort_by(f64::total_cmp);
    let med = median_sorted(sort_buf);

    dev_buf.clear();
    for &r in sort_buf.iter() {
        dev_buf.push((r - med).abs());
    }
    dev_buf.sort_by(f64::total_cmp);
    let sig_all = (1.4826 * median_sorted(dev_buf)).max(floor);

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
    let right_len = sort_buf.len() - right_start;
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
    order: &mut Vec<usize>,
    slopes: &mut Vec<f64>,
) -> f64 {
    let n = logs.len();
    if n < 5 || max_slope <= 0.0 {
        return 0.0;
    }
    order.clear();
    order.extend(0..n);
    order.sort_by(|&a, &b| logs[a].total_cmp(&logs[b]));
    let lo = (0.10 * (n as f64)) as usize;
    let hi = ((0.75 * (n as f64)) as usize).max(lo + 4).min(n);
    let core_raw = &order[lo..hi];
    let step = (core_raw.len() / 64).max(1);
    let k = core_raw.len().div_ceil(step);
    slopes.clear();
    slopes.reserve((k * k.saturating_sub(1)) / 2);
    for (a, &ia) in core_raw.iter().step_by(step).enumerate() {
        let qa = quals[ia];
        let ya = logs[ia];
        for &ib in core_raw.iter().step_by(step).skip(a + 1) {
            let dq = quals[ib] - qa;
            if dq.abs() >= 0.12 {
                slopes.push((logs[ib] - ya) / dq);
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
    if sorted.is_empty() {
        return 0.0;
    }
    if sorted.len() == 1 {
        return if sorted[0].0.is_finite() {
            sorted[0].0
        } else {
            0.0
        };
    }
    let q = if q.is_finite() {
        q.clamp(0.0, 1.0)
    } else {
        0.5
    };
    let total_w: f64 = sorted
        .iter()
        .map(|(_, w)| if w.is_finite() && *w > 0.0 { *w } else { 0.0 })
        .sum();
    if !total_w.is_finite() || total_w <= 0.0 {
        let vals: Vec<f64> = sorted
            .iter()
            .map(|(x, _)| *x)
            .filter(|x| x.is_finite())
            .collect();
        return median_f64(&vals);
    }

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
        if idx == 0 {
            if q <= c {
                return x;
            }
        } else if q <= c {
            let denom = (c - prev_c).max(1e-12);
            let t = ((q - prev_c) / denom).clamp(0.0, 1.0);
            return prev_x + t * (x - prev_x);
        }
        cum += w;
        prev_c = c;
        prev_x = x;
    }
    sorted.last().map_or(0.0, |(x, _)| *x)
}
