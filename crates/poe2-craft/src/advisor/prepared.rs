//! Pre-scored, pre-weighted modifier views (`PreparedMod`) and zero-allocation roll/unveil evaluators.

use std::collections::{HashMap, HashSet};

use super::scorer::{BuildModScorer, friendly_group_name, tier_quality_factor};
use crate::data::{AffixSlot, CraftMod, CraftPool, EligibleMod, ModPoolKind};
use crate::rules::{
    SideOmen, filter_homogenising_pool_with_pool, unveil_3_without_replacement_prob,
};
use crate::weights::{
    ALPHA_HI, ALPHA_LO, ALPHA_MID, GroupWeightCurve, ProbabilityEstimate, WeightProvenance,
    WeightTable, ensure_unweighted_envelope, tier_decay_prior,
};
use poe2_core::text::clamp_prob;

#[derive(Clone)]
pub(super) struct PreparedMod<'a> {
    pub(super) em: EligibleMod<'a>,
    pub(super) score: f64,
    pub(super) value: f64,
    pub(super) is_target: bool,
    pub(super) w_mid: f64,
    pub(super) w_lo_sweep: f64,
    pub(super) w_hi_sweep: f64,
    pub(super) prov: WeightProvenance,
    /// Highest rollable mod level `<= ilvl` in this `(group, slot)` among non-Veiled mods.
    pub(super) group_max_level_item: u8,
    /// Highest rollable mod level `<= ilvl` in this `(group, slot)` across `Item + Veiled` mods.
    pub(super) group_max_level_all: u8,
}

#[inline]
fn cached_mod_weight<'a>(
    em: &EligibleMod<'a>,
    weights: &WeightTable,
    bucket_lower: &str,
    has_exact: bool,
    curve_cache: &mut HashMap<(&'a str, bool), Option<GroupWeightCurve>>,
) -> (f64, WeightProvenance) {
    if has_exact
        && let Some(w) = weights.exact_override_for_lower_bucket(&em.mod_entry.id, bucket_lower)
    {
        return (w, WeightProvenance::CalibratedEst);
    }
    let is_uncal_pool = matches!(
        em.mod_entry.pool,
        ModPoolKind::Veiled | ModPoolKind::Bloodmarked | ModPoolKind::Jewel
    );
    let group = em.mod_entry.group.as_str();
    let curve = if group.is_empty() {
        None
    } else {
        *curve_cache
            .entry((group, is_uncal_pool))
            .or_insert_with(|| {
                weights.group_curve_for_lower_bucket(group, bucket_lower, is_uncal_pool)
            })
    };
    if let Some(c) = curve {
        (
            c.weight_for_tier(em.tier_rank, em.total_tiers_for_base),
            WeightProvenance::CalibratedEst,
        )
    } else {
        (
            tier_decay_prior(em.tier_rank, em.total_tiers_for_base, ALPHA_MID),
            WeightProvenance::UnweightedRange,
        )
    }
}

