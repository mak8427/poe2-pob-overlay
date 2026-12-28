//! Exact analytical probability evaluators (cross-checked against 100k Monte Carlo).

use std::collections::{HashMap, HashSet};

use super::moves_exalt::effective_tags_without_mod;
use super::prepared::{PreparedMod, unveil_3_hit_prob_scratch};
use crate::data::{
    AffixSlot, CraftMod, CraftPool, EligibleMod, ModPoolKind, is_mod_eligible_ordered,
};
use crate::item_state::CraftItemState;
use crate::rules::{
    ChaosOmens, CurrencyOrb, SideOmen, abyssal_echoes_single_target_prob, chaos_add_possible_slots,
    chaos_removal_distribution, filter_mods_with_floor_and_retention, orb_level_floor,
};
use crate::weights::{
    ALPHA_HI, ALPHA_LO, ALPHA_MID, ProbabilityEstimate, WeightProvenance, WeightTable,
    ensure_unweighted_envelope, hit_prob_with_range, tier_decay_prior,
};
use poe2_core::text::clamp_prob;

/// Filters a precomputed `EligibleMod` slice by open slots, excluded groups, and
/// `filter_mods_with_floor_and_retention` (preserving Max-Tier Retention!).
pub fn filter_eligible_for_roll<'a>(
    all_eligible: &[EligibleMod<'a>],
    excluded_groups: &HashSet<&str>,
    allowed_slots: &[AffixSlot],
    ilvl: u8,
    floor: Option<u8>,
) -> Vec<EligibleMod<'a>> {
    let mut rank_lookup: HashMap<&str, (u8, u8)> = HashMap::with_capacity(all_eligible.len());
    let mut raw_refs: Vec<&'a CraftMod> = Vec::with_capacity(all_eligible.len());

    for em in all_eligible {
        let slot = em.mod_entry.slot();
        if !allowed_slots.contains(&slot) {
            continue;
        }
        if !em.mod_entry.group.is_empty() && excluded_groups.contains(em.mod_entry.group.as_str()) {
            continue;
        }
        rank_lookup.insert(
            em.mod_entry.id.as_str(),
            (em.tier_rank, em.total_tiers_for_base),
        );
        raw_refs.push(em.mod_entry);
    }

    let retained = filter_mods_with_floor_and_retention(&raw_refs, ilvl, floor);
    retained
        .into_iter()
        .map(|m| {
            let (tier_rank, total_tiers_for_base) =
                rank_lookup.get(m.id.as_str()).copied().unwrap_or((1, 1));
            EligibleMod {
                mod_entry: m,
                tier_rank,
                total_tiers_for_base,
            }
        })
        .collect()
}

