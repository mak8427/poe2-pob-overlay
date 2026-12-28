use std::collections::{HashMap, HashSet};

use crate::data::{AffixSlot, CraftMod, CraftPool, ModPoolKind};
use crate::item_state::{CraftItemState, ItemRarity};
use crate::rules::{
    AbyssalBoneTier, ChaosOmens, CurrencyOrb, RulesConfig, SideOmen,
    abyssal_echoes_single_target_prob, alchemy_affix_splits, chaos_add_possible_slots,
    chaos_removal_distribution, collect_item_homogenising_tags, evaluate_fracturing_orb,
    filter_homogenising_pool_with_pool, filter_mods_with_floor_and_retention, orb_level_floor,
};
use crate::weights::{ALPHA_MID, WeightTable, normalize_base_bucket};

use super::pool_model::{BasePoolModel, FloorBucket, UnveilGroupStat};
use super::types::{
    CraftAbstractState, CraftPlanAction, CraftTargetSpec, MAX_TARGETS, project_concrete_internal,
};

// ===========================================================================
// Abstract & Step-0 Concrete Transition Kernel
// ===========================================================================

/// Deduplicates & normalizes successor abstract state probabilities in-place (ZERO HashMap!).
fn dedup_and_normalize_in_place(raw: &mut Vec<(CraftAbstractState, f64)>) {
    raw.retain(|&(_, p)| p.is_finite() && p > 1e-12);
    if raw.is_empty() {
        return;
    }
    if raw.len() == 1 {
        raw[0].1 = 1.0;
        return;
    }
    raw.sort_unstable_by_key(|&(s, _)| s.pack_u64());
    let mut write = 0usize;
    let mut total = 0.0f64;
    for read in 0..raw.len() {
        let (st, p) = raw[read];
        total += p;
        if write > 0 && raw[write - 1].0 == st {
            raw[write - 1].1 += p;
        } else {
            raw[write] = (st, p);
            write += 1;
        }
    }
    raw.truncate(write);
    if total <= 0.0 {
        raw.clear();
        return;
    }
    let inv = 1.0 / total;
    for (_, p) in raw.iter_mut() {
        *p *= inv;
    }
}

/// Probability mass over successor abstract states (deduplicated & normalized, zero HashMap).
fn normalize_transitions(
    mut raw: Vec<(CraftAbstractState, f64)>,
) -> Vec<(CraftAbstractState, f64)> {
    dedup_and_normalize_in_place(&mut raw);
    raw
}

/// Appends weighted single-mod roll outcomes from `state` into `outcomes`, scaled by `weight_scale`.
#[allow(clippy::too_many_arguments)]
fn roll_one_mod_into(
    state: CraftAbstractState,
    model: &BasePoolModel,
    allow_p: bool,
    allow_s: bool,
    floor: FloorBucket,
    next_rarity: u8,
    weight_scale: f64,
    outcomes: &mut Vec<(CraftAbstractState, f64)>,
) {
    let k = model.target_slots.len();
    let mut denom_total = 0.0f64;

    #[derive(Clone, Copy)]
    struct SideAdjusted {
        slot: AffixSlot,
        side_total: f64,
        target_w: [f64; MAX_TARGETS],
        target_low_below_w: [f64; MAX_TARGETS],
        target_low_above_w: [f64; MAX_TARGETS],
        junk_low_w: f64,
        junk_high_w: f64,
        wrong_low_w: f64,
        wrong_high_w: f64,
    }
    const EMPTY_ADJ: SideAdjusted = SideAdjusted {
        slot: AffixSlot::Unknown,
        side_total: 0.0,
        target_w: [0.0; MAX_TARGETS],
        target_low_below_w: [0.0; MAX_TARGETS],
        target_low_above_w: [0.0; MAX_TARGETS],
        junk_low_w: 0.0,
        junk_high_w: 0.0,
        wrong_low_w: 0.0,
        wrong_high_w: 0.0,
    };

    let mut sides_adj = [EMPTY_ADJ; 2];
    let mut sides_len = 0usize;
    let candidate_slots = [(allow_p, AffixSlot::Prefix), (allow_s, AffixSlot::Suffix)];

    for (allowed, slot) in candidate_slots {
        if !allowed {
            continue;
        }
        let Some(stats) = model.get_side_stats(slot, false, floor, state.elem_lock) else {
            continue;
        };
        if stats.total_w <= 0.0 {
            continue;
        }
        let mut target_w = [0.0f64; MAX_TARGETS];
        let mut target_low_below_w = [0.0f64; MAX_TARGETS];
        let mut target_low_above_w = [0.0f64; MAX_TARGETS];
        let mut target_sum = 0.0f64;
        let mut blocked_on_side = 0u8;

        for i in 0..k {
            if model.target_slots[i] != slot {
                continue;
            }
            let bit = 1u8 << i;
            if (state.blocked_target_mask & bit) != 0 {
                blocked_on_side += 1;
                continue;
            }
            if (state.target_mask & bit) == 0 {
                target_w[i] = stats.target_hit_w[i];
                target_low_below_w[i] = stats.target_low_below_w[i];
                target_low_above_w[i] = stats.target_low_above_w[i];
                target_sum += target_w[i] + target_low_below_w[i] + target_low_above_w[i];
            }
        }

        // Count existing PURE non-target junk mods on this side (subtracting blocked target mods
        // which are already excluded explicitly from `target_w`/`target_low_*_w` above!).
        let existing_junk_on_side = match slot {
            AffixSlot::Prefix => {
                let mut c = state.junk_p_low + state.junk_p_high;
                if state.frac_slot == CraftAbstractState::frac_junk_p(k) {
                    c += 1;
                }
                if state.desec_state == CraftAbstractState::desec_rev_junk_p_low(k)
                    || state.desec_state == CraftAbstractState::desec_rev_junk_p_high(k)
                {
                    c += 1;
                }
                c.saturating_sub(blocked_on_side)
            }
            AffixSlot::Suffix => {
                let mut c = state.junk_s_low + state.junk_s_high;
                if state.frac_slot == CraftAbstractState::frac_junk_s(k) {
                    c += 1;
                }
                if state.desec_state == CraftAbstractState::desec_rev_junk_s_low(k)
                    || state.desec_state == CraftAbstractState::desec_rev_junk_s_high(k)
                {
                    c += 1;
                }
                c.saturating_sub(blocked_on_side)
            }
            _ => 0,
        };

        // Scale ONLY pure non-elemental junk groups by existing pure junk count;
        // when `elem_lock == 0`, ZERO `wrong_elem` mods are on the item so `wrong_elem` stays unscaled!
        let existing_pure_junk = if state.elem_lock == 2 {
            existing_junk_on_side.saturating_sub(1)
        } else {
            existing_junk_on_side
        };
        let raw_pure_junk = stats.junk_low_w + stats.junk_high_w;
        let eff_pure_junk = if existing_pure_junk >= stats.junk_group_count {
            0.0
        } else {
            let removed_junk_w = (existing_pure_junk as f64) * stats.avg_junk_group_w;
            let min_rem = raw_pure_junk * 0.05;
            (raw_pure_junk - removed_junk_w).max(min_rem)
        };
        let pure_scale = if raw_pure_junk > 0.0 {
            eff_pure_junk / raw_pure_junk
        } else {
            0.0
        };
        let wrong_scale = if state.elem_lock == 2 { 0.5 } else { 1.0 };

        let jl = stats.junk_low_w * pure_scale;
        let jh = stats.junk_high_w * pure_scale;
        let wl = stats.wrong_elem_low_w * wrong_scale;
        let wh = stats.wrong_elem_high_w * wrong_scale;
        let side_total = target_sum + jl + jh + wl + wh;
        if side_total <= 0.0 {
            continue;
        }
        denom_total += side_total;
        sides_adj[sides_len] = SideAdjusted {
            slot,
            side_total,
            target_w,
            target_low_below_w,
            target_low_above_w,
            junk_low_w: jl,
            junk_high_w: jh,
            wrong_low_w: wl,
            wrong_high_w: wh,
        };
        sides_len += 1;
    }

    if denom_total <= 0.0 || sides_len == 0 {
        return;
    }
    // Exact PoE 2 1.0 rule: when BOTH Prefix and Suffix sides are open and have positive weight,
    // GGG picks Prefix vs Suffix 50/50 first, then rolls weighted within the chosen side!
    let side_weight = if sides_len == 2 {
        weight_scale * 0.5
    } else {
        weight_scale
    };

    for sa in &sides_adj[..sides_len] {
        let scale = side_weight / sa.side_total;
        for i in 0..k {
            let tw = sa.target_w[i];
            if tw > 0.0 {
                let mut ns = state;
                ns.rarity = next_rarity;
                ns.target_mask |= 1u8 << i;
                if !model.target_elem_blockers[i].is_empty() && ns.elem_lock == 0 {
                    ns.elem_lock = 1;
                }
                outcomes.push((ns, tw * scale));
            }
            let tlb = sa.target_low_below_w[i];
            if tlb > 0.0 {
                let mut ns = state;
                ns.rarity = next_rarity;
                ns.blocked_target_mask |= 1u8 << i;
                if sa.slot == AffixSlot::Prefix {
                    ns.junk_p_low = ns.junk_p_low.saturating_add(1);
                } else {
                    ns.junk_s_low = ns.junk_s_low.saturating_add(1);
                }
                outcomes.push((ns, tlb * scale));
            }
            let tla = sa.target_low_above_w[i];
            if tla > 0.0 {
                let mut ns = state;
                ns.rarity = next_rarity;
                ns.blocked_target_mask |= 1u8 << i;
                if sa.slot == AffixSlot::Prefix {
                    ns.junk_p_high = ns.junk_p_high.saturating_add(1);
                } else {
                    ns.junk_s_high = ns.junk_s_high.saturating_add(1);
                }
                outcomes.push((ns, tla * scale));
            }
        }
        // When `state.elem_lock == 2`, `wrong_*` produces the exact same successor state as `junk_*`,
        // so merge them directly right here to keep single-roll outputs 100% duplicate-free!
        let (eff_jl, eff_wl) = if state.elem_lock == 2 {
            (sa.junk_low_w + sa.wrong_low_w, 0.0)
        } else {
            (sa.junk_low_w, sa.wrong_low_w)
        };
        let (eff_jh, eff_wh) = if state.elem_lock == 2 {
            (sa.junk_high_w + sa.wrong_high_w, 0.0)
        } else {
            (sa.junk_high_w, sa.wrong_high_w)
        };
        if eff_jl > 0.0 {
            let mut ns = state;
            ns.rarity = next_rarity;
            if sa.slot == AffixSlot::Prefix {
                ns.junk_p_low = ns.junk_p_low.saturating_add(1);
            } else {
                ns.junk_s_low = ns.junk_s_low.saturating_add(1);
            }
            outcomes.push((ns, eff_jl * scale));
        }
        if eff_jh > 0.0 {
            let mut ns = state;
            ns.rarity = next_rarity;
            if sa.slot == AffixSlot::Prefix {
                ns.junk_p_high = ns.junk_p_high.saturating_add(1);
            } else {
                ns.junk_s_high = ns.junk_s_high.saturating_add(1);
            }
            outcomes.push((ns, eff_jh * scale));
        }
        if eff_wl > 0.0 {
            let mut ns = state;
            ns.rarity = next_rarity;
            if sa.slot == AffixSlot::Prefix {
                ns.junk_p_low = ns.junk_p_low.saturating_add(1);
            } else {
                ns.junk_s_low = ns.junk_s_low.saturating_add(1);
            }
            ns.elem_lock = 2;
            outcomes.push((ns, eff_wl * scale));
        }
        if eff_wh > 0.0 {
            let mut ns = state;
            ns.rarity = next_rarity;
            if sa.slot == AffixSlot::Prefix {
                ns.junk_p_high = ns.junk_p_high.saturating_add(1);
            } else {
                ns.junk_s_high = ns.junk_s_high.saturating_add(1);
            }
            ns.elem_lock = 2;
            outcomes.push((ns, eff_wh * scale));
        }
    }
}

/// Computes single-mod roll transition probabilities from `state` across `allowed_slots` at `floor`.
fn roll_one_mod_transitions(
    state: CraftAbstractState,
    model: &BasePoolModel,
    allowed_slots: &[AffixSlot],
    floor: FloorBucket,
    next_rarity: u8,
) -> Vec<(CraftAbstractState, f64)> {
    let allow_p = allowed_slots.contains(&AffixSlot::Prefix);
    let allow_s = allowed_slots.contains(&AffixSlot::Suffix);
    let mut outcomes: Vec<(CraftAbstractState, f64)> = Vec::with_capacity(12);
    roll_one_mod_into(
        state,
        model,
        allow_p,
        allow_s,
        floor,
        next_rarity,
        1.0,
        &mut outcomes,
    );
    outcomes
}

/// Packed memoization key for Plackett-Luce 3-draw unveil probabilities.
pub(super) type UnveilCacheKey = u32;
/// Zero-alloc `Copy` cached unveil outcome distribution.
#[derive(Debug, Clone, Copy)]
pub(super) struct CachedUnveilDist {
    target_hits: [(u8, f64); MAX_TARGETS],
    target_hits_len: u8,
    p_miss_low: f64,
    p_miss_high: f64,
    p_wrong_low: f64,
    p_wrong_high: f64,
    p_block_low: [f64; MAX_TARGETS],
    p_block_high: [f64; MAX_TARGETS],
}