pub(super) fn prepare_mods_with_threshold<'a>(
    eligible: &[EligibleMod<'a>],
    existing_groups: &HashSet<&str>,
    scorer: &BuildModScorer,
    weights: &WeightTable,
    base_bucket: &str,
    include_veiled: bool,
) -> (Vec<PreparedMod<'a>>, f64) {
    // Cache score per distinct `(group, slot)` AND weight curve per `(group, is_uncal_pool)` —
    // all tiers of a group share the same curve and single-stat identity!
    let mut score_cache: HashMap<(&str, AffixSlot), f64> = HashMap::with_capacity(64);
    let mut curve_cache: HashMap<(&'a str, bool), Option<GroupWeightCurve>> =
        HashMap::with_capacity(64);
    let bucket_lower = base_bucket.trim().to_ascii_lowercase();
    let has_exact = weights.has_exact_overrides();
    let mut gmax_item: HashMap<(&str, AffixSlot), u8> = HashMap::with_capacity(64);
    let mut gmax_all: HashMap<(&str, AffixSlot), u8> = HashMap::with_capacity(64);
    let mut top_item_score = 0.0f64;
    let mut out = Vec::with_capacity(eligible.len());

    for em in eligible {
        let m = em.mod_entry;
        if !include_veiled && m.pool == ModPoolKind::Veiled {
            continue;
        }
        let slot = m.slot();
        let gkey = (m.group.as_str(), slot);
        let e_all = gmax_all.entry(gkey).or_insert(0);
        if m.level > *e_all {
            *e_all = m.level;
        }
        if m.pool != ModPoolKind::Veiled {
            let e_it = gmax_item.entry(gkey).or_insert(0);
            if m.level > *e_it {
                *e_it = m.level;
            }
        }

        let score = if !m.group.is_empty() && m.stats.len() <= 1 {
            *score_cache
                .entry((m.group.as_str(), slot))
                .or_insert_with(|| scorer.score_mod(m))
        } else {
            scorer.score_mod(m)
        };
        if m.pool != ModPoolKind::Veiled
            && (m.group.is_empty() || !existing_groups.contains(m.group.as_str()))
            && score > top_item_score
        {
            top_item_score = score;
        }
        let value = score * tier_quality_factor(em.tier_rank, em.total_tiers_for_base);
        let (w_mid, prov) =
            cached_mod_weight(em, weights, &bucket_lower, has_exact, &mut curve_cache);
        let (w_lo_sweep, w_hi_sweep) = if prov == WeightProvenance::UnweightedRange {
            (
                tier_decay_prior(em.tier_rank, em.total_tiers_for_base, ALPHA_LO),
                tier_decay_prior(em.tier_rank, em.total_tiers_for_base, ALPHA_HI),
            )
        } else {
            let p_mid = tier_decay_prior(em.tier_rank, em.total_tiers_for_base, ALPHA_MID);
            let p_lo = tier_decay_prior(em.tier_rank, em.total_tiers_for_base, ALPHA_LO);
            let p_hi = tier_decay_prior(em.tier_rank, em.total_tiers_for_base, ALPHA_HI);
            (
                (w_mid * (p_lo / p_mid)).max(1.0),
                (w_mid * (p_hi / p_mid)).max(1.0),
            )
        };
        out.push(PreparedMod {
            em: em.clone(),
            score,
            value,
            is_target: false,
            w_mid,
            w_lo_sweep,
            w_hi_sweep,
            prov,
            group_max_level_item: m.level,
            group_max_level_all: m.level,
        });
    }

    let threshold = if top_item_score <= 0.0 {
        0.55
    } else {
        (top_item_score * 0.72).clamp(0.42, 0.62)
    };
    for pm in &mut out {
        let gkey = (pm.em.mod_entry.group.as_str(), pm.em.mod_entry.slot());
        pm.group_max_level_item = gmax_item
            .get(&gkey)
            .copied()
            .unwrap_or(pm.em.mod_entry.level);
        pm.group_max_level_all = gmax_all
            .get(&gkey)
            .copied()
            .unwrap_or(pm.em.mod_entry.level);
        pm.is_target =
            pm.score >= threshold && (pm.em.tier_rank <= 3 || pm.em.total_tiers_for_base <= 3);
    }
    (out, threshold)
}

pub(super) fn prepare_mods<'a>(
    eligible: &[EligibleMod<'a>],
    scorer: &BuildModScorer,
    target_threshold: f64,
    weights: &WeightTable,
    base_bucket: &str,
) -> Vec<PreparedMod<'a>> {
    let mut score_cache: HashMap<(&str, AffixSlot), f64> = HashMap::with_capacity(64);
    let mut curve_cache: HashMap<(&'a str, bool), Option<GroupWeightCurve>> =
        HashMap::with_capacity(64);
    let bucket_lower = base_bucket.trim().to_ascii_lowercase();
    let has_exact = weights.has_exact_overrides();
    let mut gmax: HashMap<(&str, AffixSlot), u8> = HashMap::with_capacity(64);
    for em in eligible {
        let e = gmax
            .entry((em.mod_entry.group.as_str(), em.mod_entry.slot()))
            .or_insert(0);
        if em.mod_entry.level > *e {
            *e = em.mod_entry.level;
        }
    }
    let mut out = Vec::with_capacity(eligible.len());
    for em in eligible {
        let m = em.mod_entry;
        let slot = m.slot();
        let score = if !m.group.is_empty() && m.stats.len() <= 1 {
            *score_cache
                .entry((m.group.as_str(), slot))
                .or_insert_with(|| scorer.score_mod(m))
        } else {
            scorer.score_mod(m)
        };
        let value = score * tier_quality_factor(em.tier_rank, em.total_tiers_for_base);
        let is_target =
            score >= target_threshold && (em.tier_rank <= 3 || em.total_tiers_for_base <= 3);
        let (w_mid, prov) =
            cached_mod_weight(em, weights, &bucket_lower, has_exact, &mut curve_cache);
        let (w_lo_sweep, w_hi_sweep) = if prov == WeightProvenance::UnweightedRange {
            (
                tier_decay_prior(em.tier_rank, em.total_tiers_for_base, ALPHA_LO),
                tier_decay_prior(em.tier_rank, em.total_tiers_for_base, ALPHA_HI),
            )
        } else {
            let p_mid = tier_decay_prior(em.tier_rank, em.total_tiers_for_base, ALPHA_MID);
            let p_lo = tier_decay_prior(em.tier_rank, em.total_tiers_for_base, ALPHA_LO);
            let p_hi = tier_decay_prior(em.tier_rank, em.total_tiers_for_base, ALPHA_HI);
            (
                (w_mid * (p_lo / p_mid)).max(1.0),
                (w_mid * (p_hi / p_mid)).max(1.0),
            )
        };
        let ml = gmax
            .get(&(m.group.as_str(), slot))
            .copied()
            .unwrap_or(m.level);
        out.push(PreparedMod {
            em: em.clone(),
            score,
            value,
            is_target,
            w_mid,
            w_lo_sweep,
            w_hi_sweep,
            prov,
            group_max_level_item: ml,
            group_max_level_all: ml,
        });
    }
    out
}

/// Zero-alloc filter applying open slots, excluded groups slice, and PoE 2's Max-Tier Retention.
/// Accepts either `&[PreparedMod]` or `&[&PreparedMod]` (via `.iter().copied()`).
pub(super) fn filter_prepared_excluding_into<'a, 'b>(
    prepared: impl IntoIterator<Item = &'b PreparedMod<'a>>,
    excluded_groups: &[&str],
    allowed_slots: &[AffixSlot],
    floor: Option<u8>,
    use_all_pool_max: bool,
    out: &mut Vec<&'b PreparedMod<'a>>,
) {
    out.clear();
    let allow_p = allowed_slots.contains(&AffixSlot::Prefix);
    let allow_s = allowed_slots.contains(&AffixSlot::Suffix);

    for pm in prepared {
        let m = pm.em.mod_entry;
        let slot = m.slot();
        if !((slot == AffixSlot::Prefix && allow_p) || (slot == AffixSlot::Suffix && allow_s)) {
            continue;
        }
        if !m.group.is_empty() && excluded_groups.contains(&m.group.as_str()) {
            continue;
        }
        if let Some(min_lvl) = floor {
            let gmax = if use_all_pool_max {
                pm.group_max_level_all
            } else {
                pm.group_max_level_item
            };
            if m.level < min_lvl && !(gmax < min_lvl && m.level == gmax) {
                continue;
            }
        }
        out.push(pm);
    }
}

/// Zero-HashMap, zero-sort filter applying open slots, excluded groups, and PoE 2's
/// Max-Tier Retention in a single linear pass!
pub(super) fn filter_prepared_refs_for_roll<'a, 'b>(
    prepared: &[&'b PreparedMod<'a>],
    excluded_groups: &HashSet<&str>,
    allowed_slots: &[AffixSlot],
    floor: Option<u8>,
    use_all_pool_max: bool,
) -> Vec<&'b PreparedMod<'a>> {
    let allow_p = allowed_slots.contains(&AffixSlot::Prefix);
    let allow_s = allowed_slots.contains(&AffixSlot::Suffix);
    let mut out = Vec::with_capacity(prepared.len());

    for &pm in prepared {
        let m = pm.em.mod_entry;
        let slot = m.slot();
        if !((slot == AffixSlot::Prefix && allow_p) || (slot == AffixSlot::Suffix && allow_s)) {
            continue;
        }
        if !m.group.is_empty() && excluded_groups.contains(m.group.as_str()) {
            continue;
        }
        if let Some(min_lvl) = floor {
            let gmax = if use_all_pool_max {
                pm.group_max_level_all
            } else {
                pm.group_max_level_item
            };
            if m.level < min_lvl && !(gmax < min_lvl && m.level == gmax) {
                continue;
            }
        }
        out.push(pm);
    }
    out
}

/// Single-roll statistics for a single side filter (zero allocations).
fn single_roll_stats_prepared_side(
    filtered: &[&PreparedMod<'_>],
    slot_filter: Option<AffixSlot>,
) -> (ProbabilityEstimate, f64, f64, usize) {
    let mut count = 0usize;
    let mut tw_mid = 0.0f64;
    let mut tot_mid = 0.0f64;
    let mut val_w = 0.0f64;
    let mut hit_val_w = 0.0f64;
    let mut uncal_w = 0.0f64;
    let mut any_tgt_uncal = false;
    let mut tgt_count = 0usize;

    for pm in filtered {
        if let Some(sf) = slot_filter
            && pm.em.mod_entry.slot() != sf
        {
            continue;
        }
        count += 1;
        tot_mid += pm.w_mid;
        val_w += pm.w_mid * pm.value;
        if pm.prov == WeightProvenance::UnweightedRange {
            uncal_w += pm.w_mid;
            if pm.is_target {
                any_tgt_uncal = true;
            }
        }
        if pm.is_target {
            tgt_count += 1;
            tw_mid += pm.w_mid;
            hit_val_w += pm.w_mid * pm.value;
        }
    }

    if count == 0 || tot_mid <= 0.0 || tgt_count == 0 {
        return (ProbabilityEstimate::deterministic(0.0), 0.0, 0.0, count);
    }
    let exp_val = val_w / tot_mid;
    let avg_hit = if tw_mid > 0.0 {
        hit_val_w / tw_mid
    } else {
        0.5
    };
    if tgt_count == count {
        return (
            ProbabilityEstimate::deterministic(1.0),
            exp_val,
            avg_hit,
            count,
        );
    }

    let p_mid = clamp_prob(tw_mid / tot_mid);
    let calibrated = !any_tgt_uncal && (uncal_w / tot_mid) < 0.25;

    let prob = if calibrated {
        let nw = (tot_mid - tw_mid).max(0.0);
        let p_low = clamp_prob((0.85 * tw_mid) / (0.85 * tw_mid + 1.15 * nw));
        let p_high = clamp_prob((1.15 * tw_mid) / (1.15 * tw_mid + 0.85 * nw));
        ProbabilityEstimate {
            mid: p_mid,
            low: p_low.min(p_mid),
            high: p_high.max(p_mid),
            provenance: WeightProvenance::CalibratedEst,
        }
    } else {
        let mut tw_lo = 0.0f64;
        let mut tot_lo = 0.0f64;
        let mut tw_hi = 0.0f64;
        let mut tot_hi = 0.0f64;
        let mut all_single_tier = true;
        for pm in filtered {
            if let Some(sf) = slot_filter
                && pm.em.mod_entry.slot() != sf
            {
                continue;
            }
            if pm.em.total_tiers_for_base > 1 {
                all_single_tier = false;
            }
            tot_lo += pm.w_lo_sweep;
            tot_hi += pm.w_hi_sweep;
            if pm.is_target {
                tw_lo += pm.w_lo_sweep;
                tw_hi += pm.w_hi_sweep;
            }
        }
        let p_lo = if tot_lo > 0.0 {
            clamp_prob(tw_lo / tot_lo)
        } else {
            0.0
        };
        let p_hi = if tot_hi > 0.0 {
            clamp_prob(tw_hi / tot_hi)
        } else {
            0.0
        };
        ensure_unweighted_envelope(
            ProbabilityEstimate {
                mid: p_mid,
                low: p_lo.min(p_mid).min(p_hi),
                high: p_lo.max(p_mid).max(p_hi),
                provenance: WeightProvenance::UnweightedRange,
            },
            all_single_tier,
        )
    };

    (prob, exp_val, avg_hit, count)
}

/// Zero-alloc single-roll statistics honoring PoE 2's 50/50 Prefix/Suffix side selection
/// whenever BOTH sides are open (`allowed_slots` contains both `Prefix` and `Suffix`).
pub(super) fn single_roll_stats_mixed_slots(
    filtered: &[&PreparedMod<'_>],
    allowed_slots: &[AffixSlot],
) -> (ProbabilityEstimate, f64, f64) {
    if allowed_slots.contains(&AffixSlot::Prefix) && allowed_slots.contains(&AffixSlot::Suffix) {
        let (pp, ev_p, avg_p, cnt_p) =
            single_roll_stats_prepared_side(filtered, Some(AffixSlot::Prefix));
        let (ps, ev_s, avg_s, cnt_s) =
            single_roll_stats_prepared_side(filtered, Some(AffixSlot::Suffix));
        return match (cnt_p > 0, cnt_s > 0) {
            (true, true) => {
                let mid = clamp_prob(0.5 * pp.mid + 0.5 * ps.mid);
                let low = clamp_prob(0.5 * pp.low + 0.5 * ps.low).min(mid);
                let high = clamp_prob(0.5 * pp.high + 0.5 * ps.high).max(mid);
                let prov = pp.provenance.combine(ps.provenance);
                let ev = 0.5 * ev_p + 0.5 * ev_s;
                let avg_hit = if mid > 0.0 {
                    (0.5 * pp.mid * avg_p + 0.5 * ps.mid * avg_s) / mid
                } else {
                    0.0
                };
                (
                    ProbabilityEstimate {
                        mid,
                        low,
                        high,
                        provenance: prov,
                    },
                    ev,
                    avg_hit,
                )
            }
            (true, false) => (pp, ev_p, avg_p),
            (false, true) => (ps, ev_s, avg_s),
            (false, false) => (ProbabilityEstimate::deterministic(0.0), 0.0, 0.0),
        };
    }
    let (prob, ev, avg_hit, _) = single_roll_stats_prepared_side(filtered, None);
    (prob, ev, avg_hit)
}

/// Filters `PreparedMod` refs through legacy `filter_homogenising_pool_with_pool`.
pub(super) fn filter_prepared_homogenising<'a, 'b>(
    pool: &CraftPool,
    filtered: &[&'b PreparedMod<'a>],
    existing_mod_tags: &HashSet<&str>,
) -> Vec<&'b PreparedMod<'a>> {
    if existing_mod_tags.is_empty() || filtered.is_empty() {
        return filtered.to_vec();
    }
    let raw_cands: Vec<&'a CraftMod> = filtered.iter().map(|pm| pm.em.mod_entry).collect();
    let kept = filter_homogenising_pool_with_pool(&raw_cands, existing_mod_tags, Some(pool));
    if kept.len() == raw_cands.len() {
        return filtered.to_vec();
    }
    let kept_ids: HashSet<&str> = kept.into_iter().map(|m| m.id.as_str()).collect();
    filtered
        .iter()
        .copied()
        .filter(|pm| kept_ids.contains(pm.em.mod_entry.id.as_str()))
        .collect()
}

pub(super) fn greater_exalt_prob_prepared(
    pool: &CraftPool,
    filtered: &[&PreparedMod<'_>],
    open_prefixes: u8,
    open_suffixes: u8,
    side: Option<SideOmen>,
    base_tags: &HashSet<&str>,
) -> ProbabilityEstimate {
    let n = filtered.len();
    if n == 0 {
        return ProbabilityEstimate::deterministic(0.0);
    }
    let mut tot = 0.0f64;
    let mut uncal = 0.0f64;
    let mut any_tgt_uncal = false;
    let mut tgt_cnt = 0usize;
    let mut any_added_tags = false;

    for pm in filtered {
        tot += pm.w_mid;
        if pm.prov == WeightProvenance::UnweightedRange {
            uncal += pm.w_mid;
            if pm.is_target {
                any_tgt_uncal = true;
            }
        }
        if pm.is_target {
            tgt_cnt += 1;
        }
        if pool.mod_has_added_tags(pm.em.mod_entry) {
            any_added_tags = true;
        }
    }
    if tgt_cnt == 0 {
        return ProbabilityEstimate::deterministic(0.0);
    }
    if tgt_cnt == n {
        return ProbabilityEstimate::deterministic(1.0);
    }

    let calibrated = tot > 0.0 && !any_tgt_uncal && (uncal / tot) < 0.25;

    // Fast zero-clone path when single-side (or neither side can exhaust on roll 1) AND no mod adds dynamic tags!
    let is_mixed_both = side.is_none() && open_prefixes > 0 && open_suffixes > 0;
    let can_exhaust_side = match side {
        Some(SideOmen::Sinistral) => open_prefixes < 2,
        Some(SideOmen::Dextral) => open_suffixes < 2,
        None => open_prefixes == 1 || open_suffixes == 1,
    };
    if !any_added_tags && !can_exhaust_side && !is_mixed_both {
        let mut by_group: HashMap<&str, ([f64; 3], [f64; 3])> = HashMap::with_capacity(48);
        let mut total_w = [0.0f64; 3];
        let mut target_w = [0.0f64; 3];
        for pm in filtered {
            let ws = if calibrated {
                [
                    pm.w_mid,
                    if pm.is_target {
                        pm.w_mid * 0.85
                    } else {
                        pm.w_mid * 1.15
                    },
                    if pm.is_target {
                        pm.w_mid * 1.15
                    } else {
                        pm.w_mid * 0.85
                    },
                ]
            } else {
                [pm.w_mid, pm.w_lo_sweep, pm.w_hi_sweep]
            };
            let g = pm.em.mod_entry.group.as_str();
            let entry = by_group.entry(g).or_insert(([0.0; 3], [0.0; 3]));
            for k in 0..3 {
                total_w[k] += ws[k];
                entry.0[k] += ws[k];
                if pm.is_target {
                    target_w[k] += ws[k];
                    entry.1[k] += ws[k];
                }
            }
        }
        let mut ps = [0.0f64; 3];
        for k in 0..3 {
            if total_w[k] <= 0.0 {
                continue;
            }
            let p1 = target_w[k] / total_w[k];
            let mut p2 = 0.0;
            for (gw, gtw) in by_group.values() {
                let miss_w = gw[k] - gtw[k];
                let rem_tot = total_w[k] - gw[k];
                if miss_w > 0.0 && rem_tot > 0.0 {
                    p2 += (miss_w / total_w[k]) * ((target_w[k] - gtw[k]).max(0.0) / rem_tot);
                }
            }
            ps[k] = clamp_prob(p1 + p2);
        }
        return if calibrated {
            ProbabilityEstimate {
                mid: ps[0],
                low: ps[1].min(ps[0]),
                high: ps[2].max(ps[0]),
                provenance: WeightProvenance::CalibratedEst,
            }
        } else {
            let all_single_tier = filtered.iter().all(|pm| pm.em.total_tiers_for_base <= 1);
            ensure_unweighted_envelope(
                ProbabilityEstimate {
                    mid: ps[0],
                    low: ps[1].min(ps[0]).min(ps[2]),
                    high: ps[1].max(ps[0]).max(ps[2]),
                    provenance: WeightProvenance::UnweightedRange,
                },
                all_single_tier,
            )
        };
    }

    // General single-pass 3-curve path (mixed 50/50 sides, side exhaustion, or dynamic added_tags):
    // computes `[mid, lo, hi]` in ONE pass over `filtered` and ONE `tag_set_cache` build!
    let allow_p = open_prefixes > 0 && side != Some(SideOmen::Dextral);
    let allow_s = open_suffixes > 0 && side != Some(SideOmen::Sinistral);
    if !allow_p && !allow_s {
        return ProbabilityEstimate::deterministic(0.0);
    }

    let curve_weights = |pm: &PreparedMod<'_>| -> [f64; 3] {
        if calibrated {
            [
                pm.w_mid,
                if pm.is_target {
                    pm.w_mid * 0.85
                } else {
                    pm.w_mid * 1.15
                },
                if pm.is_target {
                    pm.w_mid * 1.15
                } else {
                    pm.w_mid * 0.85
                },
            ]
        } else {
            [pm.w_mid, pm.w_lo_sweep, pm.w_hi_sweep]
        }
    };

    let mut tot_p = [0.0f64; 3];
    let mut tgt_p = [0.0f64; 3];
    let mut tot_s = [0.0f64; 3];
    let mut tgt_s = [0.0f64; 3];

    for pm in filtered {
        let ws = curve_weights(pm);
        match pm.em.mod_entry.slot() {
            AffixSlot::Prefix if allow_p => {
                for k in 0..3 {
                    if ws[k].is_finite() && ws[k] > 0.0 {
                        tot_p[k] += ws[k];
                        if pm.is_target {
                            tgt_p[k] += ws[k];
                        }
                    }
                }
            }
            AffixSlot::Suffix if allow_s => {
                for k in 0..3 {
                    if ws[k].is_finite() && ws[k] > 0.0 {
                        tot_s[k] += ws[k];
                        if pm.is_target {
                            tgt_s[k] += ws[k];
                        }
                    }
                }
            }
            _ => {}
        }
    }

    let mut w_side_p = [0.0f64; 3];
    let mut w_side_s = [0.0f64; 3];
    let mut p1_hit = [0.0f64; 3];
    for k in 0..3 {
        let (wp, ws) = match (allow_p && tot_p[k] > 0.0, allow_s && tot_s[k] > 0.0) {
            (true, true) => (0.5, 0.5),
            (true, false) => (1.0, 0.0),
            (false, true) => (0.0, 1.0),
            (false, false) => (0.0, 0.0),
        };
        w_side_p[k] = wp;
        w_side_s[k] = ws;
        let pp = if tot_p[k] > 0.0 {
            tgt_p[k] / tot_p[k]
        } else {
            0.0
        };
        let ps = if tot_s[k] > 0.0 {
            tgt_s[k] / tot_s[k]
        } else {
            0.0
        };
        p1_hit[k] = clamp_prob(wp * pp + ws * ps);
    }

    type GroupSlotTotalsMap<'a> = HashMap<(&'a str, AffixSlot), ([f64; 3], [f64; 3])>;
    let mut group_slot_totals: GroupSlotTotalsMap<'_> = HashMap::with_capacity(48);
    let mut miss_buckets: HashMap<(&str, AffixSlot, Option<usize>), [f64; 3]> =
        HashMap::with_capacity(48);
    let mut tag_set_to_sample: HashMap<Vec<&str>, usize> = HashMap::new();
    let mut tag_buf: Vec<&str> = Vec::new();

    for (i, pm) in filtered.iter().enumerate() {
        let m = pm.em.mod_entry;
        let slot = m.slot();
        let (side_probs, side_tots) = match slot {
            AffixSlot::Prefix if allow_p => (&w_side_p, &tot_p),
            AffixSlot::Suffix if allow_s => (&w_side_s, &tot_s),
            _ => continue,
        };
        let ws = curve_weights(pm);
        let g = m.group.as_str();
        let entry = group_slot_totals
            .entry((g, slot))
            .or_insert(([0.0; 3], [0.0; 3]));
        for k in 0..3 {
            if ws[k].is_finite() && ws[k] > 0.0 && side_probs[k] > 0.0 && side_tots[k] > 0.0 {
                entry.0[k] += ws[k];
                if pm.is_target {
                    entry.1[k] += ws[k];
                }
            }
        }
        if !pm.is_target {
            let tag_key = if any_added_tags && pool.mod_has_added_tags(m) {
                tag_buf.clear();
                tag_buf.extend(pool.mod_added_tags_iter(m));
                tag_buf.sort_unstable();
                let canon_sample = if let Some(&s_idx) = tag_set_to_sample.get(tag_buf.as_slice()) {
                    s_idx
                } else {
                    tag_set_to_sample.insert(tag_buf.clone(), i);
                    i
                };
                Some(canon_sample)
            } else {
                None
            };
            let mb = miss_buckets.entry((g, slot, tag_key)).or_insert([0.0; 3]);
            for k in 0..3 {
                if ws[k].is_finite() && ws[k] > 0.0 && side_probs[k] > 0.0 && side_tots[k] > 0.0 {
                    mb[k] += side_probs[k] * (ws[k] / side_tots[k]);
                }
            }
        }
    }

    #[allow(clippy::type_complexity)]
    let mut tag_set_cache: HashMap<
        usize,
        (
            [f64; 3],
            [f64; 3],
            [f64; 3],
            [f64; 3],
            HashMap<(&str, AffixSlot), ([f64; 3], [f64; 3])>,
        ),
    > = HashMap::with_capacity(tag_set_to_sample.len());
    if !tag_set_to_sample.is_empty() {
        let mut updated_tags: HashSet<&str> = HashSet::with_capacity(base_tags.len() + 8);
        for &s_idx in tag_set_to_sample.values() {
            updated_tags.clear();
            updated_tags.extend(base_tags.iter().copied());
            let sm = filtered[s_idx].em.mod_entry;
            for t in pool.mod_added_tags_iter(sm) {
                updated_tags.insert(t);
            }
            let mut u_tot_p = [0.0f64; 3];
            let mut u_tgt_p = [0.0f64; 3];
            let mut u_tot_s = [0.0f64; 3];
            let mut u_tgt_s = [0.0f64; 3];
            let mut u_group_totals: GroupSlotTotalsMap<'_> = HashMap::with_capacity(32);
            for pm in filtered {
                let m = pm.em.mod_entry;
                if !pool.is_mod_eligible(m, &updated_tags) {
                    continue;
                }
                let ws = curve_weights(pm);
                let ms = m.slot();
                match ms {
                    AffixSlot::Prefix => {
                        for k in 0..3 {
                            if ws[k].is_finite() && ws[k] > 0.0 {
                                u_tot_p[k] += ws[k];
                                if pm.is_target {
                                    u_tgt_p[k] += ws[k];
                                }
                            }
                        }
                    }
                    AffixSlot::Suffix => {
                        for k in 0..3 {
                            if ws[k].is_finite() && ws[k] > 0.0 {
                                u_tot_s[k] += ws[k];
                                if pm.is_target {
                                    u_tgt_s[k] += ws[k];
                                }
                            }
                        }
                    }
                    _ => continue,
                }
                let mg = m.group.as_str();
                if !mg.is_empty() {
                    let ge = u_group_totals
                        .entry((mg, ms))
                        .or_insert(([0.0; 3], [0.0; 3]));
                    for k in 0..3 {
                        if ws[k].is_finite() && ws[k] > 0.0 {
                            ge.0[k] += ws[k];
                            if pm.is_target {
                                ge.1[k] += ws[k];
                            }
                        }
                    }
                }
            }
            tag_set_cache.insert(s_idx, (u_tot_p, u_tgt_p, u_tot_s, u_tgt_s, u_group_totals));
        }
    }

    let mut p2_acc = [0.0f64; 3];
    for ((g, slot, tag_sample_idx), p_buckets) in miss_buckets {
        let rem_p = if slot == AffixSlot::Prefix {
            open_prefixes.saturating_sub(1)
        } else {
            open_prefixes
        };
        let rem_s = if slot == AffixSlot::Suffix {
            open_suffixes.saturating_sub(1)
        } else {
            open_suffixes
        };
        let allow2_p = rem_p > 0 && side != Some(SideOmen::Dextral);
        let allow2_s = rem_s > 0 && side != Some(SideOmen::Sinistral);
        if !allow2_p && !allow2_s {
            continue;
        }

        let (src_tot_p, src_tgt_p, src_tot_s, src_tgt_s, src_groups) = if let Some(s_idx) =
            tag_sample_idx
            && let Some((utp, utgp, uts, utgs, ug)) = tag_set_cache.get(&s_idx)
        {
            (utp, utgp, uts, utgs, ug)
        } else {
            (&tot_p, &tgt_p, &tot_s, &tgt_s, &group_slot_totals)
        };

        let (gp_w, gp_tw) = if !g.is_empty() {
            src_groups
                .get(&(g, AffixSlot::Prefix))
                .copied()
                .unwrap_or(([0.0; 3], [0.0; 3]))
        } else {
            ([0.0; 3], [0.0; 3])
        };
        let (gs_w, gs_tw) = if !g.is_empty() {
            src_groups
                .get(&(g, AffixSlot::Suffix))
                .copied()
                .unwrap_or(([0.0; 3], [0.0; 3]))
        } else {
            ([0.0; 3], [0.0; 3])
        };

        for k in 0..3 {
            let pb = p_buckets[k];
            if !pb.is_finite() || pb <= 0.0 {
                continue;
            }
            let rem_p_tot = if allow2_p {
                (src_tot_p[k] - gp_w[k]).max(0.0)
            } else {
                0.0
            };
            let rem_p_tgt = if allow2_p {
                (src_tgt_p[k] - gp_tw[k]).max(0.0)
            } else {
                0.0
            };
            let rem_s_tot = if allow2_s {
                (src_tot_s[k] - gs_w[k]).max(0.0)
            } else {
                0.0
            };
            let rem_s_tgt = if allow2_s {
                (src_tgt_s[k] - gs_tw[k]).max(0.0)
            } else {
                0.0
            };
            let p2_hit = match (rem_p_tot > 0.0, rem_s_tot > 0.0) {
                (true, true) => 0.5 * (rem_p_tgt / rem_p_tot) + 0.5 * (rem_s_tgt / rem_s_tot),
                (true, false) => rem_p_tgt / rem_p_tot,
                (false, true) => rem_s_tgt / rem_s_tot,
                (false, false) => 0.0,
            };
            p2_acc[k] += pb * clamp_prob(p2_hit);
        }
    }

    let ps = [
        clamp_prob(p1_hit[0] + p2_acc[0]),
        clamp_prob(p1_hit[1] + p2_acc[1]),
        clamp_prob(p1_hit[2] + p2_acc[2]),
    ];
    if calibrated {
        ProbabilityEstimate {
            mid: ps[0],
            low: ps[1].min(ps[0]),
            high: ps[2].max(ps[0]),
            provenance: WeightProvenance::CalibratedEst,
        }
    } else {
        let all_single_tier = filtered.iter().all(|pm| pm.em.total_tiers_for_base <= 1);
        ensure_unweighted_envelope(
            ProbabilityEstimate {
                mid: ps[0],
                low: ps[1].min(ps[0]).min(ps[2]),
                high: ps[1].max(ps[0]).max(ps[2]),
                provenance: WeightProvenance::UnweightedRange,
            },
            all_single_tier,
        )
    }
}

/// Reusable scratch buffers for Abyssal Bone unveil Plackett-Luce evaluation (eliminates ~550 KB
/// of per-call HashMap/Vec churn across nested Bone × Necromancy × Lord × rem_idx loops!).
pub(super) struct BoneScratch<'a> {
    by_group: HashMap<&'a str, ([f64; 5], [f64; 5])>,
    gw: Vec<f64>,
    gq: Vec<f64>,
    active: Vec<(f64, f64)>,
    target_indices: Vec<usize>,
}

impl<'a> BoneScratch<'a> {
    pub(super) fn new() -> Self {
        Self {
            by_group: HashMap::with_capacity(32),
            gw: Vec::with_capacity(32),
            gq: Vec::with_capacity(32),
            active: Vec::with_capacity(32),
            target_indices: Vec::with_capacity(16),
        }
    }
}

pub(crate) fn unveil_3_hit_prob_scratch(
    group_weights: &[f64],
    group_target_tier_probs: &[f64],
    active: &mut Vec<(f64, f64)>,
    target_indices: &mut Vec<usize>,
) -> f64 {
    let n = group_weights.len().min(group_target_tier_probs.len());
    if n == 0 {
        return 0.0;
    }
    let all_binary = group_target_tier_probs[..n]
        .iter()
        .all(|&q| !q.is_finite() || q <= 1e-12 || q >= 1.0 - 1e-12);
    if all_binary {
        target_indices.clear();
        for (i, &q) in group_target_tier_probs.iter().enumerate().take(n) {
            if q.is_finite() && q >= 1.0 - 1e-12 {
                target_indices.push(i);
            }
        }
        return unveil_3_without_replacement_prob(&group_weights[..n], target_indices);
    }

    active.clear();
    for i in 0..n {
        let w = group_weights[i];
        if w.is_finite() && w > 0.0 {
            let q = clamp_prob(group_target_tier_probs[i]);
            active.push((w, (1.0 - q).clamp(0.0, 1.0)));
        }
    }
    let m = active.len();
    if m == 0 {
        return 0.0;
    }
    let total_w: f64 = active.iter().map(|(w, _)| *w).sum();
    if !total_w.is_finite() || total_w <= 0.0 {
        return 0.0;
    }
    let draws = 3usize.min(m);

    let miss_prob = match draws {
        0 => 1.0,
        1 => active.iter().map(|(w, r)| (w / total_w) * r).sum(),
        2 => {
            let mut acc = 0.0;
            let wr_sum: f64 = active.iter().map(|(w, r)| w * r).sum();
            for &(wi, ri) in active.iter() {
                let rem1 = total_w - wi;
                if rem1 <= 0.0 || ri <= 0.0 {
                    continue;
                }
                acc += (wi / total_w) * ri * ((wr_sum - wi * ri) / rem1);
            }
            acc
        }
        _ => {
            // Upper-triangle O(m*(m-1)/2) exact Plackett-Luce combining (i,j) and (j,i).
            let inv_total = 1.0 / total_w;
            let mut acc = 0.0;
            let wr_sum: f64 = active.iter().map(|(w, r)| w * r).sum();
            for i in 0..m {
                let (wi, ri) = active[i];
                if ri <= 0.0 {
                    continue;
                }
                let wri = wi * ri;
                let rem1_i = total_w - wi;
                let inv_rem1_i = if rem1_i > 0.0 { 1.0 / rem1_i } else { 0.0 };
                for &(wj, rj) in &active[(i + 1)..m] {
                    if rj <= 0.0 {
                        continue;
                    }
                    let rem2 = rem1_i - wj;
                    if rem2 <= 0.0 {
                        continue;
                    }
                    let wrj = wj * rj;
                    let rem1_j = total_w - wj;
                    let inv_rem1_j = if rem1_j > 0.0 { 1.0 / rem1_j } else { 0.0 };
                    let sum3 = (wr_sum - wri - wrj).max(0.0);
                    acc += (wri * wrj) * (inv_rem1_i + inv_rem1_j) * (sum3 / rem2);
                }
            }
            acc * inv_total
        }
    };

    clamp_prob(1.0 - miss_prob)
}

pub(super) fn bone_unveil_prob_and_hit_val_prepared_scratch<'a>(
    filtered: &[&PreparedMod<'a>],
    scratch: &mut BoneScratch<'a>,
) -> (ProbabilityEstimate, f64) {
    let n = filtered.len();
    if n == 0 {
        return (ProbabilityEstimate::deterministic(0.0), 0.0);
    }
    let mut tot = 0.0f64;
    let mut uncal = 0.0f64;
    let mut any_tgt_uncal = false;
    let mut has_uncalibrated_special = false;
    let mut tgt_cnt = 0usize;
    let mut tw_mid = 0.0f64;
    let mut hit_val_w = 0.0f64;
    for pm in filtered {
        tot += pm.w_mid;
        if pm.prov == WeightProvenance::UnweightedRange {
            uncal += pm.w_mid;
            if pm.is_target {
                any_tgt_uncal = true;
            }
            if matches!(
                pm.em.mod_entry.pool,
                ModPoolKind::Veiled | ModPoolKind::Bloodmarked | ModPoolKind::Jewel
            ) {
                has_uncalibrated_special = true;
            }
        }
        if pm.is_target {
            tgt_cnt += 1;
            tw_mid += pm.w_mid;
            hit_val_w += pm.w_mid * pm.value;
        }
    }
    if tgt_cnt == 0 {
        return (ProbabilityEstimate::deterministic(0.0), 0.0);
    }
    let avg_hit = if tw_mid > 0.0 {
        hit_val_w / tw_mid
    } else {
        0.5
    };
    if tgt_cnt == n {
        return (ProbabilityEstimate::deterministic(1.0), avg_hit);
    }

    // Unconditionally force `UnweightedRange` whenever any uncalibrated Veiled/Bloodmarked/Jewel
    // mod is in the filtered unveil pool!
    let calibrated =
        !has_uncalibrated_special && tot > 0.0 && !any_tgt_uncal && (uncal / tot) < 0.25;

    scratch.by_group.clear();
    for pm in filtered {
        let key = if pm.em.mod_entry.group.is_empty() {
            pm.em.mod_entry.id.as_str()
        } else {
            pm.em.mod_entry.group.as_str()
        };
        let ws = if calibrated {
            [
                pm.w_mid,
                if pm.is_target {
                    pm.w_mid * 0.85
                } else {
                    pm.w_mid * 1.15
                },
                if pm.is_target {
                    pm.w_mid * 1.15
                } else {
                    pm.w_mid * 0.85
                },
                pm.w_mid,
                pm.w_mid,
            ]
        } else {
            [
                pm.w_mid,
                pm.w_lo_sweep,
                pm.w_hi_sweep,
                if pm.is_target {
                    pm.w_mid * 0.5
                } else {
                    pm.w_mid
                },
                if pm.is_target {
                    pm.w_mid * 2.0
                } else {
                    pm.w_mid
                },
            ]
        };
        let entry = scratch.by_group.entry(key).or_insert(([0.0; 5], [0.0; 5]));
        for k in 0..5 {
            entry.0[k] += ws[k];
            if pm.is_target {
                entry.1[k] += ws[k];
            }
        }
    }

    let mut ps = [0.0f64; 5];
    let eval_curve = |k: usize, scratch: &mut BoneScratch<'a>| -> f64 {
        scratch.gw.clear();
        scratch.gq.clear();
        for (w, tw) in scratch.by_group.values() {
            if w[k] > 0.0 {
                scratch.gw.push(w[k]);
                scratch.gq.push(clamp_prob(tw[k] / w[k]));
            }
        }
        unveil_3_hit_prob_scratch(
            &scratch.gw,
            &scratch.gq,
            &mut scratch.active,
            &mut scratch.target_indices,
        )
    };
    for (k, p_slot) in ps.iter_mut().enumerate().take(3) {
        *p_slot = eval_curve(k, scratch);
    }

    let prob = if calibrated {
        ProbabilityEstimate {
            mid: ps[0],
            low: ps[1].min(ps[0]),
            high: ps[2].max(ps[0]),
            provenance: WeightProvenance::CalibratedEst,
        }
    } else {
        let mut low = ps[1].min(ps[0]).min(ps[2]);
        let mut high = ps[1].max(ps[0]).max(ps[2]);
        let all_single_tier = filtered.iter().all(|pm| pm.em.total_tiers_for_base <= 1);
        if all_single_tier || (high - low) < 0.02 {
            ps[3] = eval_curve(3, scratch);
            ps[4] = eval_curve(4, scratch);
            low = low.min(ps[3]);
            high = high.max(ps[4]);
        }
        ensure_unweighted_envelope(
            ProbabilityEstimate {
                mid: ps[0],
                low: low.min(ps[0]),
                high: high.max(ps[0]),
                provenance: WeightProvenance::UnweightedRange,
            },
            all_single_tier,
        )
    };
    (prob, avg_hit)
}