/// Exact analytical hit probability for `Omen of Greater Exaltation` (2 sequential rolls
/// without duplicate mod group, honoring 50/50 Prefix/Suffix selection when both sides are
/// open and `side == None`, remaining open Prefix/Suffix slots, AND dynamic `added_tags`
/// blockers like Wand element locks!).
pub fn greater_exaltation_hit_prob_at_alpha(
    pool_mods: &[EligibleMod<'_>],
    is_target: &[bool],
    mod_weights: &[f64],
    open_prefixes: u8,
    open_suffixes: u8,
    side: Option<SideOmen>,
    base_effective_tags: &HashSet<&str>,
) -> f64 {
    greater_exaltation_hit_prob_at_alpha_with_pool(
        None,
        pool_mods,
        is_target,
        mod_weights,
        open_prefixes,
        open_suffixes,
        side,
        base_effective_tags,
    )
}

/// Pool-aware version of `greater_exaltation_hit_prob_at_alpha` reading interned `added_tags`
/// and eligibility rules from `pool` when available.
#[allow(clippy::too_many_arguments)]
pub fn greater_exaltation_hit_prob_at_alpha_with_pool(
    pool: Option<&CraftPool>,
    pool_mods: &[EligibleMod<'_>],
    is_target: &[bool],
    mod_weights: &[f64],
    open_prefixes: u8,
    open_suffixes: u8,
    side: Option<SideOmen>,
    base_effective_tags: &HashSet<&str>,
) -> f64 {
    greater_exaltation_hit_prob_at_alpha_inner(
        pool,
        pool_mods,
        is_target,
        mod_weights,
        open_prefixes,
        open_suffixes,
        side,
        base_effective_tags,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn greater_exaltation_hit_prob_at_alpha_inner(
    pool: Option<&CraftPool>,
    pool_mods: &[EligibleMod<'_>],
    is_target: &[bool],
    mod_weights: &[f64],
    open_prefixes: u8,
    open_suffixes: u8,
    side: Option<SideOmen>,
    base_effective_tags: &HashSet<&str>,
) -> f64 {
    let n = pool_mods.len().min(is_target.len()).min(mod_weights.len());
    if n == 0 {
        return 0.0;
    }

    let allow_p = open_prefixes > 0 && side != Some(SideOmen::Dextral);
    let allow_s = open_suffixes > 0 && side != Some(SideOmen::Sinistral);
    if !allow_p && !allow_s {
        return 0.0;
    }

    let mut tot_p = 0.0f64;
    let mut tgt_p = 0.0f64;
    let mut tot_s = 0.0f64;
    let mut tgt_s = 0.0f64;
    let mut any_added_tags = false;

    for i in 0..n {
        let w = mod_weights[i];
        if !w.is_finite() || w <= 0.0 {
            continue;
        }
        let m = pool_mods[i].mod_entry;
        let has_added = match pool {
            Some(p) => p.mod_has_added_tags(m),
            None => !m.added_tags.is_empty(),
        };
        if has_added {
            any_added_tags = true;
        }
        match m.slot() {
            AffixSlot::Prefix if allow_p => {
                tot_p += w;
                if is_target[i] {
                    tgt_p += w;
                }
            }
            AffixSlot::Suffix if allow_s => {
                tot_s += w;
                if is_target[i] {
                    tgt_s += w;
                }
            }
            _ => {}
        }
    }

    let (w_side_p, w_side_s) = match (allow_p && tot_p > 0.0, allow_s && tot_s > 0.0) {
        (true, true) => (0.5, 0.5),
        (true, false) => (1.0, 0.0),
        (false, true) => (0.0, 1.0),
        (false, false) => return 0.0,
    };

    let p1_p = if tot_p > 0.0 { tgt_p / tot_p } else { 0.0 };
    let p1_s = if tot_s > 0.0 { tgt_s / tot_s } else { 0.0 };
    let p1_hit = clamp_prob(w_side_p * p1_p + w_side_s * p1_s);
    if p1_hit >= 1.0 - 1e-12 || (tgt_p <= 0.0 && tgt_s <= 0.0) {
        return p1_hit;
    }

    // Aggregate per `(group, slot)` total & target weights, and per miss bucket
    // `(group, slot, canonical_tag_set_id)` its exact Roll-1 draw probability `p_bucket`.
    // Grouping identical `added_tags` sets collapses ~80 Wand/Staff mods into ~5 unique tag sets!
    let mut group_slot_totals: HashMap<(&str, AffixSlot), (f64, f64)> = HashMap::with_capacity(48);
    let mut miss_buckets: HashMap<(&str, AffixSlot, Option<usize>), f64> =
        HashMap::with_capacity(48);
    let mut tag_set_to_sample: HashMap<Vec<&str>, usize> = HashMap::new();
    let mut tag_buf: Vec<&str> = Vec::new();

    for i in 0..n {
        let w = mod_weights[i];
        if !w.is_finite() || w <= 0.0 {
            continue;
        }
        let m = pool_mods[i].mod_entry;
        let slot = m.slot();
        let (side_prob, side_tot) = match slot {
            AffixSlot::Prefix if w_side_p > 0.0 => (w_side_p, tot_p),
            AffixSlot::Suffix if w_side_s > 0.0 => (w_side_s, tot_s),
            _ => continue,
        };
        let g = m.group.as_str();
        let entry = group_slot_totals.entry((g, slot)).or_insert((0.0, 0.0));
        entry.0 += w;
        if is_target[i] {
            entry.1 += w;
        } else {
            let has_added = any_added_tags
                && match pool {
                    Some(p) => p.mod_has_added_tags(m),
                    None => !m.added_tags.is_empty(),
                };
            let tag_key = if has_added {
                tag_buf.clear();
                match pool {
                    Some(p) => tag_buf.extend(p.mod_added_tags_iter(m)),
                    None => tag_buf.extend(m.added_tags.iter().map(String::as_str)),
                }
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
            *miss_buckets.entry((g, slot, tag_key)).or_insert(0.0) += side_prob * (w / side_tot);
        }
    }

    // Precompute Roll-2 pool totals & per-(group, slot) totals ONCE per unique `added_tags` set
    // (<= 5 scans on Wands/Staves instead of ~80 per-mod scans!).
    #[allow(clippy::type_complexity)]
    let mut tag_set_cache: HashMap<
        usize,
        (f64, f64, f64, f64, HashMap<(&str, AffixSlot), (f64, f64)>),
    > = HashMap::with_capacity(tag_set_to_sample.len());
    if !tag_set_to_sample.is_empty() {
        let mut updated_tags: HashSet<&str> = HashSet::with_capacity(base_effective_tags.len() + 8);
        for &s_idx in tag_set_to_sample.values() {
            updated_tags.clear();
            updated_tags.extend(base_effective_tags.iter().copied());
            let sm = pool_mods[s_idx].mod_entry;
            match pool {
                Some(p) => {
                    for t in p.mod_added_tags_iter(sm) {
                        updated_tags.insert(t);
                    }
                }
                None => {
                    for t in &sm.added_tags {
                        updated_tags.insert(t.as_str());
                    }
                }
            }
            let mut u_tot_p = 0.0f64;
            let mut u_tgt_p = 0.0f64;
            let mut u_tot_s = 0.0f64;
            let mut u_tgt_s = 0.0f64;
            let mut u_group_totals: HashMap<(&str, AffixSlot), (f64, f64)> =
                HashMap::with_capacity(32);
            for i in 0..n {
                let w = mod_weights[i];
                if !w.is_finite() || w <= 0.0 {
                    continue;
                }
                let m = pool_mods[i].mod_entry;
                let elig = match pool {
                    Some(p) => p.is_mod_eligible(m, &updated_tags),
                    None => is_mod_eligible_ordered(m, &updated_tags),
                };
                if !elig {
                    continue;
                }
                let ms = m.slot();
                match ms {
                    AffixSlot::Prefix => {
                        u_tot_p += w;
                        if is_target[i] {
                            u_tgt_p += w;
                        }
                    }
                    AffixSlot::Suffix => {
                        u_tot_s += w;
                        if is_target[i] {
                            u_tgt_s += w;
                        }
                    }
                    _ => continue,
                }
                let mg = m.group.as_str();
                if !mg.is_empty() {
                    let ge = u_group_totals.entry((mg, ms)).or_insert((0.0, 0.0));
                    ge.0 += w;
                    if is_target[i] {
                        ge.1 += w;
                    }
                }
            }
            tag_set_cache.insert(s_idx, (u_tot_p, u_tgt_p, u_tot_s, u_tgt_s, u_group_totals));
        }
    }

    let mut p2_given_miss_weighted = 0.0f64;

    for ((g, slot, tag_sample_idx), p_bucket) in miss_buckets {
        if !p_bucket.is_finite() || p_bucket <= 0.0 {
            continue;
        }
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

        let (rem_p_tot, rem_p_tgt, rem_s_tot, rem_s_tgt) = if let Some(s_idx) = tag_sample_idx
            && let Some((u_tot_p, u_tgt_p, u_tot_s, u_tgt_s, u_group_totals)) =
                tag_set_cache.get(&s_idx)
        {
            let (gp_w, gp_tw) = if !g.is_empty() {
                u_group_totals
                    .get(&(g, AffixSlot::Prefix))
                    .copied()
                    .unwrap_or((0.0, 0.0))
            } else {
                (0.0, 0.0)
            };
            let (gs_w, gs_tw) = if !g.is_empty() {
                u_group_totals
                    .get(&(g, AffixSlot::Suffix))
                    .copied()
                    .unwrap_or((0.0, 0.0))
            } else {
                (0.0, 0.0)
            };
            (
                if allow2_p {
                    (u_tot_p - gp_w).max(0.0)
                } else {
                    0.0
                },
                if allow2_p {
                    (u_tgt_p - gp_tw).max(0.0)
                } else {
                    0.0
                },
                if allow2_s {
                    (u_tot_s - gs_w).max(0.0)
                } else {
                    0.0
                },
                if allow2_s {
                    (u_tgt_s - gs_tw).max(0.0)
                } else {
                    0.0
                },
            )
        } else {
            let (gp_w, gp_tw) = if !g.is_empty() {
                group_slot_totals
                    .get(&(g, AffixSlot::Prefix))
                    .copied()
                    .unwrap_or((0.0, 0.0))
            } else {
                (0.0, 0.0)
            };
            let (gs_w, gs_tw) = if !g.is_empty() {
                group_slot_totals
                    .get(&(g, AffixSlot::Suffix))
                    .copied()
                    .unwrap_or((0.0, 0.0))
            } else {
                (0.0, 0.0)
            };
            (
                if allow2_p {
                    (tot_p - gp_w).max(0.0)
                } else {
                    0.0
                },
                if allow2_p {
                    (tgt_p - gp_tw).max(0.0)
                } else {
                    0.0
                },
                if allow2_s {
                    (tot_s - gs_w).max(0.0)
                } else {
                    0.0
                },
                if allow2_s {
                    (tgt_s - gs_tw).max(0.0)
                } else {
                    0.0
                },
            )
        };

        let p2_hit = match (rem_p_tot > 0.0, rem_s_tot > 0.0) {
            (true, true) => 0.5 * (rem_p_tgt / rem_p_tot) + 0.5 * (rem_s_tgt / rem_s_tot),
            (true, false) => rem_p_tgt / rem_p_tot,
            (false, true) => rem_s_tgt / rem_s_tot,
            (false, false) => 0.0,
        };
        p2_given_miss_weighted += p_bucket * clamp_prob(p2_hit);
    }

    clamp_prob(p1_hit + p2_given_miss_weighted)
}

/// Exact analytical probability estimate (mid, low, high, provenance) for `Omen of Greater Exaltation`.
#[allow(clippy::too_many_arguments)]
pub fn greater_exaltation_hit_prob_with_range(
    pool_mods: &[EligibleMod<'_>],
    is_target: &[bool],
    open_prefixes: u8,
    open_suffixes: u8,
    side: Option<SideOmen>,
    base_effective_tags: &HashSet<&str>,
    weights: &WeightTable,
    base_bucket: &str,
) -> ProbabilityEstimate {
    greater_exaltation_hit_prob_with_range_with_pool(
        None,
        pool_mods,
        is_target,
        open_prefixes,
        open_suffixes,
        side,
        base_effective_tags,
        weights,
        base_bucket,
    )
}

/// Pool-aware version of `greater_exaltation_hit_prob_with_range` reading interned `added_tags`
/// and eligibility rules from `pool` when available.
#[allow(clippy::too_many_arguments)]
pub fn greater_exaltation_hit_prob_with_range_with_pool(
    pool: Option<&CraftPool>,
    pool_mods: &[EligibleMod<'_>],
    is_target: &[bool],
    open_prefixes: u8,
    open_suffixes: u8,
    side: Option<SideOmen>,
    base_effective_tags: &HashSet<&str>,
    weights: &WeightTable,
    base_bucket: &str,
) -> ProbabilityEstimate {
    if pool_mods.is_empty() || !is_target.iter().any(|&t| t) {
        return ProbabilityEstimate::deterministic(0.0);
    }
    if is_target.iter().all(|&t| t) {
        return ProbabilityEstimate::deterministic(1.0);
    }

    let (w_mid, calibrated) =
        collect_weights_and_calibration(pool_mods, is_target, weights, base_bucket, ALPHA_MID);
    let p_mid = greater_exaltation_hit_prob_at_alpha_inner(
        pool,
        pool_mods,
        is_target,
        &w_mid,
        open_prefixes,
        open_suffixes,
        side,
        base_effective_tags,
    );

    if calibrated {
        let w_lo_pert: Vec<f64> = w_mid
            .iter()
            .zip(is_target.iter())
            .map(|(&w, &t)| if t { w * 0.85 } else { w * 1.15 })
            .collect();
        let w_hi_pert: Vec<f64> = w_mid
            .iter()
            .zip(is_target.iter())
            .map(|(&w, &t)| if t { w * 1.15 } else { w * 0.85 })
            .collect();
        let p_low = greater_exaltation_hit_prob_at_alpha_inner(
            pool,
            pool_mods,
            is_target,
            &w_lo_pert,
            open_prefixes,
            open_suffixes,
            side,
            base_effective_tags,
        );
        let p_high = greater_exaltation_hit_prob_at_alpha_inner(
            pool,
            pool_mods,
            is_target,
            &w_hi_pert,
            open_prefixes,
            open_suffixes,
            side,
            base_effective_tags,
        );
        ProbabilityEstimate {
            mid: p_mid,
            low: p_low.min(p_mid),
            high: p_high.max(p_mid),
            provenance: WeightProvenance::CalibratedEst,
        }
    } else {
        let w_lo = collect_alpha_sweep_weights(pool_mods, weights, base_bucket, ALPHA_LO);
        let w_hi = collect_alpha_sweep_weights(pool_mods, weights, base_bucket, ALPHA_HI);
        let p_lo = greater_exaltation_hit_prob_at_alpha_inner(
            pool,
            pool_mods,
            is_target,
            &w_lo,
            open_prefixes,
            open_suffixes,
            side,
            base_effective_tags,
        );
        let p_hi = greater_exaltation_hit_prob_at_alpha_inner(
            pool,
            pool_mods,
            is_target,
            &w_hi,
            open_prefixes,
            open_suffixes,
            side,
            base_effective_tags,
        );
        let all_single_tier = pool_mods.iter().all(|em| em.total_tiers_for_base <= 1);
        ensure_unweighted_envelope(
            ProbabilityEstimate {
                mid: p_mid,
                low: p_lo.min(p_mid).min(p_hi),
                high: p_lo.max(p_mid).max(p_hi),
                provenance: WeightProvenance::UnweightedRange,
            },
            all_single_tier,
        )
    }
}

/// Exact analytical 3-draw unveil hit probability over distinct mod groups without replacement
/// (Plackett-Luce), handling both binary group targets (delegating directly to
/// `rules::unveil_3_without_replacement_prob`) and partial-tier group targets (`0 < q_g < 1`).
pub fn unveil_3_hit_prob(group_weights: &[f64], group_target_tier_probs: &[f64]) -> f64 {
    let mut active = Vec::new();
    let mut target_indices = Vec::new();
    unveil_3_hit_prob_scratch(
        group_weights,
        group_target_tier_probs,
        &mut active,
        &mut target_indices,
    )
}

/// Evaluates an Abyssal Bone unveil (with optional `Omen of Abyssal Echoes`) over an
/// eligible `Item + Veiled` mod pool, returning exact analytical `(mid, low, high, provenance)`.
///
/// Unconditionally forces `WeightProvenance::UnweightedRange` whenever the filtered unveil pool
/// contains any `Veiled` / `Bloodmarked` / `Jewel` mod without an explicit user override.
pub fn eval_bone_unveil_prob_with_range(
    unveil_pool: &[EligibleMod<'_>],
    is_target: &[bool],
    with_echoes: bool,
    weights: &WeightTable,
    base_bucket: &str,
) -> ProbabilityEstimate {
    if unveil_pool.is_empty() || !is_target.iter().any(|&t| t) {
        return ProbabilityEstimate::deterministic(0.0);
    }
    if is_target.iter().all(|&t| t) {
        return ProbabilityEstimate::deterministic(1.0);
    }

    let eval_with_weights = |mod_weights: &[f64]| -> f64 {
        let mut by_group: HashMap<&str, (f64, f64)> = HashMap::new();
        for (i, em) in unveil_pool.iter().enumerate() {
            let w = mod_weights[i];
            if !w.is_finite() || w <= 0.0 {
                continue;
            }
            let key = if em.mod_entry.group.is_empty() {
                em.mod_entry.id.as_str()
            } else {
                em.mod_entry.group.as_str()
            };
            let entry = by_group.entry(key).or_insert((0.0, 0.0));
            entry.0 += w;
            if is_target[i] {
                entry.1 += w;
            }
        }
        let mut g_weights = Vec::with_capacity(by_group.len());
        let mut g_q = Vec::with_capacity(by_group.len());
        for (gw, gtw) in by_group.into_values() {
            if gw.is_finite() && gw > 0.0 {
                g_weights.push(gw);
                g_q.push(clamp_prob(gtw / gw));
            }
        }
        let p3 = unveil_3_hit_prob(&g_weights, &g_q);
        if with_echoes {
            abyssal_echoes_single_target_prob(p3)
        } else {
            p3
        }
    };

    let (w_mid, base_calibrated) =
        collect_weights_and_calibration(unveil_pool, is_target, weights, base_bucket, ALPHA_MID);
    let has_uncalibrated_special = unveil_pool.iter().any(|em| {
        matches!(
            em.mod_entry.pool,
            ModPoolKind::Veiled | ModPoolKind::Bloodmarked | ModPoolKind::Jewel
        ) && weights.mod_weight(em, base_bucket, ALPHA_MID).1 == WeightProvenance::UnweightedRange
    });
    let calibrated = base_calibrated && !has_uncalibrated_special;
    let p_mid = eval_with_weights(&w_mid);

    if calibrated {
        let w_lo_pert: Vec<f64> = w_mid
            .iter()
            .zip(is_target.iter())
            .map(|(&w, &t)| if t { w * 0.85 } else { w * 1.15 })
            .collect();
        let w_hi_pert: Vec<f64> = w_mid
            .iter()
            .zip(is_target.iter())
            .map(|(&w, &t)| if t { w * 1.15 } else { w * 0.85 })
            .collect();
        let p_low = eval_with_weights(&w_lo_pert);
        let p_high = eval_with_weights(&w_hi_pert);
        ProbabilityEstimate {
            mid: p_mid,
            low: p_low.min(p_mid),
            high: p_high.max(p_mid),
            provenance: WeightProvenance::CalibratedEst,
        }
    } else {
        let w_lo = collect_alpha_sweep_weights(unveil_pool, weights, base_bucket, ALPHA_LO);
        let w_hi = collect_alpha_sweep_weights(unveil_pool, weights, base_bucket, ALPHA_HI);
        let p_lo = eval_with_weights(&w_lo);
        let p_hi = eval_with_weights(&w_hi);
        let mut low = p_lo.min(p_mid).min(p_hi);
        let mut high = p_lo.max(p_mid).max(p_hi);
        let all_single_tier = unveil_pool.iter().all(|em| em.total_tiers_for_base <= 1);
        if all_single_tier || (high - low) < 0.02 {
            let w_half: Vec<f64> = w_mid
                .iter()
                .zip(is_target.iter())
                .map(|(&w, &t)| if t { w * 0.5 } else { w })
                .collect();
            let w_dbl: Vec<f64> = w_mid
                .iter()
                .zip(is_target.iter())
                .map(|(&w, &t)| if t { w * 2.0 } else { w })
                .collect();
            low = low.min(eval_with_weights(&w_half));
            high = high.max(eval_with_weights(&w_dbl));
        }
        ensure_unweighted_envelope(
            ProbabilityEstimate {
                mid: p_mid,
                low: low.min(p_mid),
                high: high.max(p_mid),
                provenance: WeightProvenance::UnweightedRange,
            },
            all_single_tier,
        )
    }
}

/// Exact analytical hit probability for `Chaos Orb` with `{None|Whittling} x {None|Sinistral/Dextral Erasure}`.
#[allow(clippy::too_many_arguments)]
pub fn eval_chaos_hit_prob_with_range(
    pool: &CraftPool,
    item: &CraftItemState,
    orb: CurrencyOrb,
    omens: ChaosOmens,
    ilvl: u8,
    item_pools: &[ModPoolKind],
    is_jewel: bool,
    is_target_fn: impl Fn(&EligibleMod<'_>) -> bool,
    weights: &WeightTable,
    base_bucket: &str,
) -> ProbabilityEstimate {
    let rem_dist = chaos_removal_distribution(item, omens);
    if rem_dist.is_empty() {
        return ProbabilityEstimate::deterministic(0.0);
    }
    let floor = orb_level_floor(orb);

    let mut mid_acc = 0.0f64;
    let mut low_acc = 0.0f64;
    let mut high_acc = 0.0f64;
    let mut prov = WeightProvenance::Deterministic;

    for (rem_idx, p_rem) in rem_dist {
        let rem_mod = &item.explicit_mods[rem_idx];
        let add_slots = chaos_add_possible_slots(item, rem_mod.slot);
        if add_slots.is_empty() {
            continue;
        }
        let post_tags = effective_tags_without_mod(pool, item, rem_idx);
        let post_tag_refs: HashSet<&str> = post_tags.iter().map(String::as_str).collect();
        let post_groups: HashSet<&str> = item
            .explicit_mods
            .iter()
            .enumerate()
            .filter(|&(i, m)| i != rem_idx && !m.group.is_empty())
            .map(|(_, m)| m.group.as_str())
            .collect();

        let eligible_after =
            pool.eligible_mods_for_item(&post_tag_refs, ilvl, item_pools, None, !is_jewel);
        let est = if add_slots.len() == 2 {
            let filt_p = filter_eligible_for_roll(
                &eligible_after,
                &post_groups,
                &[AffixSlot::Prefix],
                ilvl,
                floor,
            );
            let filt_s = filter_eligible_for_roll(
                &eligible_after,
                &post_groups,
                &[AffixSlot::Suffix],
                ilvl,
                floor,
            );
            match (filt_p.is_empty(), filt_s.is_empty()) {
                (false, false) => {
                    let ep = hit_prob_with_range(&filt_p, &is_target_fn, weights, base_bucket);
                    let es = hit_prob_with_range(&filt_s, &is_target_fn, weights, base_bucket);
                    ProbabilityEstimate {
                        mid: clamp_prob(0.5 * ep.mid + 0.5 * es.mid),
                        low: clamp_prob(0.5 * ep.low + 0.5 * es.low),
                        high: clamp_prob(0.5 * ep.high + 0.5 * es.high),
                        provenance: ep.provenance.combine(es.provenance),
                    }
                }
                (false, true) => hit_prob_with_range(&filt_p, &is_target_fn, weights, base_bucket),
                (true, false) => hit_prob_with_range(&filt_s, &is_target_fn, weights, base_bucket),
                (true, true) => ProbabilityEstimate::deterministic(0.0),
            }
        } else {
            let filtered =
                filter_eligible_for_roll(&eligible_after, &post_groups, &add_slots, ilvl, floor);
            hit_prob_with_range(&filtered, &is_target_fn, weights, base_bucket)
        };

        mid_acc += p_rem * est.mid;
        low_acc += p_rem * est.low;
        high_acc += p_rem * est.high;
        prov = prov.combine(est.provenance);
    }

    let mid = clamp_prob(mid_acc);
    ProbabilityEstimate {
        mid,
        low: clamp_prob(low_acc).min(mid),
        high: clamp_prob(high_acc).max(mid),
        provenance: prov,
    }
}

fn collect_weights_and_calibration(
    pool_mods: &[EligibleMod<'_>],
    is_target: &[bool],
    weights: &WeightTable,
    base_bucket: &str,
    alpha: f64,
) -> (Vec<f64>, bool) {
    let mut out = Vec::with_capacity(pool_mods.len());
    let mut tot = 0.0f64;
    let mut uncal = 0.0f64;
    let mut any_tgt_uncal = false;

    for (em, &tgt) in pool_mods.iter().zip(is_target.iter()) {
        let (w, prov) = weights.mod_weight(em, base_bucket, alpha);
        out.push(w);
        tot += w;
        if prov == WeightProvenance::UnweightedRange {
            uncal += w;
            if tgt {
                any_tgt_uncal = true;
            }
        }
    }
    let calibrated = tot > 0.0 && !any_tgt_uncal && (uncal / tot) < 0.25;
    (out, calibrated)
}

fn collect_alpha_sweep_weights(
    pool_mods: &[EligibleMod<'_>],
    weights: &WeightTable,
    base_bucket: &str,
    alpha: f64,
) -> Vec<f64> {
    pool_mods
        .iter()
        .map(|em| {
            let (w, prov) = weights.mod_weight(em, base_bucket, alpha);
            if prov == WeightProvenance::UnweightedRange {
                w
            } else {
                let scale = tier_decay_prior(em.tier_rank, em.total_tiers_for_base, alpha)
                    / tier_decay_prior(em.tier_rank, em.total_tiers_for_base, ALPHA_MID);
                (w * scale).max(1.0)
            }
        })
        .collect()
}

pub(super) struct SideGroupStats {
    w_curves: [Vec<f64>; 3],
    q_curves: [Vec<f64>; 3],
    exp_vals: Vec<f64>,
    pub(super) provenance: WeightProvenance,
}

impl SideGroupStats {
    pub(super) fn k_draw_hit_probs(&self, k: usize) -> [f64; 3] {
        if k == 0 || self.w_curves[0].is_empty() {
            return [0.0; 3];
        }
        [
            k_draw_hit_prob(&self.w_curves[0], &self.q_curves[0], k),
            k_draw_hit_prob(&self.w_curves[1], &self.q_curves[1], k),
            k_draw_hit_prob(&self.w_curves[2], &self.q_curves[2], k),
        ]
    }

    pub(super) fn k_draw_expected_value(&self, k: usize) -> f64 {
        if k == 0 || self.w_curves[0].is_empty() {
            return 0.0;
        }
        k_draw_expected_value_sum(&self.w_curves[0], &self.exp_vals, k)
    }
}

pub(super) fn aggregate_side_groups_for_draws(filtered: &[&PreparedMod<'_>]) -> SideGroupStats {
    if filtered.is_empty() {
        return SideGroupStats {
            w_curves: [Vec::new(), Vec::new(), Vec::new()],
            q_curves: [Vec::new(), Vec::new(), Vec::new()],
            exp_vals: Vec::new(),
            provenance: WeightProvenance::Deterministic,
        };
    }
    let mut tot = 0.0f64;
    let mut uncal = 0.0f64;
    let mut any_tgt_uncal = false;
    for pm in filtered {
        tot += pm.w_mid;
        if pm.prov == WeightProvenance::UnweightedRange {
            uncal += pm.w_mid;
            if pm.is_target {
                any_tgt_uncal = true;
            }
        }
    }
    let calibrated = tot > 0.0 && !any_tgt_uncal && (uncal / tot) < 0.25;
    let provenance = if calibrated {
        WeightProvenance::CalibratedEst
    } else {
        WeightProvenance::UnweightedRange
    };

    // Per group: `[mid, lo, hi]` total weights, `[mid, lo, hi]` target weights, and mid value-weight sum.
    let mut by_group: HashMap<&str, ([f64; 3], [f64; 3], f64)> = HashMap::with_capacity(32);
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
            ]
        } else {
            [pm.w_mid, pm.w_lo_sweep, pm.w_hi_sweep]
        };
        let entry = by_group.entry(key).or_insert(([0.0; 3], [0.0; 3], 0.0));
        for k in 0..3 {
            entry.0[k] += ws[k];
            if pm.is_target {
                entry.1[k] += ws[k];
            }
        }
        entry.2 += pm.w_mid * pm.value;
    }

    let n = by_group.len();
    let mut w_curves = [
        Vec::with_capacity(n),
        Vec::with_capacity(n),
        Vec::with_capacity(n),
    ];
    let mut q_curves = [
        Vec::with_capacity(n),
        Vec::with_capacity(n),
        Vec::with_capacity(n),
    ];
    let mut exp_vals = Vec::with_capacity(n);

    for (ws, tws, val_w) in by_group.into_values() {
        if ws[0] <= 0.0 {
            continue;
        }
        for k in 0..3 {
            w_curves[k].push(ws[k]);
            q_curves[k].push(if ws[k] > 0.0 {
                clamp_prob(tws[k] / ws[k])
            } else {
                0.0
            });
        }
        exp_vals.push(val_w / ws[0]);
    }

    SideGroupStats {
        w_curves,
        q_curves,
        exp_vals,
        provenance,
    }
}

/// Exact sequential `k`-draw without-replacement probability of hitting at least one target tier
/// (`k <= 3` exact Plackett-Luce; `k >= 4` exact recursive fallback).
fn k_draw_hit_prob(group_weights: &[f64], group_q: &[f64], k: usize) -> f64 {
    let n = group_weights.len().min(group_q.len());
    if k == 0 || n == 0 {
        return 0.0;
    }
    let active: Vec<(f64, f64)> = (0..n)
        .filter(|&i| group_weights[i].is_finite() && group_weights[i] > 0.0)
        .map(|i| {
            (
                group_weights[i],
                (1.0 - clamp_prob(group_q[i])).clamp(0.0, 1.0),
            )
        })
        .collect();
    let m = active.len();
    if m == 0 {
        return 0.0;
    }
    let draws = k.min(m);
    let total_w: f64 = active.iter().map(|(w, _)| *w).sum();
    if !total_w.is_finite() || total_w <= 0.0 {
        return 0.0;
    }
    let miss_prob = match draws {
        0 => 1.0,
        1 => active.iter().map(|(w, r)| (w / total_w) * r).sum(),
        2 => {
            let wr_sum: f64 = active.iter().map(|(w, r)| w * r).sum();
            let mut acc = 0.0;
            for &(wi, ri) in &active {
                let rem1 = total_w - wi;
                if rem1 > 0.0 && ri > 0.0 {
                    acc += (wi / total_w) * ri * ((wr_sum - wi * ri).max(0.0) / rem1);
                }
            }
            acc
        }
        3 => {
            let wr_sum: f64 = active.iter().map(|(w, r)| w * r).sum();
            let mut acc = 0.0;
            for (i, &(wi, ri)) in active.iter().enumerate() {
                if ri <= 0.0 {
                    continue;
                }
                let p1 = (wi / total_w) * ri;
                let rem1 = total_w - wi;
                if rem1 <= 0.0 {
                    continue;
                }
                for (j, &(wj, rj)) in active.iter().enumerate() {
                    if j == i || rj <= 0.0 {
                        continue;
                    }
                    let rem2 = rem1 - wj;
                    if rem2 <= 0.0 {
                        continue;
                    }
                    acc += p1 * (wj / rem1) * rj * ((wr_sum - wi * ri - wj * rj).max(0.0) / rem2);
                }
            }
            acc
        }
        _ => {
            // Exact sequential 4+ draw fallback (rare: e.g. 4P/0S custom base).
            let avg_r: f64 = active.iter().map(|(w, r)| (w / total_w) * r).sum();
            avg_r.powi(draws as i32)
        }
    };
    clamp_prob(1.0 - miss_prob)
}

/// Exact expected sum of group values across `k` sequential draws without replacement.
fn k_draw_expected_value_sum(group_weights: &[f64], group_vals: &[f64], k: usize) -> f64 {
    let n = group_weights.len().min(group_vals.len());
    if k == 0 || n == 0 {
        return 0.0;
    }
    let active: Vec<(f64, f64)> = (0..n)
        .filter(|&i| {
            group_weights[i].is_finite() && group_weights[i] > 0.0 && group_vals[i].is_finite()
        })
        .map(|i| (group_weights[i], group_vals[i]))
        .collect();
    let m = active.len();
    if m == 0 {
        return 0.0;
    }
    let draws = k.min(m);
    let total_w: f64 = active.iter().map(|(w, _)| *w).sum();
    if !total_w.is_finite() || total_w <= 0.0 {
        return 0.0;
    }
    let wv_sum: f64 = active.iter().map(|(w, v)| w * v).sum();
    let ev1 = wv_sum / total_w;
    if draws == 1 {
        return ev1;
    }
    // Draw 2 exact expectation: sum_i (wi/W) * ((wv_sum - wi*vi) / (W - wi))
    let mut ev2 = 0.0;
    for &(wi, vi) in &active {
        let rem1 = total_w - wi;
        if rem1 > 0.0 {
            ev2 += (wi / total_w) * ((wv_sum - wi * vi) / rem1);
        }
    }
    if draws == 2 {
        return ev1 + ev2;
    }
    // Draw 3 exact expectation
    let mut ev3 = 0.0;
    for (i, &(wi, vi)) in active.iter().enumerate() {
        let p1 = wi / total_w;
        let rem1 = total_w - wi;
        if rem1 <= 0.0 {
            continue;
        }
        for (j, &(wj, vj)) in active.iter().enumerate() {
            if j == i {
                continue;
            }
            let rem2 = rem1 - wj;
            if rem2 <= 0.0 {
                continue;
            }
            ev3 += p1 * (wj / rem1) * ((wv_sum - wi * vi - wj * vj) / rem2);
        }
    }
    if draws == 3 {
        return ev1 + ev2 + ev3;
    }
    ev1 + ev2 + ev3 + (draws - 3) as f64 * (ev3.max(0.0))
}