#[inline]
const fn pack_unveil_key(
    is_suffix: bool,
    floor: FloorBucket,
    elem_lock: u8,
    target_mask: u8,
    blocked_mask: u8,
    existing_junk: u8,
    echoes: bool,
) -> UnveilCacheKey {
    (is_suffix as u32)
        | ((floor.idx() as u32) << 1)
        | ((elem_lock as u32 & 3) << 4)
        | ((target_mask as u32 & 15) << 6)
        | ((blocked_mask as u32 & 15) << 10)
        | ((existing_junk as u32 & 15) << 14)
        | ((echoes as u32) << 18)
}

/// Zero-alloc exact Plackett-Luce 3-draw unveil transitions (with optional `Abyssal Echoes`
/// 1-time commit-or-discard reroll: `1 - (1 - p3)^2`) appended into `outcomes` scaled by `p_scale`.
#[allow(clippy::too_many_arguments)]
fn unveil_transitions_on_side_into(
    state: CraftAbstractState,
    model: &BasePoolModel,
    side: AffixSlot,
    floor: FloorBucket,
    echoes: bool,
    p_scale: f64,
    cache: Option<&mut HashMap<UnveilCacheKey, CachedUnveilDist>>,
    outcomes: &mut Vec<(CraftAbstractState, f64)>,
) {
    let k = model.target_slots.len();
    let is_suffix = side == AffixSlot::Suffix;
    let blocked_on_side = (0..k)
        .filter(|&i| model.target_slots[i] == side && (state.blocked_target_mask & (1u8 << i)) != 0)
        .count() as u8;
    let existing_junk = match side {
        AffixSlot::Prefix => (state.junk_p_low
            + state.junk_p_high
            + u8::from(state.frac_slot == CraftAbstractState::frac_junk_p(k)))
        .saturating_sub(blocked_on_side),
        AffixSlot::Suffix => (state.junk_s_low
            + state.junk_s_high
            + u8::from(state.frac_slot == CraftAbstractState::frac_junk_s(k)))
        .saturating_sub(blocked_on_side),
        _ => 0,
    };
    let key = pack_unveil_key(
        is_suffix,
        floor,
        state.elem_lock,
        state.target_mask,
        state.blocked_target_mask,
        existing_junk,
        echoes,
    );

    let dist = if let Some(&c) = cache.as_ref().and_then(|m| m.get(&key)) {
        c
    } else {
        let computed =
            compute_unveil_dist(state, model, side, floor, echoes, existing_junk as usize);
        if let Some(m) = cache {
            m.insert(key, computed);
        }
        computed
    };

    let mut sum = 0.0f64;
    for &(_, share) in &dist.target_hits[..(dist.target_hits_len as usize)] {
        if share > 0.0 {
            sum += share;
        }
    }
    if dist.p_miss_low > 1e-12 {
        sum += dist.p_miss_low;
    }
    if dist.p_miss_high > 1e-12 {
        sum += dist.p_miss_high;
    }
    if dist.p_wrong_low > 1e-12 {
        sum += dist.p_wrong_low;
    }
    if dist.p_wrong_high > 1e-12 {
        sum += dist.p_wrong_high;
    }
    for i in 0..k {
        if dist.p_block_low[i] > 1e-12 {
            sum += dist.p_block_low[i];
        }
        if dist.p_block_high[i] > 1e-12 {
            sum += dist.p_block_high[i];
        }
    }
    if sum <= 0.0 {
        return;
    }
    let norm = p_scale / sum;

    for &(ti_u8, share) in &dist.target_hits[..(dist.target_hits_len as usize)] {
        if share > 0.0 {
            let ti = ti_u8 as usize;
            let mut ns = state;
            ns.target_mask |= 1u8 << ti;
            ns.desec_state = 3 + ti_u8;
            if !model.target_elem_blockers[ti].is_empty() && ns.elem_lock == 0 {
                ns.elem_lock = 1;
            }
            outcomes.push((ns, share * norm));
        }
    }
    let (low_code, high_code) = if side == AffixSlot::Prefix {
        (
            CraftAbstractState::desec_rev_junk_p_low(k),
            CraftAbstractState::desec_rev_junk_p_high(k),
        )
    } else {
        (
            CraftAbstractState::desec_rev_junk_s_low(k),
            CraftAbstractState::desec_rev_junk_s_high(k),
        )
    };
    if dist.p_miss_low > 1e-12 {
        let mut ns = state;
        ns.desec_state = low_code;
        outcomes.push((ns, dist.p_miss_low * norm));
    }
    if dist.p_miss_high > 1e-12 {
        let mut ns = state;
        ns.desec_state = high_code;
        outcomes.push((ns, dist.p_miss_high * norm));
    }
    if dist.p_wrong_low > 1e-12 {
        let mut ns = state;
        ns.desec_state = low_code;
        ns.elem_lock = 2;
        outcomes.push((ns, dist.p_wrong_low * norm));
    }
    if dist.p_wrong_high > 1e-12 {
        let mut ns = state;
        ns.desec_state = high_code;
        ns.elem_lock = 2;
        outcomes.push((ns, dist.p_wrong_high * norm));
    }
    for i in 0..k {
        if dist.p_block_low[i] > 1e-12 {
            let mut ns = state;
            ns.desec_state = low_code;
            ns.blocked_target_mask |= 1u8 << i;
            outcomes.push((ns, dist.p_block_low[i] * norm));
        }
        if dist.p_block_high[i] > 1e-12 {
            let mut ns = state;
            ns.desec_state = high_code;
            ns.blocked_target_mask |= 1u8 << i;
            outcomes.push((ns, dist.p_block_high[i] * norm));
        }
    }
}

fn compute_unveil_dist(
    state: CraftAbstractState,
    model: &BasePoolModel,
    side: AffixSlot,
    floor: FloorBucket,
    echoes: bool,
    existing_junk: usize,
) -> CachedUnveilDist {
    let empty = CachedUnveilDist {
        target_hits: [(0, 0.0); MAX_TARGETS],
        target_hits_len: 0,
        p_miss_low: 0.0,
        p_miss_high: 0.0,
        p_wrong_low: 0.0,
        p_wrong_high: 0.0,
        p_block_low: [0.0; MAX_TARGETS],
        p_block_high: [0.0; MAX_TARGETS],
    };
    let Some(stats) = model.get_side_stats(side, true, floor, state.elem_lock) else {
        return empty;
    };
    if stats.unveil_groups.is_empty() {
        return empty;
    }

    let k = model.target_slots.len();
    let is_side_target = |g: &UnveilGroupStat| -> Option<(usize, f64)> {
        g.target
            .filter(|&(ti, _)| ti < k && model.target_slots[ti] == side)
    };

    // Exclude `existing_junk` non-target groups evenly across the sorted weight spectrum
    // (never biasing by dropping only the heaviest or lightest groups!).
    let total_junk_groups = stats
        .unveil_groups
        .iter()
        .filter(|g| is_side_target(g).is_none())
        .count();
    let skip_cnt = if total_junk_groups > existing_junk + 3 {
        existing_junk
    } else {
        total_junk_groups.saturating_sub(3).min(existing_junk)
    };

    let mut active_groups: Vec<&UnveilGroupStat> = Vec::with_capacity(stats.unveil_groups.len());
    let mut junk_idx = 0usize;
    let mut skipped_junk = 0usize;
    for g in &stats.unveil_groups {
        if let Some((ti, _)) = is_side_target(g) {
            if (state.target_mask & (1u8 << ti)) != 0
                || (state.blocked_target_mask & (1u8 << ti)) != 0
            {
                continue;
            }
            active_groups.push(g);
        } else {
            let should_skip = if skip_cnt > 0 && total_junk_groups > 0 {
                let next_slot =
                    (skipped_junk * total_junk_groups + total_junk_groups / 2) / skip_cnt;
                skipped_junk < skip_cnt && junk_idx == next_slot
            } else {
                false
            };
            junk_idx += 1;
            if should_skip {
                skipped_junk += 1;
                continue;
            }
            active_groups.push(g);
        }
    }

    if active_groups.is_empty() {
        return empty;
    }

    let mut g_weights: Vec<f64> = Vec::with_capacity(active_groups.len());
    let mut any_q: Vec<f64> = Vec::with_capacity(active_groups.len());
    let mut unhit_targets_on_side = [0usize; MAX_TARGETS];
    let mut unhit_len = 0usize;
    let mut pure_low_w = 0.0f64;
    let mut pure_high_w = 0.0f64;
    let mut wrong_low_w = 0.0f64;
    let mut wrong_high_w = 0.0f64;
    let mut block_low_w = [0.0f64; MAX_TARGETS];
    let mut block_high_w = [0.0f64; MAX_TARGETS];

    for g in &active_groups {
        g_weights.push(g.total_w);
        if let Some((ti, hw)) = is_side_target(g) {
            let q = if hw > 0.0 && g.total_w > 0.0 {
                (hw / g.total_w).clamp(0.0, 1.0)
            } else {
                0.0
            };
            any_q.push(q);
            if hw > 0.0
                && !unhit_targets_on_side[..unhit_len].contains(&ti)
                && unhit_len < MAX_TARGETS
            {
                unhit_targets_on_side[unhit_len] = ti;
                unhit_len += 1;
            }
            block_low_w[ti] += g.low_w;
            block_high_w[ti] += g.high_w;
        } else {
            any_q.push(0.0);
            if g.wrong_elem && state.elem_lock != 2 {
                wrong_low_w += g.low_w;
                wrong_high_w += g.high_w;
            } else {
                pure_low_w += g.low_w;
                pure_high_w += g.high_w;
            }
        }
    }

    let p3_any = crate::advisor::unveil_3_hit_prob(&g_weights, &any_q);
    let p_hit_any = if echoes {
        abyssal_echoes_single_target_prob(p3_any)
    } else {
        p3_any
    };

    let mut target_hits = [(0u8, 0.0f64); MAX_TARGETS];
    let mut target_hits_len = 0u8;
    if p_hit_any > 0.0 && unhit_len > 0 {
        if unhit_len == 1 {
            target_hits[0] = (unhit_targets_on_side[0] as u8, p_hit_any);
            target_hits_len = 1;
        } else {
            let mut indiv_p = [(0usize, 0.0f64); MAX_TARGETS];
            let mut sum_indiv = 0.0f64;
            for (idx, &ti) in unhit_targets_on_side[..unhit_len].iter().enumerate() {
                let q_i: Vec<f64> = active_groups
                    .iter()
                    .map(|g| match is_side_target(g) {
                        Some((t, hw)) if t == ti && hw > 0.0 => (hw / g.total_w).clamp(0.0, 1.0),
                        _ => 0.0,
                    })
                    .collect();
                let pi = crate::advisor::unveil_3_hit_prob(&g_weights, &q_i);
                indiv_p[idx] = (ti, pi);
                sum_indiv += pi;
            }
            for &(ti, pi) in &indiv_p[..unhit_len] {
                let share = if sum_indiv > 0.0 {
                    p_hit_any * (pi / sum_indiv)
                } else {
                    p_hit_any / (unhit_len as f64)
                };
                if share > 0.0 {
                    target_hits[target_hits_len as usize] = (ti as u8, share);
                    target_hits_len += 1;
                }
            }
        }
    }

    let p_miss = (1.0 - p_hit_any).max(0.0);
    let mut p_miss_low = 0.0f64;
    let mut p_miss_high = 0.0f64;
    let mut p_wrong_low = 0.0f64;
    let mut p_wrong_high = 0.0f64;
    let mut p_block_low = [0.0f64; MAX_TARGETS];
    let mut p_block_high = [0.0f64; MAX_TARGETS];

    if p_miss > 1e-12 {
        let pure_w = pure_low_w + pure_high_w;
        let wrong_w = wrong_low_w + wrong_high_w;
        let block_w: f64 = (0..k).map(|i| block_low_w[i] + block_high_w[i]).sum();
        let tot_miss_w = pure_w + wrong_w + block_w;

        if tot_miss_w <= 0.0 {
            p_miss_low = p_miss * 0.5;
            p_miss_high = p_miss * 0.5;
        } else {
            // Rational crafter prefers harmless pure junk (and low-iLvl over high-iLvl for safe
            // Whittling); only forced into a blocking lower-tier target or wrong_elem when all 3
            // unveiled options are harmful!
            let p_pure_1 = (pure_w / tot_miss_w).clamp(0.0, 1.0);
            let p_any_pure = 1.0 - (1.0 - p_pure_1).powi(3);
            let p_all_harmful = (1.0 - p_pure_1).powi(3);

            if p_any_pure > 1e-12 && pure_w > 0.0 {
                let p_pure_low_1 = (pure_low_w / tot_miss_w).clamp(0.0, 1.0);
                let p_any_pure_low = (1.0 - (1.0 - p_pure_low_1).powi(3)).min(p_any_pure);
                p_miss_low = p_miss * p_any_pure_low;
                p_miss_high = p_miss * (p_any_pure - p_any_pure_low).max(0.0);
            }

            if p_all_harmful > 1e-12 {
                // Forced into wrong_elem ONLY when all 3 options are wrong_elem (or no blocked option exists).
                let p_all_wrong = if block_w <= 0.0 {
                    p_all_harmful
                } else {
                    (wrong_w / tot_miss_w)
                        .clamp(0.0, 1.0)
                        .powi(3)
                        .min(p_all_harmful)
                };
                if p_all_wrong > 1e-12 && wrong_w > 0.0 {
                    let frac_low = (wrong_low_w / wrong_w).clamp(0.0, 1.0);
                    p_wrong_low = p_miss * p_all_wrong * frac_low;
                    p_wrong_high = p_miss * p_all_wrong * (1.0 - frac_low);
                }
                let p_forced_block = (p_all_harmful - p_all_wrong).max(0.0);
                if p_forced_block > 1e-12 && block_w > 0.0 {
                    for i in 0..k {
                        let bw_i = block_low_w[i] + block_high_w[i];
                        if bw_i > 0.0 {
                            let share_i = p_miss * p_forced_block * (bw_i / block_w);
                            let frac_low = (block_low_w[i] / bw_i).clamp(0.0, 1.0);
                            p_block_low[i] = share_i * frac_low;
                            p_block_high[i] = share_i * (1.0 - frac_low);
                        }
                    }
                }
            }
        }
    }

    CachedUnveilDist {
        target_hits,
        target_hits_len,
        p_miss_low,
        p_miss_high,
        p_wrong_low,
        p_wrong_high,
        p_block_low,
        p_block_high,
    }
}