pub(super) fn format_targets_note_prepared(filtered: &[&PreparedMod<'_>]) -> String {
    // Key by `&str` group first so we only format friendly strings for the Top 3 groups!
    let mut best_by_group: HashMap<&str, (&str, f64)> = HashMap::with_capacity(16);
    for pm in filtered {
        if !pm.is_target {
            continue;
        }
        let g = pm.em.mod_entry.group.as_str();
        let entry = best_by_group
            .entry(g)
            .or_insert((pm.em.mod_entry.primary_stat(), 0.0));
        if pm.score > entry.1 {
            entry.0 = pm.em.mod_entry.primary_stat();
            entry.1 = pm.score;
        }
    }
    let mut ranked: Vec<(&str, &str, f64)> = best_by_group
        .into_iter()
        .map(|(g, (st, sc))| (g, st, sc))
        .collect();
    ranked.sort_by(|a, b| b.2.total_cmp(&a.2).then_with(|| a.0.cmp(b.0)));
    let mut names: Vec<String> = Vec::with_capacity(3);
    for (g, st, _) in ranked {
        let label = friendly_group_name(g, st);
        if !names.contains(&label) {
            names.push(label);
            if names.len() == 3 {
                break;
            }
        }
    }
    if names.is_empty() {
        "Targets: top build rolls".to_string()
    } else {
        format!("Targets: {}", names.join(", "))
    }
}