/// Resets `elem_lock = 1 -> model.base_elem_lock` when removing the last element-locked target.
#[inline]
fn recompute_elem_lock_after_target_removal(ns: &mut CraftAbstractState, model: &BasePoolModel) {
    let k = model.target_slots.len();
    if ns.elem_lock == 1
        && !(0..k).any(|j| {
            (ns.target_mask & (1u8 << j)) != 0 && !model.target_elem_blockers[j].is_empty()
        })
    {
        ns.elem_lock = model.base_elem_lock;
    }
}

/// Splits a junk-removal outcome `(ns_base, slot, weight)` across blocked-target unmasking
/// probabilities (including fractured & revealed desecrated junk in denominators) AND the
/// `1 / prev_wrong_capable_junk` branch to clear `elem_lock = 2` on junk removal.
fn push_junk_removal_with_unblock(
    out: &mut Vec<(CraftAbstractState, AffixSlot, f64)>,
    ns_base: CraftAbstractState,
    slot: AffixSlot,
    is_low_removed: bool,
    prev_bucket_cnt: u8,
    weight: f64,
    model: &BasePoolModel,
) {
    if weight <= 0.0 {
        return;
    }
    let k = model.target_slots.len();
    let mut blocked_indices = [0usize; MAX_TARGETS];
    let mut blocked_len = 0usize;
    for i in 0..k {
        let can_block_high = (model.target_can_block_high_mask & (1u8 << i)) != 0;
        if (ns_base.blocked_target_mask & (1u8 << i)) != 0
            && model.target_slots[i] == slot
            && (is_low_removed || can_block_high)
        {
            blocked_indices[blocked_len] = i;
            blocked_len += 1;
        }
    }
    // Count ALL remaining junk mods on this side, including fractured and revealed desecrated junk!
    let (rem_same_bucket, rem_total_junk) = if slot == AffixSlot::Prefix {
        let reg = ns_base.junk_p_low + ns_base.junk_p_high;
        let frac = u8::from(ns_base.frac_slot == CraftAbstractState::frac_junk_p(k));
        let rev_lo = u8::from(ns_base.desec_state == CraftAbstractState::desec_rev_junk_p_low(k));
        let rev_hi = u8::from(ns_base.desec_state == CraftAbstractState::desec_rev_junk_p_high(k));
        let same = if is_low_removed {
            ns_base.junk_p_low + rev_lo + frac
        } else {
            ns_base.junk_p_high + rev_hi + frac
        };
        (same, reg + frac + rev_lo + rev_hi)
    } else {
        let reg = ns_base.junk_s_low + ns_base.junk_s_high;
        let frac = u8::from(ns_base.frac_slot == CraftAbstractState::frac_junk_s(k));
        let rev_lo = u8::from(ns_base.desec_state == CraftAbstractState::desec_rev_junk_s_low(k));
        let rev_hi = u8::from(ns_base.desec_state == CraftAbstractState::desec_rev_junk_s_high(k));
        let same = if is_low_removed {
            ns_base.junk_s_low + rev_lo + frac
        } else {
            ns_base.junk_s_high + rev_hi + frac
        };
        (same, reg + frac + rev_lo + rev_hi)
    };

    // Probability that the removed junk mod was the wrong-element blocker (`elem_lock == 2`).
    let wrong_mask = if model.wrong_elem_sides_mask == 0 {
        3u8
    } else {
        model.wrong_elem_sides_mask
    };
    let slot_bit = if slot == AffixSlot::Prefix { 1u8 } else { 2u8 };
    let rem_wrong_capable = wrong_capable_junk_count(ns_base, model);
    let can_clear_elem =
        ns_base.elem_lock == 2 && model.base_elem_lock == 0 && (wrong_mask & slot_bit) != 0;
    let cleared_elem_lock = if (0..k).any(|j| {
        (ns_base.target_mask & (1u8 << j)) != 0 && !model.target_elem_blockers[j].is_empty()
    }) {
        1u8
    } else {
        0u8
    };
    let p_clear_elem = if can_clear_elem && rem_wrong_capable > 0 {
        1.0 / ((rem_wrong_capable as f64) + 1.0)
    } else {
        0.0
    };

    if rem_total_junk == 0 {
        let mut ns = ns_base;
        for (i, &tslot) in model.target_slots.iter().enumerate().take(k) {
            if tslot == slot {
                ns.blocked_target_mask &= !(1u8 << i);
            }
        }
        if p_clear_elem > 1e-12 {
            let mut ns_clr = ns;
            ns_clr.elem_lock = cleared_elem_lock;
            out.push((ns_clr, slot, weight * p_clear_elem));
            let p_keep = (1.0 - p_clear_elem).max(0.0);
            if p_keep > 1e-12 {
                out.push((ns, slot, weight * p_keep));
            }
        } else {
            out.push((ns, slot, weight));
        }
        return;
    }

    let prev_side_total = rem_total_junk.saturating_add(1);
    let prev_bucket_total = rem_same_bucket.saturating_add(1).max(prev_bucket_cnt);

    if (blocked_len == 0 || prev_bucket_total == 0) && p_clear_elem <= 1e-12 {
        out.push((ns_base, slot, weight));
        return;
    }

    // Only when a target actually HAS blocking tiers inside `[l_min, target_min_ilvl[i])`
    // (`target_can_block_high_mask`) can its blocker sit in `junk_high` as well as `junk_low`;
    // in that case weight unblock probability by total side junk (including fractured & desecrated)
    // so removing `junk_low = 1` cannot force `p = 1.0` while other junk remains!
    let mut p_event_total = p_clear_elem;
    let mut per_target_p = [0.0f64; MAX_TARGETS];
    if prev_bucket_total > 0 {
        for idx in 0..blocked_len {
            let ti = blocked_indices[idx];
            let can_block_high = (model.target_can_block_high_mask & (1u8 << ti)) != 0;
            let denom_u8 = if can_block_high {
                prev_side_total.max(prev_bucket_total)
            } else {
                prev_bucket_total
            };
            let denom = (denom_u8 as f64).max(blocked_len as f64);
            let p_i = (1.0 / denom).min(1.0 / (blocked_len as f64));
            per_target_p[idx] = p_i;
            p_event_total += p_i;
        }
    }
    let scale = if p_event_total > 1.0 {
        1.0 / p_event_total
    } else {
        1.0
    };
    let mut sum_emitted = 0.0f64;
    for idx in 0..blocked_len {
        let ti = blocked_indices[idx];
        let p_i = (per_target_p[idx] * scale).clamp(0.0, 1.0);
        if p_i > 1e-12 {
            let mut ns = ns_base;
            ns.blocked_target_mask &= !(1u8 << ti);
            out.push((ns, slot, weight * p_i));
            sum_emitted += p_i;
        }
    }
    if p_clear_elem > 1e-12 {
        let p_c = (p_clear_elem * scale).clamp(0.0, 1.0);
        if p_c > 1e-12 {
            let mut ns_clr = ns_base;
            ns_clr.elem_lock = cleared_elem_lock;
            out.push((ns_clr, slot, weight * p_c));
            sum_emitted += p_c;
        }
    }
    let p_keep = (1.0 - sum_emitted).max(0.0);
    if p_keep > 1e-12 {
        out.push((ns_base, slot, weight * p_keep));
    }
}

/// Zero-alloc variant writing uniformly random non-fractured removals directly into `entries`.
fn remove_uniform_non_fractured_into(
    state: CraftAbstractState,
    model: &BasePoolModel,
    side_filter: Option<AffixSlot>,
    entries: &mut Vec<(CraftAbstractState, AffixSlot, f64)>,
) {
    entries.clear();
    let k = model.target_slots.len();
    let allow_p = side_filter.is_none() || side_filter == Some(AffixSlot::Prefix);
    let allow_s = side_filter.is_none() || side_filter == Some(AffixSlot::Suffix);
    let mut total_cnt = 0.0f64;

    // 1. Non-fractured target mods
    for i in 0..k {
        if (state.target_mask & (1u8 << i)) != 0 && !state.is_target_fractured(i) {
            let slot = model.target_slots[i];
            if (slot == AffixSlot::Prefix && allow_p) || (slot == AffixSlot::Suffix && allow_s) {
                let mut ns = state;
                ns.target_mask &= !(1u8 << i);
                if ns.is_target_desecrated(i) {
                    ns.desec_state = 0;
                }
                recompute_elem_lock_after_target_removal(&mut ns, model);
                entries.push((ns, slot, 1.0));
                total_cnt += 1.0;
            }
        }
    }

    // 2. Non-fractured junk mods (P low/high, S low/high)
    if allow_p && state.junk_p_low > 0 {
        let c = state.junk_p_low as f64;
        let mut ns = state;
        ns.junk_p_low -= 1;
        clear_wrong_elem_if_no_junk(&mut ns, model);
        push_junk_removal_with_unblock(
            entries,
            ns,
            AffixSlot::Prefix,
            true,
            state.junk_p_low,
            c,
            model,
        );
        total_cnt += c;
    }
    if allow_p && state.junk_p_high > 0 {
        let c = state.junk_p_high as f64;
        let mut ns = state;
        ns.junk_p_high -= 1;
        clear_wrong_elem_if_no_junk(&mut ns, model);
        push_junk_removal_with_unblock(
            entries,
            ns,
            AffixSlot::Prefix,
            false,
            state.junk_p_high,
            c,
            model,
        );
        total_cnt += c;
    }
    if allow_s && state.junk_s_low > 0 {
        let c = state.junk_s_low as f64;
        let mut ns = state;
        ns.junk_s_low -= 1;
        clear_wrong_elem_if_no_junk(&mut ns, model);
        push_junk_removal_with_unblock(
            entries,
            ns,
            AffixSlot::Suffix,
            true,
            state.junk_s_low,
            c,
            model,
        );
        total_cnt += c;
    }
    if allow_s && state.junk_s_high > 0 {
        let c = state.junk_s_high as f64;
        let mut ns = state;
        ns.junk_s_high -= 1;
        clear_wrong_elem_if_no_junk(&mut ns, model);
        push_junk_removal_with_unblock(
            entries,
            ns,
            AffixSlot::Suffix,
            false,
            state.junk_s_high,
            c,
            model,
        );
        total_cnt += c;
    }

    // 3. Desecrated non-target mods (including unrevealed!)
    if allow_p
        && (state.desec_state == 1
            || state.desec_state == CraftAbstractState::desec_rev_junk_p_low(k)
            || state.desec_state == CraftAbstractState::desec_rev_junk_p_high(k))
    {
        let is_unrev = state.desec_state == 1;
        let is_low = state.desec_state == CraftAbstractState::desec_rev_junk_p_low(k);
        let mut ns = state;
        ns.desec_state = 0;
        clear_wrong_elem_if_no_junk(&mut ns, model);
        if is_unrev {
            entries.push((ns, AffixSlot::Prefix, 1.0));
        } else {
            let prev_cnt = if is_low {
                state.junk_p_low.saturating_add(1)
            } else {
                state.junk_p_high.saturating_add(1)
            };
            push_junk_removal_with_unblock(
                entries,
                ns,
                AffixSlot::Prefix,
                is_low,
                prev_cnt,
                1.0,
                model,
            );
        }
        total_cnt += 1.0;
    }
    if allow_s
        && (state.desec_state == 2
            || state.desec_state == CraftAbstractState::desec_rev_junk_s_low(k)
            || state.desec_state == CraftAbstractState::desec_rev_junk_s_high(k))
    {
        let is_unrev = state.desec_state == 2;
        let is_low = state.desec_state == CraftAbstractState::desec_rev_junk_s_low(k);
        let mut ns = state;
        ns.desec_state = 0;
        clear_wrong_elem_if_no_junk(&mut ns, model);
        if is_unrev {
            entries.push((ns, AffixSlot::Suffix, 1.0));
        } else {
            let prev_cnt = if is_low {
                state.junk_s_low.saturating_add(1)
            } else {
                state.junk_s_high.saturating_add(1)
            };
            push_junk_removal_with_unblock(
                entries,
                ns,
                AffixSlot::Suffix,
                is_low,
                prev_cnt,
                1.0,
                model,
            );
        }
        total_cnt += 1.0;
    }

    if total_cnt <= 0.0 {
        entries.clear();
        return;
    }
    let inv = 1.0 / total_cnt;
    for e in entries.iter_mut() {
        e.2 *= inv;
    }
}

#[inline]
fn wrong_capable_junk_count(ns: CraftAbstractState, model: &BasePoolModel) -> u8 {
    let k = model.target_slots.len();
    let mask = if model.wrong_elem_sides_mask == 0 {
        3u8
    } else {
        model.wrong_elem_sides_mask
    };
    let mut rem_junk = 0u8;
    if (mask & 1) != 0 {
        rem_junk = rem_junk
            .saturating_add(ns.junk_p_low)
            .saturating_add(ns.junk_p_high)
            .saturating_add(u8::from(ns.frac_slot == CraftAbstractState::frac_junk_p(k)))
            .saturating_add(u8::from(
                ns.desec_state == CraftAbstractState::desec_rev_junk_p_low(k)
                    || ns.desec_state == CraftAbstractState::desec_rev_junk_p_high(k),
            ));
    }
    if (mask & 2) != 0 {
        rem_junk = rem_junk
            .saturating_add(ns.junk_s_low)
            .saturating_add(ns.junk_s_high)
            .saturating_add(u8::from(ns.frac_slot == CraftAbstractState::frac_junk_s(k)))
            .saturating_add(u8::from(
                ns.desec_state == CraftAbstractState::desec_rev_junk_s_low(k)
                    || ns.desec_state == CraftAbstractState::desec_rev_junk_s_high(k),
            ));
    }
    rem_junk
}

/// If `elem_lock == 2` came from a rolled junk mod (not permanently baked into the base like
/// `Withered Wand`), clear `elem_lock` when zero non-fractured, fractured, and desecrated
/// junk mods remain on wrong-element-capable side(s).
fn clear_wrong_elem_if_no_junk(ns: &mut CraftAbstractState, model: &BasePoolModel) {
    if ns.elem_lock == 2 && model.base_elem_lock == 0 && wrong_capable_junk_count(*ns, model) == 0 {
        let k = model.target_slots.len();
        ns.elem_lock = if (0..k).any(|j| {
            (ns.target_mask & (1u8 << j)) != 0 && !model.target_elem_blockers[j].is_empty()
        }) {
            1
        } else {
            0
        };
    }
}

/// Exact zero-alloc O(|p|+|s|) probability that `min(n_p Prefix draws)` is strictly lower than
/// `min(n_s Suffix draws)` (with proportional tie split) given sorted `(level, prob)` PMFs!
fn prob_min_prefix_beats_suffix(pmf_p: &[(u8, f64)], n_p: u8, pmf_s: &[(u8, f64)], n_s: u8) -> f64 {
    if n_p == 0 {
        return 0.0;
    }
    if n_s == 0 {
        return 1.0;
    }
    if pmf_p.is_empty() || pmf_s.is_empty() {
        return (n_p as f64) / ((n_p + n_s) as f64);
    }

    let tie_share = (n_p as f64) / ((n_p + n_s) as f64);
    let mut rem_p: f64 = pmf_p.iter().map(|&(_, p)| p).sum();
    let mut rem_s: f64 = pmf_s.iter().map(|&(_, p)| p).sum();
    let mut ip = 0usize;
    let mut is = 0usize;
    let mut p_win = 0.0f64;

    while ip < pmf_p.len() || is < pmf_s.len() {
        let lp = pmf_p.get(ip).map_or(u8::MAX, |&(l, _)| l);
        let ls = pmf_s.get(is).map_or(u8::MAX, |&(l, _)| l);
        let x = lp.min(ls);

        let sp_ge = rem_p.clamp(0.0, 1.0).powi(n_p as i32);
        let ss_ge = rem_s.clamp(0.0, 1.0).powi(n_s as i32);

        if lp == x {
            rem_p -= pmf_p[ip].1;
            ip += 1;
        }
        if ls == x {
            rem_s -= pmf_s[is].1;
            is += 1;
        }

        let sp_gt = rem_p.clamp(0.0, 1.0).powi(n_p as i32);
        let ss_gt = rem_s.clamp(0.0, 1.0).powi(n_s as i32);
        let dp_min_eq_x = (sp_ge - sp_gt).max(0.0);
        let ds_min_eq_x = (ss_ge - ss_gt).max(0.0);

        p_win += dp_min_eq_x * (ss_gt + tie_share * ds_min_eq_x);
    }
    p_win.clamp(0.0, 1.0)
}

/// Exact conditional probability that Prefix's minimum beats Suffix's minimum GIVEN that
/// at least one high junk mod beats `target_lvl` (`< target_lvl`, or 50% tie at `== target_lvl`).
fn prob_prefix_beats_suffix_given_below(
    pmf_p: &[(u8, f64)],
    n_p: u8,
    pmf_s: &[(u8, f64)],
    n_s: u8,
    target_lvl: u8,
) -> Option<f64> {
    if n_p == 0 {
        return Some(0.0);
    }
    if n_s == 0 {
        return Some(1.0);
    }
    if pmf_p.is_empty() || pmf_s.is_empty() {
        return None;
    }

    let tie_share = (n_p as f64) / ((n_p + n_s) as f64);
    let mut rem_p: f64 = pmf_p.iter().map(|&(_, p)| p).sum();
    let mut rem_s: f64 = pmf_s.iter().map(|&(_, p)| p).sum();
    let mut ip = 0usize;
    let mut is = 0usize;
    let mut win_p = 0.0f64;
    let mut win_s = 0.0f64;

    while ip < pmf_p.len() || is < pmf_s.len() {
        let lp = pmf_p.get(ip).map_or(u8::MAX, |&(l, _)| l);
        let ls = pmf_s.get(is).map_or(u8::MAX, |&(l, _)| l);
        let x = lp.min(ls);
        if x > target_lvl {
            break;
        }

        let sp_ge = rem_p.clamp(0.0, 1.0).powi(n_p as i32);
        let ss_ge = rem_s.clamp(0.0, 1.0).powi(n_s as i32);

        if lp == x {
            rem_p -= pmf_p[ip].1;
            ip += 1;
        }
        if ls == x {
            rem_s -= pmf_s[is].1;
            is += 1;
        }

        let sp_gt = rem_p.clamp(0.0, 1.0).powi(n_p as i32);
        let ss_gt = rem_s.clamp(0.0, 1.0).powi(n_s as i32);
        let dp_eq = (sp_ge - sp_gt).max(0.0);
        let ds_eq = (ss_ge - ss_gt).max(0.0);

        let w_lvl = if x < target_lvl { 1.0 } else { 0.5 };
        win_p += w_lvl * dp_eq * (ss_gt + tie_share * ds_eq);
        win_s += w_lvl * ds_eq * (sp_gt + (1.0 - tie_share) * dp_eq);
    }

    let tot = win_p + win_s;
    if tot > 1e-12 {
        Some((win_p / tot).clamp(0.0, 1.0))
    } else {
        None
    }
}

/// Exact Markovian Whittling survivorship probability for `n_eff` high-junk mods against
/// `target_lvl`: matches the exact expected hitting time `1 + n_eff * p1 / (1 - p1)` of the
/// repeated-Whittle pure-birth process (where surviving `>= target_lvl` junk mods persist across
/// Whittles instead of being re-drawn i.i.d.). Reduces identically to `p1` at `n_eff == 1.0`
/// and increases strictly with `n_eff`.
fn prob_min_junk_below_target(pmf: &[(u8, f64)], n_eff: f64, target_lvl: u8) -> f64 {
    if n_eff <= 0.0 || pmf.is_empty() {
        return 0.0;
    }
    let p_ge: f64 = pmf
        .iter()
        .filter(|&&(l, _)| l >= target_lvl)
        .map(|&(_, p)| p)
        .sum::<f64>()
        .clamp(0.0, 1.0);
    let p_gt: f64 = pmf
        .iter()
        .filter(|&&(l, _)| l > target_lvl)
        .map(|&(_, p)| p)
        .sum::<f64>()
        .clamp(0.0, 1.0);
    let p1 = ((1.0 - p_ge) + 0.5 * (p_ge - p_gt)).clamp(0.0, 1.0);
    let q1 = (1.0 - p1).clamp(0.0, 1.0);
    let num = n_eff * p1;
    let denom = num + q1;
    if denom > 0.0 {
        (num / denom).clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Computes Whittling removal distribution `(post_removal_state, removed_slot, prob)` into `out`.
fn whittle_removal_abstract_into(
    state: CraftAbstractState,
    model: &BasePoolModel,
    erasure_side: Option<AffixSlot>,
    out: &mut Vec<(CraftAbstractState, AffixSlot, f64)>,
) {
    out.clear();
    let k = model.target_slots.len();
    if state.has_unrevealed_desecrated() {
        return;
    }
    let allow_p = erasure_side.is_none() || erasure_side == Some(AffixSlot::Prefix);
    let allow_s = erasure_side.is_none() || erasure_side == Some(AffixSlot::Suffix);

    let rev_p_lo = u8::from(state.desec_state == CraftAbstractState::desec_rev_junk_p_low(k));
    let rev_s_lo = u8::from(state.desec_state == CraftAbstractState::desec_rev_junk_s_low(k));
    let low_p_cnt = if allow_p {
        state.junk_p_low + rev_p_lo
    } else {
        0
    };
    let low_s_cnt = if allow_s {
        state.junk_s_low + rev_s_lo
    } else {
        0
    };

    // Lowest active non-fractured target iLvl among allowed sides!
    let mut min_active_target_lvl = u8::MAX;
    let mut lowest_targets = [0usize; MAX_TARGETS];
    let mut lowest_len = 0usize;
    for i in 0..k {
        if (state.target_mask & (1u8 << i)) != 0 && !state.is_target_fractured(i) {
            let slot = model.target_slots[i];
            if (slot == AffixSlot::Prefix && allow_p) || (slot == AffixSlot::Suffix && allow_s) {
                let lvl = model.cutoffs.target_min_ilvl[i];
                if lvl < min_active_target_lvl {
                    min_active_target_lvl = lvl;
                    lowest_targets[0] = i;
                    lowest_len = 1;
                } else if lvl == min_active_target_lvl {
                    lowest_targets[lowest_len] = i;
                    lowest_len += 1;
                }
            }
        }
    }

    // 1. Any `low` junk mod exists (`ilvl < global l_min <= ALL targets` -> 100% safe for targets!).
    if low_p_cnt + low_s_cnt > 0 {
        let pmf_p = model
            .get_side_stats(AffixSlot::Prefix, false, FloorBucket::None, state.elem_lock)
            .map(|s| s.low_level_pmf.as_slice())
            .unwrap_or(&[]);
        let pmf_s = model
            .get_side_stats(AffixSlot::Suffix, false, FloorBucket::None, state.elem_lock)
            .map(|s| s.low_level_pmf.as_slice())
            .unwrap_or(&[]);

        let p_remove_p = if low_s_cnt == 0 {
            1.0
        } else if low_p_cnt == 0 {
            0.0
        } else {
            prob_min_prefix_beats_suffix(pmf_p, low_p_cnt, pmf_s, low_s_cnt)
        };
        let p_remove_s = (1.0 - p_remove_p).clamp(0.0, 1.0);

        if low_p_cnt > 0 && p_remove_p > 1e-9 {
            if state.junk_p_low > 0 {
                let share = p_remove_p * (state.junk_p_low as f64) / (low_p_cnt as f64);
                let mut ns = state;
                ns.junk_p_low -= 1;
                clear_wrong_elem_if_no_junk(&mut ns, model);
                push_junk_removal_with_unblock(
                    out,
                    ns,
                    AffixSlot::Prefix,
                    true,
                    state.junk_p_low,
                    share,
                    model,
                );
            }
            if rev_p_lo > 0 {
                let share = p_remove_p / (low_p_cnt as f64);
                let mut ns = state;
                ns.desec_state = 0;
                clear_wrong_elem_if_no_junk(&mut ns, model);
                push_junk_removal_with_unblock(
                    out,
                    ns,
                    AffixSlot::Prefix,
                    true,
                    state.junk_p_low.saturating_add(1),
                    share,
                    model,
                );
            }
        }
        if low_s_cnt > 0 && p_remove_s > 1e-9 {
            if state.junk_s_low > 0 {
                let share = p_remove_s * (state.junk_s_low as f64) / (low_s_cnt as f64);
                let mut ns = state;
                ns.junk_s_low -= 1;
                clear_wrong_elem_if_no_junk(&mut ns, model);
                push_junk_removal_with_unblock(
                    out,
                    ns,
                    AffixSlot::Suffix,
                    true,
                    state.junk_s_low,
                    share,
                    model,
                );
            }
            if rev_s_lo > 0 {
                let share = p_remove_s / (low_s_cnt as f64);
                let mut ns = state;
                ns.desec_state = 0;
                clear_wrong_elem_if_no_junk(&mut ns, model);
                push_junk_removal_with_unblock(
                    out,
                    ns,
                    AffixSlot::Suffix,
                    true,
                    state.junk_s_low.saturating_add(1),
                    share,
                    model,
                );
            }
        }
        return;
    }

    // 2. No `low` junk mods — only `high` junk mods (`>= l_min`) and/or non-fractured targets exist.
    let rev_p_hi = u8::from(state.desec_state == CraftAbstractState::desec_rev_junk_p_high(k));
    let rev_s_hi = u8::from(state.desec_state == CraftAbstractState::desec_rev_junk_s_high(k));
    let hi_p_cnt = if allow_p {
        state.junk_p_high + rev_p_hi
    } else {
        0
    };
    let hi_s_cnt = if allow_s {
        state.junk_s_high + rev_s_hi
    } else {
        0
    };

    let stats_p =
        model.get_side_stats(AffixSlot::Prefix, false, FloorBucket::None, state.elem_lock);
    let stats_s =
        model.get_side_stats(AffixSlot::Suffix, false, FloorBucket::None, state.elem_lock);
    let pmf_hi_p = stats_p.map(|s| s.high_level_pmf.as_slice()).unwrap_or(&[]);
    let pmf_hi_s = stats_s.map(|s| s.high_level_pmf.as_slice()).unwrap_or(&[]);

    if lowest_len == 0 && hi_p_cnt + hi_s_cnt == 0 {
        return;
    }
    if hi_p_cnt + hi_s_cnt == 0 {
        let share = 1.0 / (lowest_len as f64);
        for &ti in &lowest_targets[..lowest_len] {
            let mut ns = state;
            ns.target_mask &= !(1u8 << ti);
            if ns.is_target_desecrated(ti) {
                ns.desec_state = 0;
            }
            recompute_elem_lock_after_target_removal(&mut ns, model);
            out.push((ns, model.target_slots[ti], share));
        }
        return;
    }

    // Exact Pigeonhole + Whittle survivorship check on `high` junk mods:
    let (p_junk, p_tgt, p_side_p) = if lowest_len == 0 {
        // No non-fractured target on allowed side(s): compare `pmf_hi_p` vs `pmf_hi_s` directly!
        let p_p = if hi_s_cnt == 0 {
            1.0
        } else if hi_p_cnt == 0 {
            0.0
        } else {
            prob_min_prefix_beats_suffix(pmf_hi_p, hi_p_cnt, pmf_hi_s, hi_s_cnt)
        };
        (1.0, 0.0, p_p)
    } else {
        let ge_groups_p = stats_p
            .map(|s| {
                s.high_junk_group_max_lvls
                    .iter()
                    .filter(|&&ml| ml >= min_active_target_lvl)
                    .count()
            })
            .unwrap_or(0);
        let ge_groups_s = stats_s
            .map(|s| {
                s.high_junk_group_max_lvls
                    .iter()
                    .filter(|&&ml| ml >= min_active_target_lvl)
                    .count()
            })
            .unwrap_or(0);

        let p_hi_p_beats_tgt = if hi_p_cnt == 0 {
            0.0
        } else if (hi_p_cnt as usize) > ge_groups_p {
            1.0
        } else {
            prob_min_junk_below_target(pmf_hi_p, hi_p_cnt as f64, min_active_target_lvl)
        };
        let p_hi_s_beats_tgt = if hi_s_cnt == 0 {
            0.0
        } else if (hi_s_cnt as usize) > ge_groups_s {
            1.0
        } else {
            prob_min_junk_below_target(pmf_hi_s, hi_s_cnt as f64, min_active_target_lvl)
        };
        let pj = (1.0 - (1.0 - p_hi_p_beats_tgt) * (1.0 - p_hi_s_beats_tgt)).clamp(0.0, 1.0);
        let pt = (1.0 - pj).clamp(0.0, 1.0);

        // Condition Prefix-vs-Suffix split strictly on beating `min_active_target_lvl`!
        let p_p = if hi_s_cnt == 0 || p_hi_s_beats_tgt <= 1e-12 {
            1.0
        } else if hi_p_cnt == 0 || p_hi_p_beats_tgt <= 1e-12 {
            0.0
        } else if (hi_p_cnt as usize) <= ge_groups_p && (hi_s_cnt as usize) <= ge_groups_s {
            prob_prefix_beats_suffix_given_below(
                pmf_hi_p,
                hi_p_cnt,
                pmf_hi_s,
                hi_s_cnt,
                min_active_target_lvl,
            )
            .unwrap_or_else(|| {
                (p_hi_p_beats_tgt / (p_hi_p_beats_tgt + p_hi_s_beats_tgt)).clamp(0.0, 1.0)
            })
        } else {
            // Pigeonhole forced one or both sides below target: weight exact solo vs joint wins.
            let p_only_p = p_hi_p_beats_tgt * (1.0 - p_hi_s_beats_tgt);
            let p_both = p_hi_p_beats_tgt * p_hi_s_beats_tgt;
            let p_p_given_both = prob_prefix_beats_suffix_given_below(
                pmf_hi_p,
                hi_p_cnt,
                pmf_hi_s,
                hi_s_cnt,
                min_active_target_lvl,
            )
            .unwrap_or_else(|| {
                prob_min_prefix_beats_suffix(pmf_hi_p, hi_p_cnt, pmf_hi_s, hi_s_cnt)
            });
            ((p_only_p + p_both * p_p_given_both) / pj.max(1e-12)).clamp(0.0, 1.0)
        };
        (pj, pt, p_p)
    };

    if p_junk > 1e-9 {
        let p_side_s = (1.0 - p_side_p).clamp(0.0, 1.0);

        if hi_p_cnt > 0 && p_side_p > 1e-9 {
            if state.junk_p_high > 0 {
                let mut ns = state;
                ns.junk_p_high -= 1;
                clear_wrong_elem_if_no_junk(&mut ns, model);
                push_junk_removal_with_unblock(
                    out,
                    ns,
                    AffixSlot::Prefix,
                    false,
                    state.junk_p_high,
                    p_junk * p_side_p * (state.junk_p_high as f64) / (hi_p_cnt as f64),
                    model,
                );
            }
            if rev_p_hi > 0 {
                let mut ns = state;
                ns.desec_state = 0;
                clear_wrong_elem_if_no_junk(&mut ns, model);
                push_junk_removal_with_unblock(
                    out,
                    ns,
                    AffixSlot::Prefix,
                    false,
                    state.junk_p_high.saturating_add(1),
                    p_junk * p_side_p / (hi_p_cnt as f64),
                    model,
                );
            }
        }
        if hi_s_cnt > 0 && p_side_s > 1e-9 {
            if state.junk_s_high > 0 {
                let mut ns = state;
                ns.junk_s_high -= 1;
                clear_wrong_elem_if_no_junk(&mut ns, model);
                push_junk_removal_with_unblock(
                    out,
                    ns,
                    AffixSlot::Suffix,
                    false,
                    state.junk_s_high,
                    p_junk * p_side_s * (state.junk_s_high as f64) / (hi_s_cnt as f64),
                    model,
                );
            }
            if rev_s_hi > 0 {
                let mut ns = state;
                ns.desec_state = 0;
                clear_wrong_elem_if_no_junk(&mut ns, model);
                push_junk_removal_with_unblock(
                    out,
                    ns,
                    AffixSlot::Suffix,
                    false,
                    state.junk_s_high.saturating_add(1),
                    p_junk * p_side_s / (hi_s_cnt as f64),
                    model,
                );
            }
        }
    }
    if p_tgt > 1e-9 {
        let share = p_tgt / (lowest_len as f64);
        for &ti in &lowest_targets[..lowest_len] {
            let mut ns = state;
            ns.target_mask &= !(1u8 << ti);
            if ns.is_target_desecrated(ti) {
                ns.desec_state = 0;
            }
            recompute_elem_lock_after_target_removal(&mut ns, model);
            out.push((ns, model.target_slots[ti], share));
        }
    }
}

/// Reusable zero-alloc scratch buffers threaded through `build_mdp_graph`.
pub(super) struct GraphBuildScratch {
    pub(super) trans: Vec<(CraftAbstractState, f64)>,
    rem_none: Vec<(CraftAbstractState, AffixSlot, f64)>,
    pub(super) rem_none_valid: bool,
    rem_tmp: Vec<(CraftAbstractState, AffixSlot, f64)>,
    unveil_cache: HashMap<UnveilCacheKey, CachedUnveilDist>,
}

impl GraphBuildScratch {
    pub(super) fn new() -> Self {
        Self {
            trans: Vec::with_capacity(64),
            rem_none: Vec::with_capacity(16),
            rem_none_valid: false,
            rem_tmp: Vec::with_capacity(16),
            unveil_cache: HashMap::with_capacity(256),
        }
    }
}

/// Convenience wrapper for standalone calls (`concrete_step0_transitions` fallback & tests).
pub(super) fn abstract_transitions(
    state: CraftAbstractState,
    action: &CraftPlanAction,
    model: &BasePoolModel,
    rules_cfg: RulesConfig,
    unveil_cache: Option<&mut HashMap<UnveilCacheKey, CachedUnveilDist>>,
) -> Vec<(CraftAbstractState, f64)> {
    let mut scratch = GraphBuildScratch::new();
    if let Some(uc) = unveil_cache {
        std::mem::swap(&mut scratch.unveil_cache, uc);
        abstract_transitions_into(state, action, model, rules_cfg, &mut scratch);
        std::mem::swap(&mut scratch.unveil_cache, uc);
    } else {
        abstract_transitions_into(state, action, model, rules_cfg, &mut scratch);
    }
    scratch.trans
}

/// Evaluates all transitions for `(state, action)` into `scratch.trans` (ZERO per-call Vec allocs
/// on Chaos/Whittle/Exalt/Annul/Essence/Desecrate hot paths!).
pub(super) fn abstract_transitions_into(
    state: CraftAbstractState,
    action: &CraftPlanAction,
    model: &BasePoolModel,
    rules_cfg: RulesConfig,
    scratch: &mut GraphBuildScratch,
) {
    scratch.trans.clear();
    // Flasks & Charms can NEVER be Rare or use Rare/Essence/Bone/Fracture orbs in PoE 2 1.0.
    if model.is_flask_or_charm
        && !matches!(
            action,
            CraftPlanAction::Transmute
                | CraftPlanAction::GreaterTransmute
                | CraftPlanAction::PerfectTransmute
                | CraftPlanAction::Augment
                | CraftPlanAction::GreaterAugment
                | CraftPlanAction::PerfectAugment
                | CraftPlanAction::Annul
                | CraftPlanAction::AnnulSinistral
                | CraftPlanAction::AnnulDextral
                | CraftPlanAction::RestartFreshBase
        )
    {
        return;
    }
    let k = model.target_slots.len();
    let p_cnt = state.prefix_count(&model.target_slots);
    let s_cnt = state.suffix_count(&model.target_slots);
    let (cap_p, cap_s) = if state.rarity == 1 {
        (model.magic_max_prefixes, model.magic_max_suffixes)
    } else {
        (model.max_prefixes, model.max_suffixes)
    };
    let open_p = cap_p.saturating_sub(p_cnt);
    let open_s = cap_s.saturating_sub(s_cnt);

    match action {
        CraftPlanAction::RestartFreshBase => {
            let fresh = CraftAbstractState::fresh_normal(model.base_elem_lock);
            if state != fresh {
                scratch.trans.push((fresh, 1.0));
            }
        }

        CraftPlanAction::Transmute
        | CraftPlanAction::GreaterTransmute
        | CraftPlanAction::PerfectTransmute => {
            if state.rarity != 0 {
                return;
            }
            let allow_p = model.magic_max_prefixes > 0;
            let allow_s = model.magic_max_suffixes > 0;
            if !allow_p && !allow_s {
                return;
            }
            let floor = match action {
                CraftPlanAction::GreaterTransmute => FloorBucket::F44,
                CraftPlanAction::PerfectTransmute => FloorBucket::F70,
                _ => FloorBucket::None,
            };
            roll_one_mod_into(
                state,
                model,
                allow_p,
                allow_s,
                floor,
                1,
                1.0,
                &mut scratch.trans,
            );
        }

        CraftPlanAction::Augment
        | CraftPlanAction::GreaterAugment
        | CraftPlanAction::PerfectAugment => {
            if state.rarity != 1 || (open_p == 0 && open_s == 0) {
                return;
            }
            let floor = match action {
                CraftPlanAction::GreaterAugment => FloorBucket::F44,
                CraftPlanAction::PerfectAugment => FloorBucket::F70,
                _ => FloorBucket::None,
            };
            roll_one_mod_into(
                state,
                model,
                open_p > 0,
                open_s > 0,
                floor,
                1,
                1.0,
                &mut scratch.trans,
            );
        }

        CraftPlanAction::Regal | CraftPlanAction::GreaterRegal | CraftPlanAction::PerfectRegal => {
            if state.rarity != 1 {
                return;
            }
            let floor = match action {
                CraftPlanAction::GreaterRegal => FloorBucket::F35,
                CraftPlanAction::PerfectRegal => FloorBucket::F50,
                _ => FloorBucket::None,
            };
            let rare_open_p = model.max_prefixes.saturating_sub(p_cnt);
            let rare_open_s = model.max_suffixes.saturating_sub(s_cnt);
            if rare_open_p == 0 && rare_open_s == 0 {
                return;
            }
            roll_one_mod_into(
                state,
                model,
                rare_open_p > 0,
                rare_open_s > 0,
                floor,
                2,
                1.0,
                &mut scratch.trans,
            );
        }

        CraftPlanAction::Alchemy => {
            if state.rarity != 0 {
                return;
            }
            let splits = alchemy_affix_splits(model.max_prefixes, model.max_suffixes);
            if splits.is_empty() {
                return;
            }
            let p_split = 1.0 / (splits.len() as f64);
            let mut dist: HashMap<CraftAbstractState, f64> = HashMap::new();
            for (np, ns_cnt) in splits {
                let mut cur: Vec<(CraftAbstractState, f64)> =
                    vec![(CraftAbstractState { rarity: 2, ..state }, p_split)];
                for _ in 0..np {
                    let mut next_map: HashMap<CraftAbstractState, f64> = HashMap::new();
                    for (st, p) in cur {
                        for (st2, p2) in roll_one_mod_transitions(
                            st,
                            model,
                            &[AffixSlot::Prefix],
                            FloorBucket::None,
                            2,
                        ) {
                            *next_map.entry(st2).or_insert(0.0) += p * p2;
                        }
                    }
                    cur = next_map.into_iter().collect();
                }
                for _ in 0..ns_cnt {
                    let mut next_map: HashMap<CraftAbstractState, f64> = HashMap::new();
                    for (st, p) in cur {
                        for (st2, p2) in roll_one_mod_transitions(
                            st,
                            model,
                            &[AffixSlot::Suffix],
                            FloorBucket::None,
                            2,
                        ) {
                            *next_map.entry(st2).or_insert(0.0) += p * p2;
                        }
                    }
                    cur = next_map.into_iter().collect();
                }
                for (st, p) in cur {
                    *dist.entry(st).or_insert(0.0) += p;
                }
            }
            scratch.trans.extend(dist);
            dedup_and_normalize_in_place(&mut scratch.trans);
        }

        CraftPlanAction::Exalt
        | CraftPlanAction::GreaterExalt
        | CraftPlanAction::PerfectExalt
        | CraftPlanAction::ExaltSinistral
        | CraftPlanAction::ExaltDextral
        | CraftPlanAction::ExaltGreaterSinistral
        | CraftPlanAction::ExaltGreaterDextral
        | CraftPlanAction::ExaltPerfectSinistral
        | CraftPlanAction::ExaltPerfectDextral => {
            if state.rarity != 2 {
                return;
            }
            let (side, floor) = match action {
                CraftPlanAction::Exalt => (None, FloorBucket::None),
                CraftPlanAction::GreaterExalt => (None, FloorBucket::F35),
                CraftPlanAction::PerfectExalt => (None, FloorBucket::F50),
                CraftPlanAction::ExaltSinistral => (Some(AffixSlot::Prefix), FloorBucket::None),
                CraftPlanAction::ExaltDextral => (Some(AffixSlot::Suffix), FloorBucket::None),
                CraftPlanAction::ExaltGreaterSinistral => {
                    (Some(AffixSlot::Prefix), FloorBucket::F35)
                }
                CraftPlanAction::ExaltGreaterDextral => (Some(AffixSlot::Suffix), FloorBucket::F35),
                CraftPlanAction::ExaltPerfectSinistral => {
                    (Some(AffixSlot::Prefix), FloorBucket::F50)
                }
                CraftPlanAction::ExaltPerfectDextral => (Some(AffixSlot::Suffix), FloorBucket::F50),
                _ => (None, FloorBucket::None),
            };
            let (allow_p, allow_s) = match side {
                Some(AffixSlot::Prefix) => (open_p > 0, false),
                Some(AffixSlot::Suffix) => (false, open_s > 0),
                _ => (open_p > 0, open_s > 0),
            };
            if !allow_p && !allow_s {
                return;
            }
            roll_one_mod_into(
                state,
                model,
                allow_p,
                allow_s,
                floor,
                2,
                1.0,
                &mut scratch.trans,
            );
        }

        CraftPlanAction::LegacyHomogenisingExalt => {
            if !rules_cfg.allow_legacy_standard_omens || state.rarity != 2 {
                return;
            }
            if open_p == 0 && open_s == 0 {
                return;
            }
            roll_one_mod_into(
                state,
                model,
                open_p > 0,
                open_s > 0,
                FloorBucket::None,
                2,
                1.0,
                &mut scratch.trans,
            );
        }

        CraftPlanAction::Chaos
        | CraftPlanAction::GreaterChaos
        | CraftPlanAction::PerfectChaos
        | CraftPlanAction::WhittleChaos
        | CraftPlanAction::WhittleSinistralErasure
        | CraftPlanAction::WhittleDextralErasure => {
            if state.rarity != 2 {
                return;
            }
            let (is_whittle, erasure, floor) = match action {
                CraftPlanAction::Chaos => (false, None, FloorBucket::None),
                CraftPlanAction::GreaterChaos => (false, None, FloorBucket::F35),
                CraftPlanAction::PerfectChaos => (false, None, FloorBucket::F50),
                CraftPlanAction::WhittleChaos => (true, None, FloorBucket::None),
                CraftPlanAction::WhittleSinistralErasure => {
                    (true, Some(AffixSlot::Prefix), FloorBucket::None)
                }
                CraftPlanAction::WhittleDextralErasure => {
                    (true, Some(AffixSlot::Suffix), FloorBucket::None)
                }
                _ => (false, None, FloorBucket::None),
            };
            let rem_slice: &[(CraftAbstractState, AffixSlot, f64)] = if is_whittle {
                whittle_removal_abstract_into(state, model, erasure, &mut scratch.rem_tmp);
                &scratch.rem_tmp
            } else if erasure.is_none() {
                if !scratch.rem_none_valid {
                    remove_uniform_non_fractured_into(state, model, None, &mut scratch.rem_none);
                    scratch.rem_none_valid = true;
                }
                &scratch.rem_none
            } else {
                remove_uniform_non_fractured_into(state, model, erasure, &mut scratch.rem_tmp);
                &scratch.rem_tmp
            };
            if rem_slice.is_empty() {
                return;
            }
            for &(post_rem, _rem_slot, p_rem) in rem_slice {
                let np = post_rem.prefix_count(&model.target_slots);
                let ns = post_rem.suffix_count(&model.target_slots);
                let allow_p = np < model.max_prefixes;
                let allow_s = ns < model.max_suffixes;
                if !allow_p && !allow_s {
                    continue;
                }
                roll_one_mod_into(
                    post_rem,
                    model,
                    allow_p,
                    allow_s,
                    floor,
                    2,
                    p_rem,
                    &mut scratch.trans,
                );
            }
            dedup_and_normalize_in_place(&mut scratch.trans);
        }

        CraftPlanAction::Annul
        | CraftPlanAction::AnnulSinistral
        | CraftPlanAction::AnnulDextral => {
            if state.rarity == 0 {
                return;
            }
            let side = match action {
                CraftPlanAction::AnnulSinistral => Some(AffixSlot::Prefix),
                CraftPlanAction::AnnulDextral => Some(AffixSlot::Suffix),
                _ => None,
            };
            let rem_slice: &[(CraftAbstractState, AffixSlot, f64)] = if side.is_none() {
                if !scratch.rem_none_valid {
                    remove_uniform_non_fractured_into(state, model, None, &mut scratch.rem_none);
                    scratch.rem_none_valid = true;
                }
                &scratch.rem_none
            } else {
                remove_uniform_non_fractured_into(state, model, side, &mut scratch.rem_tmp);
                &scratch.rem_tmp
            };
            for &(s, _, p) in rem_slice {
                scratch.trans.push((s, p));
            }
            dedup_and_normalize_in_place(&mut scratch.trans);
        }

        CraftPlanAction::AnnulLight => {
            if state.rarity == 0 || !state.has_desecrated() || state.is_desec_fractured_junk(k) {
                return;
            }
            // Cannot remove a fractured desecrated target mod.
            if state.desec_state >= 3 && state.desec_state < 3 + (k as u8) {
                let ti = (state.desec_state - 3) as usize;
                if state.is_target_fractured(ti) {
                    return;
                }
                let mut ns = state;
                ns.desec_state = 0;
                ns.target_mask &= !(1u8 << ti);
                recompute_elem_lock_after_target_removal(&mut ns, model);
                scratch.trans.push((ns, 1.0));
                return;
            }
            let rev_p_lo = CraftAbstractState::desec_rev_junk_p_low(k);
            let rev_p_hi = CraftAbstractState::desec_rev_junk_p_high(k);
            let rev_s_lo = CraftAbstractState::desec_rev_junk_s_low(k);
            let rev_s_hi = CraftAbstractState::desec_rev_junk_s_high(k);
            if state.desec_state == rev_p_lo
                || state.desec_state == rev_p_hi
                || state.desec_state == rev_s_lo
                || state.desec_state == rev_s_hi
            {
                let (slot, is_low, prev_cnt) = if state.desec_state == rev_p_lo {
                    (AffixSlot::Prefix, true, state.junk_p_low.saturating_add(1))
                } else if state.desec_state == rev_p_hi {
                    (
                        AffixSlot::Prefix,
                        false,
                        state.junk_p_high.saturating_add(1),
                    )
                } else if state.desec_state == rev_s_lo {
                    (AffixSlot::Suffix, true, state.junk_s_low.saturating_add(1))
                } else {
                    (
                        AffixSlot::Suffix,
                        false,
                        state.junk_s_high.saturating_add(1),
                    )
                };
                let mut ns = state;
                ns.desec_state = 0;
                clear_wrong_elem_if_no_junk(&mut ns, model);
                scratch.rem_tmp.clear();
                push_junk_removal_with_unblock(
                    &mut scratch.rem_tmp,
                    ns,
                    slot,
                    is_low,
                    prev_cnt,
                    1.0,
                    model,
                );
                for &(s, _, p) in &scratch.rem_tmp {
                    scratch.trans.push((s, p));
                }
                dedup_and_normalize_in_place(&mut scratch.trans);
                return;
            }
            let mut ns = state;
            ns.desec_state = 0;
            scratch.trans.push((ns, 1.0));
        }

        CraftPlanAction::EssenceMagic {
            essence_id,
            target_idx,
        } => {
            if state.rarity != 1
                || *target_idx >= k
                || (state.target_mask & (1u8 << target_idx)) != 0
                || (state.blocked_target_mask & (1u8 << target_idx)) != 0
            {
                return;
            }
            let Some(ess) = model.essences.iter().find(|e| {
                e.essence_id == *essence_id && e.target_idx == *target_idx && e.tier.is_magic_only()
            }) else {
                return;
            };
            let rare_open = if ess.target_slot == AffixSlot::Prefix {
                model.max_prefixes.saturating_sub(p_cnt)
            } else {
                model.max_suffixes.saturating_sub(s_cnt)
            };
            if rare_open == 0 {
                return;
            }
            let mut hit_s = state;
            hit_s.rarity = 2;
            hit_s.target_mask |= 1u8 << target_idx;
            if !model.target_elem_blockers[*target_idx].is_empty() && hit_s.elem_lock == 0 {
                hit_s.elem_lock = 1;
            }
            scratch.trans.push((hit_s, ess.hit_prob));
            if ess.hit_prob < 1.0 - 1e-9 {
                let mut miss_s = state;
                miss_s.rarity = 2;
                let is_low = ess.added_mod_ilvl < model.cutoffs.l_min;
                match (ess.target_slot, is_low) {
                    (AffixSlot::Prefix, true) => miss_s.junk_p_low += 1,
                    (AffixSlot::Prefix, false) => miss_s.junk_p_high += 1,
                    (AffixSlot::Suffix, true) => miss_s.junk_s_low += 1,
                    (AffixSlot::Suffix, false) => miss_s.junk_s_high += 1,
                    _ => {}
                }
                scratch.trans.push((miss_s, 1.0 - ess.hit_prob));
            }
            dedup_and_normalize_in_place(&mut scratch.trans);
        }

        CraftPlanAction::PerfectEssence {
            essence_id,
            target_idx,
            crystallisation,
        } => {
            if state.rarity != 2
                || *target_idx >= k
                || (state.target_mask & (1u8 << target_idx)) != 0
                || (state.blocked_target_mask & (1u8 << target_idx)) != 0
            {
                return;
            }
            let Some(ess) = model.essences.iter().find(|e| {
                e.essence_id == *essence_id && e.target_idx == *target_idx && e.tier.is_rare_only()
            }) else {
                return;
            };
            let target_side_open = if ess.target_slot == AffixSlot::Prefix {
                open_p > 0
            } else {
                open_s > 0
            };
            if let Some(c_side) = crystallisation
                && *c_side != ess.target_slot
                && !target_side_open
            {
                return;
            }
            let rem_side =
                crystallisation.or_else(|| (!target_side_open).then_some(ess.target_slot));
            let rem_slice: &[(CraftAbstractState, AffixSlot, f64)] = if rem_side.is_none() {
                if !scratch.rem_none_valid {
                    remove_uniform_non_fractured_into(state, model, None, &mut scratch.rem_none);
                    scratch.rem_none_valid = true;
                }
                &scratch.rem_none
            } else {
                remove_uniform_non_fractured_into(state, model, rem_side, &mut scratch.rem_tmp);
                &scratch.rem_tmp
            };
            if rem_slice.is_empty() {
                return;
            }
            for &(post_rem, _, p_rem) in rem_slice {
                let mut hit_s = post_rem;
                hit_s.target_mask |= 1u8 << target_idx;
                if !model.target_elem_blockers[*target_idx].is_empty() && hit_s.elem_lock == 0 {
                    hit_s.elem_lock = 1;
                }
                scratch.trans.push((hit_s, p_rem * ess.hit_prob));
                if ess.hit_prob < 1.0 - 1e-9 {
                    let mut miss_s = post_rem;
                    let is_low = ess.added_mod_ilvl < model.cutoffs.l_min;
                    match (ess.target_slot, is_low) {
                        (AffixSlot::Prefix, true) => miss_s.junk_p_low += 1,
                        (AffixSlot::Prefix, false) => miss_s.junk_p_high += 1,
                        (AffixSlot::Suffix, true) => miss_s.junk_s_low += 1,
                        (AffixSlot::Suffix, false) => miss_s.junk_s_high += 1,
                        _ => {}
                    }
                    scratch.trans.push((miss_s, p_rem * (1.0 - ess.hit_prob)));
                }
            }
            dedup_and_normalize_in_place(&mut scratch.trans);
        }

        CraftPlanAction::DesecrateBone {
            bone_tier,
            necro,
            echoes,
        } => {
            if state.rarity != 2 || state.has_desecrated() {
                return;
            }
            if *bone_tier == AbyssalBoneTier::Gnawed && model.ilvl > 64 {
                return;
            }
            if CraftPlanAction::bone_noun_for_type(&model.item_type).is_none() {
                return;
            }
            let floor =
                FloorBucket::from_floor(orb_level_floor(CurrencyOrb::AbyssalBone(*bone_tier)));
            let is_full = open_p == 0 && open_s == 0;

            if is_full {
                if necro.is_none() {
                    if !scratch.rem_none_valid {
                        remove_uniform_non_fractured_into(
                            state,
                            model,
                            None,
                            &mut scratch.rem_none,
                        );
                        scratch.rem_none_valid = true;
                    }
                    let rem_len = scratch.rem_none.len();
                    if rem_len == 0 {
                        return;
                    }
                    for ri in 0..rem_len {
                        let (post_rem, rem_slot, p_rem) = scratch.rem_none[ri];
                        unveil_transitions_on_side_into(
                            post_rem,
                            model,
                            rem_slot,
                            floor,
                            *echoes,
                            p_rem,
                            Some(&mut scratch.unveil_cache),
                            &mut scratch.trans,
                        );
                    }
                } else {
                    remove_uniform_non_fractured_into(state, model, *necro, &mut scratch.rem_tmp);
                    let rem_len = scratch.rem_tmp.len();
                    if rem_len == 0 {
                        return;
                    }
                    for ri in 0..rem_len {
                        let (post_rem, rem_slot, p_rem) = scratch.rem_tmp[ri];
                        unveil_transitions_on_side_into(
                            post_rem,
                            model,
                            rem_slot,
                            floor,
                            *echoes,
                            p_rem,
                            Some(&mut scratch.unveil_cache),
                            &mut scratch.trans,
                        );
                    }
                }
            } else {
                let mut side_choices = [(AffixSlot::Unknown, 0.0f64); 2];
                let sc_len: usize;
                match necro {
                    Some(AffixSlot::Prefix) => {
                        if open_p == 0 {
                            return;
                        }
                        side_choices[0] = (AffixSlot::Prefix, 1.0);
                        sc_len = 1;
                    }
                    Some(AffixSlot::Suffix) => {
                        if open_s == 0 {
                            return;
                        }
                        side_choices[0] = (AffixSlot::Suffix, 1.0);
                        sc_len = 1;
                    }
                    _ => match (open_p > 0, open_s > 0) {
                        (true, true) => {
                            side_choices[0] = (AffixSlot::Prefix, 0.5);
                            side_choices[1] = (AffixSlot::Suffix, 0.5);
                            sc_len = 2;
                        }
                        (true, false) => {
                            side_choices[0] = (AffixSlot::Prefix, 1.0);
                            sc_len = 1;
                        }
                        (false, true) => {
                            side_choices[0] = (AffixSlot::Suffix, 1.0);
                            sc_len = 1;
                        }
                        (false, false) => return,
                    },
                }
                for &(side, p_side) in &side_choices[..sc_len] {
                    unveil_transitions_on_side_into(
                        state,
                        model,
                        side,
                        floor,
                        *echoes,
                        p_side,
                        Some(&mut scratch.unveil_cache),
                        &mut scratch.trans,
                    );
                }
            }
            dedup_and_normalize_in_place(&mut scratch.trans);
        }

        CraftPlanAction::DesecrateStageUnrevealed { bone_tier, necro } => {
            if state.rarity != 2 || state.has_desecrated() {
                return;
            }
            if *bone_tier == AbyssalBoneTier::Gnawed && model.ilvl > 64 {
                return;
            }
            if CraftPlanAction::bone_noun_for_type(&model.item_type).is_none() {
                return;
            }
            let is_full = open_p == 0 && open_s == 0;
            if is_full {
                let rem_slice: &[(CraftAbstractState, AffixSlot, f64)] = if necro.is_none() {
                    if !scratch.rem_none_valid {
                        remove_uniform_non_fractured_into(
                            state,
                            model,
                            None,
                            &mut scratch.rem_none,
                        );
                        scratch.rem_none_valid = true;
                    }
                    &scratch.rem_none
                } else {
                    remove_uniform_non_fractured_into(state, model, *necro, &mut scratch.rem_tmp);
                    &scratch.rem_tmp
                };
                if rem_slice.is_empty() {
                    return;
                }
                for &(mut ns, rem_slot, p) in rem_slice {
                    ns.desec_state = if rem_slot == AffixSlot::Suffix { 2 } else { 1 };
                    scratch.trans.push((ns, p));
                }
                dedup_and_normalize_in_place(&mut scratch.trans);
                return;
            }
            match necro {
                Some(AffixSlot::Prefix) if open_p > 0 => {
                    let mut ns = state;
                    ns.desec_state = 1;
                    scratch.trans.push((ns, 1.0));
                }
                Some(AffixSlot::Suffix) if open_s > 0 => {
                    let mut ns = state;
                    ns.desec_state = 2;
                    scratch.trans.push((ns, 1.0));
                }
                None => match (open_p > 0, open_s > 0) {
                    (true, true) => {
                        let mut ns_p = state;
                        ns_p.desec_state = 1;
                        let mut ns_s = state;
                        ns_s.desec_state = 2;
                        scratch.trans.push((ns_p, 0.5));
                        scratch.trans.push((ns_s, 0.5));
                    }
                    (true, false) => {
                        let mut ns = state;
                        ns.desec_state = 1;
                        scratch.trans.push((ns, 1.0));
                    }
                    (false, true) => {
                        let mut ns = state;
                        ns.desec_state = 2;
                        scratch.trans.push((ns, 1.0));
                    }
                    (false, false) => {}
                },
                _ => {}
            }
        }

        CraftPlanAction::DesecrateUnveil { bone_tier, echoes } => {
            if state.rarity != 2 || !state.has_unrevealed_desecrated() {
                return;
            }
            let side = if state.desec_state == 2 {
                AffixSlot::Suffix
            } else {
                AffixSlot::Prefix
            };
            let floor =
                FloorBucket::from_floor(orb_level_floor(CurrencyOrb::AbyssalBone(*bone_tier)));
            let mut stripped = state;
            stripped.desec_state = 0;
            unveil_transitions_on_side_into(
                stripped,
                model,
                side,
                floor,
                *echoes,
                1.0,
                Some(&mut scratch.unveil_cache),
                &mut scratch.trans,
            );
            dedup_and_normalize_in_place(&mut scratch.trans);
        }

        CraftPlanAction::FractureOrb => {
            if state.rarity != 2 || state.has_fractured() {
                return;
            }
            // Unrevealed Desecrated counts toward the 4-mod minimum yet CANNOT be fractured!
            let total_mods = state.total_mods(&model.target_slots);
            if total_mods < 4 {
                return;
            }
            let mut n_frac = 0.0f64;

            // Targets currently on item
            for i in 0..k {
                if (state.target_mask & (1u8 << i)) != 0 {
                    let mut ns = state;
                    ns.frac_slot = (i as u8) + 1;
                    scratch.trans.push((ns, 1.0));
                    n_frac += 1.0;
                }
            }
            // Junk Prefixes (low & high)
            if state.junk_p_low > 0 {
                let c = state.junk_p_low as f64;
                let mut ns = state;
                ns.junk_p_low -= 1;
                ns.frac_slot = CraftAbstractState::frac_junk_p(k);
                scratch.trans.push((ns, c));
                n_frac += c;
            }
            if state.junk_p_high > 0 {
                let c = state.junk_p_high as f64;
                let mut ns = state;
                ns.junk_p_high -= 1;
                ns.frac_slot = CraftAbstractState::frac_junk_p(k);
                scratch.trans.push((ns, c));
                n_frac += c;
            }
            // Junk Suffixes (low & high)
            if state.junk_s_low > 0 {
                let c = state.junk_s_low as f64;
                let mut ns = state;
                ns.junk_s_low -= 1;
                ns.frac_slot = CraftAbstractState::frac_junk_s(k);
                scratch.trans.push((ns, c));
                n_frac += c;
            }
            if state.junk_s_high > 0 {
                let c = state.junk_s_high as f64;
                let mut ns = state;
                ns.junk_s_high -= 1;
                ns.frac_slot = CraftAbstractState::frac_junk_s(k);
                scratch.trans.push((ns, c));
                n_frac += c;
            }
            // Revealed desecrated junk (unrevealed 1/2 are strictly EXCLUDED -> 1/3 trick!)
            // Keep `desec_state = desec_frac_junk(k)` so `has_desecrated()` stays `true` (blocking
            // a 2nd Abyssal Bone) without double-counting affix slots or allowing `AnnulLight`!
            if state.desec_state == CraftAbstractState::desec_rev_junk_p_low(k)
                || state.desec_state == CraftAbstractState::desec_rev_junk_p_high(k)
            {
                let mut ns = state;
                ns.desec_state = CraftAbstractState::desec_frac_junk(k);
                ns.frac_slot = CraftAbstractState::frac_junk_p(k);
                scratch.trans.push((ns, 1.0));
                n_frac += 1.0;
            } else if state.desec_state == CraftAbstractState::desec_rev_junk_s_low(k)
                || state.desec_state == CraftAbstractState::desec_rev_junk_s_high(k)
            {
                let mut ns = state;
                ns.desec_state = CraftAbstractState::desec_frac_junk(k);
                ns.frac_slot = CraftAbstractState::frac_junk_s(k);
                scratch.trans.push((ns, 1.0));
                n_frac += 1.0;
            }

            if n_frac <= 0.0 {
                scratch.trans.clear();
                return;
            }
            let inv = 1.0 / n_frac;
            for e in scratch.trans.iter_mut() {
                e.1 *= inv;
            }
            dedup_and_normalize_in_place(&mut scratch.trans);
        }
    }
}

/// **Concrete-Item Prefix Horizon (Step 0)**:
/// Evaluates step-0 transitions using the item's EXACT concrete mod iLvls, exact existing
/// mod groups, exact `whittling_target()` / `whittling_with_erasure_target()`, exact
/// `evaluate_fracturing_orb()`, and exact `effective_tags`, then projects each successor
/// cleanly into `CraftAbstractState`.
pub(super) fn concrete_step0_transitions(
    pool: &CraftPool,
    item: &CraftItemState,
    action: &CraftPlanAction,
    targets: &[CraftTargetSpec],
    model: &BasePoolModel,
    weights: &WeightTable,
    rules_cfg: RulesConfig,
) -> Vec<(CraftAbstractState, f64)> {
    let k = targets.len().min(MAX_TARGETS);
    let active_targets = &targets[..k];
    if model.is_flask_or_charm
        && !matches!(
            action,
            CraftPlanAction::Transmute
                | CraftPlanAction::GreaterTransmute
                | CraftPlanAction::PerfectTransmute
                | CraftPlanAction::Augment
                | CraftPlanAction::GreaterAugment
                | CraftPlanAction::PerfectAugment
                | CraftPlanAction::Annul
                | CraftPlanAction::AnnulSinistral
                | CraftPlanAction::AnnulDextral
                | CraftPlanAction::RestartFreshBase
        )
    {
        return Vec::new();
    }
    let base_abs = project_concrete_internal(
        item,
        active_targets,
        model.cutoffs,
        Some(&model.target_elem_blockers),
    );
    let ilvl = model.ilvl;
    let low_type = item.item_type.to_ascii_lowercase();
    let is_jewel = low_type == "jewel";
    let is_flask = low_type.contains("flask");
    let is_charm = low_type.contains("charm");
    let base_bucket = normalize_base_bucket(&item.item_type);
    let item_pools: &[ModPoolKind] = if is_jewel {
        &[ModPoolKind::Jewel]
    } else if is_flask {
        &[ModPoolKind::Flask]
    } else if is_charm {
        &[ModPoolKind::Charm]
    } else {
        &[ModPoolKind::Item]
    };

    // Helper: roll 1 concrete mod on `cur_item` across `allowed_slots` at `floor` (honoring exact
    // PoE 2 50/50 Prefix/Suffix side selection and optional legacy homogenising filter) and project.
    let roll_concrete_once = |cur_item: &CraftItemState,
                              allowed_slots: &[AffixSlot],
                              floor: Option<u8>,
                              next_rarity: ItemRarity,
                              homogenising: bool|
     -> Vec<(CraftAbstractState, f64)> {
        let existing_groups: HashSet<&str> = cur_item
            .explicit_mods
            .iter()
            .filter(|m| !m.group.is_empty())
            .map(|m| m.group.as_str())
            .collect();
        let has_added_tags = cur_item
            .explicit_mods
            .iter()
            .any(|m| !m.added_tags.is_empty());

        let cur_abs = project_concrete_internal(
            cur_item,
            active_targets,
            model.cutoffs,
            Some(&model.target_elem_blockers),
        );
        let all_target_blockers: HashSet<&str> = model
            .target_elem_blockers
            .iter()
            .flat_map(|v| v.iter().map(String::as_str))
            .collect();
        let next_rar_u8 = match next_rarity {
            ItemRarity::Normal => 0,
            ItemRarity::Magic => 1,
            _ => 2,
        };

        let mut wp = 0.0f64;
        let mut ws = 0.0f64;
        let mut scored: Vec<(&CraftMod, AffixSlot, f64)>;

        if !has_added_tags && !model.cached_base_elig.is_empty() {
            // Fast path: reuse clean-base precomputed `(mod_idx, tier_rank, w_mid)` instead of
            // rescanning all 2,672+ mods and recomputing weights up to 31x on Step 0!
            let mut raw_refs: Vec<&CraftMod> =
                Vec::with_capacity(model.cached_base_elig.len() / 2 + 16);
            let mut weight_by_mid: Vec<(usize, AffixSlot, f64)> =
                Vec::with_capacity(model.cached_base_elig.len() / 2 + 16);
            for &(midx, _tr, w) in &model.cached_base_elig {
                if w <= 0.0 {
                    continue;
                }
                let idx = midx as usize;
                let Some(m) = pool.mods.get(idx) else {
                    continue;
                };
                if !item_pools.contains(&m.pool) {
                    continue;
                }
                let slot = pool.mod_slot(m);
                if !allowed_slots.contains(&slot) {
                    continue;
                }
                if !m.group.is_empty() && existing_groups.contains(m.group.as_str()) {
                    continue;
                }
                raw_refs.push(m);
                weight_by_mid.push((idx, slot, w));
            }
            if homogenising {
                let homog_tags = collect_item_homogenising_tags(cur_item);
                if !homog_tags.is_empty() {
                    raw_refs =
                        filter_homogenising_pool_with_pool(&raw_refs, &homog_tags, Some(pool));
                }
            }
            let retained_ids: HashSet<&str> =
                filter_mods_with_floor_and_retention(&raw_refs, ilvl, floor)
                    .into_iter()
                    .map(|m| m.id.as_str())
                    .collect();
            scored = Vec::with_capacity(retained_ids.len());
            for (idx, slot, w) in weight_by_mid {
                let m = &pool.mods[idx];
                if !retained_ids.contains(m.id.as_str()) {
                    continue;
                }
                if slot == AffixSlot::Prefix {
                    wp += w;
                } else if slot == AffixSlot::Suffix {
                    ws += w;
                }
                scored.push((m, slot, w));
            }
        } else {
            let tag_refs = cur_item.effective_tag_refs();
            let elig = pool.eligible_mods_for_item(
                &tag_refs,
                ilvl,
                item_pools,
                None,
                !is_jewel && !is_flask && !is_charm,
            );
            let mut raw_refs: Vec<&CraftMod> = elig
                .iter()
                .filter(|em| {
                    allowed_slots.contains(&pool.mod_slot(em.mod_entry))
                        && (em.mod_entry.group.is_empty()
                            || !existing_groups.contains(em.mod_entry.group.as_str()))
                })
                .map(|em| em.mod_entry)
                .collect();
            if homogenising {
                let homog_tags = collect_item_homogenising_tags(cur_item);
                if !homog_tags.is_empty() {
                    raw_refs =
                        filter_homogenising_pool_with_pool(&raw_refs, &homog_tags, Some(pool));
                }
            }
            let retained_ids: HashSet<&str> =
                filter_mods_with_floor_and_retention(&raw_refs, ilvl, floor)
                    .into_iter()
                    .map(|m| m.id.as_str())
                    .collect();
            scored = Vec::with_capacity(retained_ids.len());
            for em in &elig {
                let m = em.mod_entry;
                if !retained_ids.contains(m.id.as_str()) {
                    continue;
                }
                let (w, _) = weights.mod_weight(em, base_bucket, ALPHA_MID);
                if w <= 0.0 {
                    continue;
                }
                let slot = pool.mod_slot(m);
                if slot == AffixSlot::Prefix {
                    wp += w;
                } else if slot == AffixSlot::Suffix {
                    ws += w;
                }
                scored.push((m, slot, w));
            }
        }
        if wp <= 0.0 && ws <= 0.0 {
            return Vec::new();
        }
        let both_sides = wp > 0.0 && ws > 0.0;
        let scale_p = if wp > 0.0 {
            if both_sides { 0.5 / wp } else { 1.0 / wp }
        } else {
            0.0
        };
        let scale_s = if ws > 0.0 {
            if both_sides { 0.5 / ws } else { 1.0 / ws }
        } else {
            0.0
        };

        let mut out = Vec::with_capacity(scored.len());
        for (m, slot, w) in scored {
            let prob_w = if slot == AffixSlot::Prefix {
                w * scale_p
            } else if slot == AffixSlot::Suffix {
                w * scale_s
            } else {
                continue;
            };
            let mut ns = cur_abs;
            ns.rarity = next_rar_u8;
            let mut hit_i = None;
            for i in 0..k {
                if (ns.target_mask & (1u8 << i)) != 0 {
                    continue;
                }
                let explicit_ess_match = active_targets[i]
                    .essence_mod_id
                    .as_deref()
                    .is_some_and(|want| want.eq_ignore_ascii_case(&m.id));
                if explicit_ess_match
                    || (m.group.eq_ignore_ascii_case(&active_targets[i].group)
                        && (active_targets[i].affix_type == AffixSlot::Unknown
                            || slot == active_targets[i].affix_type)
                        && m.level >= model.cutoffs.target_min_ilvl[i])
                {
                    hit_i = Some(i);
                    break;
                }
            }
            if let Some(ti) = hit_i {
                ns.target_mask |= 1u8 << ti;
                if !model.target_elem_blockers[ti].is_empty() && ns.elem_lock == 0 {
                    ns.elem_lock = 1;
                }
            } else {
                for (i, target) in active_targets.iter().enumerate().take(k) {
                    if (ns.target_mask & (1u8 << i)) == 0
                        && !m.group.is_empty()
                        && m.group.eq_ignore_ascii_case(&target.group)
                        && (target.affix_type == AffixSlot::Unknown || slot == target.affix_type)
                    {
                        ns.blocked_target_mask |= 1u8 << i;
                    }
                }
                let is_low = m.level < model.cutoffs.l_min;
                match (slot, is_low) {
                    (AffixSlot::Prefix, true) => ns.junk_p_low += 1,
                    (AffixSlot::Prefix, false) => ns.junk_p_high += 1,
                    (AffixSlot::Suffix, true) => ns.junk_s_low += 1,
                    (AffixSlot::Suffix, false) => ns.junk_s_high += 1,
                    _ => {}
                }
                if !all_target_blockers.is_empty()
                    && pool
                        .mod_added_tags_iter(m)
                        .any(|t| all_target_blockers.contains(t))
                {
                    ns.elem_lock = 2;
                }
            }
            out.push((ns, prob_w));
        }
        normalize_transitions(out)
    };

    match action {
        CraftPlanAction::WhittleChaos
        | CraftPlanAction::WhittleSinistralErasure
        | CraftPlanAction::WhittleDextralErasure
        | CraftPlanAction::Chaos
        | CraftPlanAction::GreaterChaos
        | CraftPlanAction::PerfectChaos => {
            if item.rarity != ItemRarity::Rare {
                return Vec::new();
            }
            let (whittling, erasure, floor) = match action {
                CraftPlanAction::Chaos => (false, None, None),
                CraftPlanAction::GreaterChaos => (false, None, Some(35)),
                CraftPlanAction::PerfectChaos => (false, None, Some(50)),
                CraftPlanAction::WhittleChaos => (true, None, None),
                CraftPlanAction::WhittleSinistralErasure => (true, Some(SideOmen::Sinistral), None),
                CraftPlanAction::WhittleDextralErasure => (true, Some(SideOmen::Dextral), None),
                _ => (false, None, None),
            };
            if whittling && item.has_unrevealed_desecrated() {
                return Vec::new();
            }
            let rem_dist = chaos_removal_distribution(item, ChaosOmens { whittling, erasure });
            if rem_dist.is_empty() {
                return Vec::new();
            }
            let mut out = Vec::new();
            for (rem_idx, p_rem) in rem_dist {
                let rem_slot = item.explicit_mods[rem_idx].slot;
                let add_slots = chaos_add_possible_slots(item, rem_slot);
                if add_slots.is_empty() {
                    continue;
                }
                let post_item = concrete_item_without_mod(pool, item, rem_idx);
                for (st2, p_add) in
                    roll_concrete_once(&post_item, &add_slots, floor, ItemRarity::Rare, false)
                {
                    out.push((st2, p_rem * p_add));
                }
            }
            normalize_transitions(out)
        }

        CraftPlanAction::Exalt
        | CraftPlanAction::GreaterExalt
        | CraftPlanAction::PerfectExalt
        | CraftPlanAction::ExaltSinistral
        | CraftPlanAction::ExaltDextral
        | CraftPlanAction::ExaltGreaterSinistral
        | CraftPlanAction::ExaltGreaterDextral
        | CraftPlanAction::ExaltPerfectSinistral
        | CraftPlanAction::ExaltPerfectDextral
        | CraftPlanAction::LegacyHomogenisingExalt => {
            if item.rarity != ItemRarity::Rare {
                return Vec::new();
            }
            let is_homog = matches!(action, CraftPlanAction::LegacyHomogenisingExalt);
            if is_homog && !rules_cfg.allow_legacy_standard_omens {
                return Vec::new();
            }
            let (side, floor) = match action {
                CraftPlanAction::Exalt | CraftPlanAction::LegacyHomogenisingExalt => (None, None),
                CraftPlanAction::GreaterExalt => (None, Some(35)),
                CraftPlanAction::PerfectExalt => (None, Some(50)),
                CraftPlanAction::ExaltSinistral => (Some(AffixSlot::Prefix), None),
                CraftPlanAction::ExaltDextral => (Some(AffixSlot::Suffix), None),
                CraftPlanAction::ExaltGreaterSinistral => (Some(AffixSlot::Prefix), Some(35)),
                CraftPlanAction::ExaltGreaterDextral => (Some(AffixSlot::Suffix), Some(35)),
                CraftPlanAction::ExaltPerfectSinistral => (Some(AffixSlot::Prefix), Some(50)),
                CraftPlanAction::ExaltPerfectDextral => (Some(AffixSlot::Suffix), Some(50)),
                _ => (None, None),
            };
            let slots: Vec<AffixSlot> = match side {
                Some(AffixSlot::Prefix) if item.open_prefixes > 0 => vec![AffixSlot::Prefix],
                Some(AffixSlot::Suffix) if item.open_suffixes > 0 => vec![AffixSlot::Suffix],
                None => {
                    let mut v = Vec::with_capacity(2);
                    if item.open_prefixes > 0 {
                        v.push(AffixSlot::Prefix);
                    }
                    if item.open_suffixes > 0 {
                        v.push(AffixSlot::Suffix);
                    }
                    v
                }
                _ => Vec::new(),
            };
            if slots.is_empty() {
                return Vec::new();
            }
            roll_concrete_once(item, &slots, floor, ItemRarity::Rare, is_homog)
        }

        CraftPlanAction::FractureOrb => {
            let outcome = evaluate_fracturing_orb(item);
            if !outcome.eligible || outcome.fracturable_mod_indices.is_empty() {
                return Vec::new();
            }
            let mut out = Vec::new();
            for &idx in &outcome.fracturable_mod_indices {
                let mut cloned = item.clone();
                cloned.explicit_mods[idx].is_fractured = true;
                let ns = project_concrete_internal(
                    &cloned,
                    active_targets,
                    model.cutoffs,
                    Some(&model.target_elem_blockers),
                );
                out.push((ns, outcome.per_mod_probability));
            }
            normalize_transitions(out)
        }

        CraftPlanAction::Annul
        | CraftPlanAction::AnnulSinistral
        | CraftPlanAction::AnnulDextral => {
            if !matches!(item.rarity, ItemRarity::Magic | ItemRarity::Rare) {
                return Vec::new();
            }
            let side_filter = match action {
                CraftPlanAction::AnnulSinistral => Some(AffixSlot::Prefix),
                CraftPlanAction::AnnulDextral => Some(AffixSlot::Suffix),
                _ => None,
            };
            let indices: Vec<usize> = item
                .explicit_mods
                .iter()
                .filter(|m| !m.is_fractured && side_filter.map(|s| m.slot == s).unwrap_or(true))
                .map(|m| m.index)
                .collect();
            if indices.is_empty() {
                return Vec::new();
            }
            let p = 1.0 / (indices.len() as f64);
            let mut out = Vec::with_capacity(indices.len());
            for idx in indices {
                let post = concrete_item_without_mod(pool, item, idx);
                let ns = project_concrete_internal(
                    &post,
                    active_targets,
                    model.cutoffs,
                    Some(&model.target_elem_blockers),
                );
                out.push((ns, p));
            }
            normalize_transitions(out)
        }

        CraftPlanAction::AnnulLight => {
            if !item.has_desecrated() {
                return Vec::new();
            }
            let Some(idx) = item
                .explicit_mods
                .iter()
                .position(|m| (m.is_desecrated || m.is_unrevealed_desecrated) && !m.is_fractured)
            else {
                return Vec::new();
            };
            let post = concrete_item_without_mod(pool, item, idx);
            let ns = project_concrete_internal(
                &post,
                active_targets,
                model.cutoffs,
                Some(&model.target_elem_blockers),
            );
            vec![(ns, 1.0)]
        }

        _ => abstract_transitions(base_abs, action, model, rules_cfg, None),
    }
}

fn concrete_item_without_mod(
    pool: &CraftPool,
    item: &CraftItemState,
    rem_idx: usize,
) -> CraftItemState {
    let mut post = item.clone();
    if rem_idx < post.explicit_mods.len() {
        let removed = post.explicit_mods.remove(rem_idx);
        if removed.slot == AffixSlot::Prefix {
            post.open_prefixes = post.open_prefixes.saturating_add(1).min(post.max_prefixes);
        } else if removed.slot == AffixSlot::Suffix {
            post.open_suffixes = post.open_suffixes.saturating_add(1).min(post.max_suffixes);
        }
    }
    for (i, m) in post.explicit_mods.iter_mut().enumerate() {
        m.index = i;
    }
    // Rebuild effective_tags cleanly from base + remaining mods
    let mut tags: HashSet<String> = if let Some(b) = pool.find_base(&post.base_name) {
        pool.base_tags_iter(b).map(str::to_string).collect()
    } else {
        let mut t = item.effective_tags.clone();
        if let Some(rm) = item.explicit_mods.get(rem_idx) {
            for at in &rm.added_tags {
                t.remove(at);
            }
        }
        t
    };
    for m in &post.explicit_mods {
        for at in &m.added_tags {
            tags.insert(at.clone());
        }
    }
    post.effective_tags = tags;
    post
}
