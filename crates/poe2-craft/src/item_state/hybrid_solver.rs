//! Exact hybrid pair decomposition solver (`solve_hybrid_pair_ambiguity`).

use crate::data::{AffixSlot, CraftPool, ModPoolKind};
use std::collections::HashSet;

use super::ResolvedCraftMod;
use super::hybrid::{
    HybridFamilyKey, HybridPairRef, ItemSubline, all_other_sids_present,
    first_stat_range_of_scaled, fits_slots, hybrid_family_key, range_contains,
};

type StandaloneEntry = (f64, f64, u8, AffixSlot);

struct HybridRangeEntry {
    ra: (f64, f64),
    rb: (f64, f64),
    level: u8,
    slot: AffixSlot,
    is_three_plus: bool,
    extra_p: u8,
    extra_s: u8,
    extra_sib_slots: Vec<AffixSlot>,
}

struct DecompositionTracker {
    kinds: u8,
    min_ilvl_all: Option<u8>,
    distinct_min_ilvls: Vec<u8>,
    involves_prefix: bool,
    involves_suffix: bool,
    used_three_plus: bool,
    consumed_cross_slot: bool,
}

impl DecompositionTracker {
    fn new() -> Self {
        Self {
            kinds: 0,
            min_ilvl_all: None,
            distinct_min_ilvls: Vec::new(),
            involves_prefix: false,
            involves_suffix: false,
            used_three_plus: false,
            consumed_cross_slot: false,
        }
    }

    fn record(
        &mut self,
        kind_bit: u8,
        min_lv: u8,
        slots: &[AffixSlot],
        extra_sibs: &[AffixSlot],
        extra_parsed: &[AffixSlot],
    ) {
        self.kinds |= 1u8 << kind_bit;
        self.min_ilvl_all = Some(self.min_ilvl_all.map_or(min_lv, |cur| cur.min(min_lv)));
        if !self.distinct_min_ilvls.contains(&min_lv) {
            self.distinct_min_ilvls.push(min_lv);
        }
        for &s in slots
            .iter()
            .chain(extra_sibs.iter())
            .chain(extra_parsed.iter())
        {
            fold_slot_involvement(s, &mut self.involves_prefix, &mut self.involves_suffix);
        }
    }
}

fn fold_slot_involvement(slot: AffixSlot, inv_p: &mut bool, inv_s: &mut bool) {
    match slot {
        AffixSlot::Prefix => *inv_p = true,
        AffixSlot::Suffix => *inv_s = true,
        _ => {
            *inv_p = true;
            *inv_s = true;
        }
    }
}

struct HybridEvalCtx {
    val_a: f64,
    val_b: f64,
    avail_prefixes: u8,
    avail_suffixes: u8,
    separate_parsed: bool,
    mod_a_slot: AffixSlot,
    mod_b_slot: AffixSlot,
}

/// Checks if a hybrid pair `(line_a, line_b)` admits >= 2 structurally distinct valid
/// decompositions in `pool` within `ilvl`, `rare_max_prefixes`, and `rare_max_suffixes`.
///
/// Tracks per-candidate `AffixSlot` so cross-side ambiguity (e.g. `% Armour + Stun Threshold`
/// Prefix hybrid vs standalone `+Stun Threshold` Suffix) returns `hybrid_ambiguous_slot = None`!
/// Returns `None` if mathematically unambiguous (<= 1 decomposition);
/// returns `Some((min_possible_ilvl, ambiguous_slot))` if genuinely ambiguous.
#[allow(clippy::too_many_arguments)]
pub(super) fn solve_hybrid_pair_ambiguity(
    pool: &CraftPool,
    mods: &[ResolvedCraftMod],
    pair: &HybridPairRef,
    item_sublines: &[ItemSubline],
    entry_sids: &[Option<u32>],
    tag_refs: &HashSet<&str>,
    ilvl: u8,
    rare_max_prefixes: u8,
    rare_max_suffixes: u8,
    catalyst: Option<(u8, &str)>,
) -> Option<(Option<u8>, Option<AffixSlot>)> {
    let ea_idx = pair.entry_a?;
    let eb_idx = pair.entry_b?;
    let sub_a = &item_sublines[ea_idx];
    let sub_b = &item_sublines[eb_idx];
    let val_a = sub_a.first_num?;
    let val_b = sub_b.first_num?;

    let other_prefixes = mods
        .iter()
        .filter(|m| m.slot == AffixSlot::Prefix && m.index != pair.idx_a && m.index != pair.idx_b)
        .count() as u8;
    let other_suffixes = mods
        .iter()
        .filter(|m| m.slot == AffixSlot::Suffix && m.index != pair.idx_a && m.index != pair.idx_b)
        .count() as u8;

    let (mut sa_list, mut hyb_list, families_a) = collect_pair_a_candidates(
        pool,
        pair,
        ea_idx,
        eb_idx,
        sub_a.skel.as_str(),
        sub_b.sid,
        item_sublines,
        entry_sids,
        tag_refs,
        ilvl,
        catalyst,
    );
    // If no eligible hybrid mod even exists for this base/ilvl, there is ZERO hybrid ambiguity!
    if hyb_list.is_empty() {
        return None;
    }

    let (mut sb_list, families_b) = collect_pair_b_candidates(
        pool,
        eb_idx,
        sub_b.skel.as_str(),
        entry_sids,
        tag_refs,
        ilvl,
        catalyst,
    );

    // P03-10: Sort buckets by level ascending so lowest-iLvl matches appear first.
    sa_list.sort_unstable_by_key(|e| e.2);
    sb_list.sort_unstable_by_key(|e| e.2);
    hyb_list.sort_unstable_by_key(|e| e.level);

    let ctx = HybridEvalCtx {
        val_a,
        val_b,
        avail_prefixes: rare_max_prefixes.saturating_sub(other_prefixes),
        avail_suffixes: rare_max_suffixes.saturating_sub(other_suffixes),
        separate_parsed: pair.idx_a != pair.idx_b,
        mod_a_slot: mods
            .iter()
            .find(|m| m.index == pair.idx_a)
            .map_or(AffixSlot::Unknown, |m| m.slot),
        mod_b_slot: mods
            .iter()
            .find(|m| m.index == pair.idx_b)
            .map_or(AffixSlot::Unknown, |m| m.slot),
    };

    let mut tracker = DecompositionTracker::new();
    eval_single_and_standalone_cases(&ctx, &hyb_list, &sa_list, &sb_list, &mut tracker);
    eval_hybrid_plus_single_cases(&ctx, &hyb_list, &sa_list, &sb_list, &mut tracker);
    eval_three_mod_summed_case(&ctx, &hyb_list, &sa_list, &sb_list, &mut tracker);

    finalize_hybrid_verdict(
        &ctx,
        &tracker,
        &hyb_list,
        &sa_list,
        &sb_list,
        families_a.len(),
        families_b.len(),
    )
}

fn finalize_hybrid_verdict(
    ctx: &HybridEvalCtx,
    tracker: &DecompositionTracker,
    hyb_list: &[HybridRangeEntry],
    sa_list: &[StandaloneEntry],
    sb_list: &[StandaloneEntry],
    n_families_a: usize,
    n_families_b: usize,
) -> Option<(Option<u8>, Option<AffixSlot>)> {
    let n_kinds = tracker.kinds.count_ones();
    if n_kinds == 0 {
        return Some((
            None,
            infer_unmatched_hybrid_slot(ctx, hyb_list, sa_list, sb_list),
        ));
    }

    let has_summed_hybrid = (tracker.kinds & 0b11100) != 0;
    if n_kinds >= 2
        || has_summed_hybrid
        || (tracker.distinct_min_ilvls.len() >= 2 && (tracker.kinds & !0b10) != 0)
    {
        let ambig_slot = match (tracker.involves_prefix, tracker.involves_suffix) {
            (true, false) => Some(AffixSlot::Prefix),
            (false, true) => Some(AffixSlot::Suffix),
            _ => None,
        };
        let final_min = if tracker.used_three_plus
            || tracker.consumed_cross_slot
            || n_families_a >= 2
            || n_families_b >= 2
        {
            None
        } else {
            tracker.min_ilvl_all
        };
        Some((final_min, ambig_slot))
    } else {
        None
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_pair_a_candidates<'a>(
    pool: &'a CraftPool,
    pair: &HybridPairRef,
    ea_idx: usize,
    eb_idx: usize,
    skel_a: &str,
    skel_b_id: Option<u32>,
    item_sublines: &[ItemSubline],
    entry_sids: &[Option<u32>],
    tag_refs: &HashSet<&str>,
    ilvl: u8,
    catalyst: Option<(u8, &str)>,
) -> (
    Vec<StandaloneEntry>,
    Vec<HybridRangeEntry>,
    HashSet<HybridFamilyKey<'a>>,
) {
    let mut sa_list = Vec::new();
    let mut hyb_list = Vec::new();
    let mut families_a = HashSet::new();
    let fixed_entries = [ea_idx, eb_idx];
    let fixed_a = [ea_idx];

    let Some((sid_a, idxs, _)) = pool.stat_skeleton_lookup(skel_a) else {
        return (sa_list, hyb_list, families_a);
    };
    for &idx in idxs {
        let c = &pool.mods[idx as usize];
        if c.pool != ModPoolKind::Item
            || !pool.is_mod_eligible(c, tag_refs)
            || (ilvl > 0 && c.level > ilvl)
        {
            continue;
        }
        let c_slot = pool.mod_slot(c);
        if c.stats.len() == 1 {
            if let Some(r) = first_stat_range_of_scaled(pool, c, 0, catalyst) {
                sa_list.push((r.0, r.1, c.level, c_slot));
            }
        } else if c.stats.len() >= 2
            && let Some(m_sids) = pool.mod_stat_skel_ids(c)
            && m_sids.len() == c.stats.len()
            && let Some(pos_a) = m_sids.iter().position(|&s| s == sid_a)
        {
            if all_other_sids_present(m_sids, &[pos_a], &fixed_a, entry_sids) {
                families_a.insert(hybrid_family_key(pool, c));
            }
            if let Some(sid_b) = skel_b_id
                && let Some(pos_b) = m_sids
                    .iter()
                    .enumerate()
                    .position(|(k, &s)| k != pos_a && s == sid_b)
                && all_other_sids_present(m_sids, &[pos_a, pos_b], &fixed_entries, entry_sids)
                && let (Some(ra), Some(rb)) = (
                    first_stat_range_of_scaled(pool, c, pos_a, catalyst),
                    first_stat_range_of_scaled(pool, c, pos_b, catalyst),
                )
            {
                let (extra_p, extra_s, extra_sib_slots) = if c.stats.len() >= 3 {
                    collect_three_plus_sibling_slots(
                        pool,
                        c,
                        m_sids,
                        pos_a,
                        pos_b,
                        &fixed_entries,
                        pair,
                        item_sublines,
                        catalyst,
                    )
                } else {
                    (0, 0, Vec::new())
                };
                hyb_list.push(HybridRangeEntry {
                    ra,
                    rb,
                    level: c.level,
                    slot: c_slot,
                    is_three_plus: c.stats.len() >= 3,
                    extra_p,
                    extra_s,
                    extra_sib_slots,
                });
            }
        }
    }
    (sa_list, hyb_list, families_a)
}

#[allow(clippy::too_many_arguments)]
fn collect_three_plus_sibling_slots(
    pool: &CraftPool,
    c: &crate::data::CraftMod,
    m_sids: &[u32],
    pos_a: usize,
    pos_b: usize,
    fixed_entries: &[usize; 2],
    pair: &HybridPairRef,
    item_sublines: &[ItemSubline],
    catalyst: Option<(u8, &str)>,
) -> (u8, u8, Vec<AffixSlot>) {
    let mut extra_p = 0u8;
    let mut extra_s = 0u8;
    let mut extra_sib_slots: Vec<AffixSlot> = Vec::new();
    let mut used_extra = fixed_entries.to_vec();

    for (k, &sib_sid) in m_sids.iter().enumerate() {
        if k == pos_a || k == pos_b {
            continue;
        }
        let sib_range = first_stat_range_of_scaled(pool, c, k, catalyst);
        if let Some((ei, sub_e)) = item_sublines
            .iter()
            .enumerate()
            .find(|&(ei, e)| !used_extra.contains(&ei) && e.sid == Some(sib_sid))
        {
            used_extra.push(ei);
            let mi = sub_e.mod_index;
            let mslot = sub_e.slot;
            let mval = sub_e.first_num;
            if !extra_sib_slots.contains(&mslot) {
                extra_sib_slots.push(mslot);
            }
            let fits_direct = match (sib_range, mval) {
                (Some(sr), Some(v)) => range_contains(sr, v),
                (None, _) => true,
                _ => false,
            };
            if mi != pair.idx_a && mi != pair.idx_b && fits_direct {
                match mslot {
                    AffixSlot::Prefix => extra_p = extra_p.saturating_add(1),
                    AffixSlot::Suffix => extra_s = extra_s.saturating_add(1),
                    _ => {}
                }
            }
        }
    }
    (extra_p, extra_s, extra_sib_slots)
}

fn collect_pair_b_candidates<'a>(
    pool: &'a CraftPool,
    eb_idx: usize,
    skel_b: &str,
    entry_sids: &[Option<u32>],
    tag_refs: &HashSet<&str>,
    ilvl: u8,
    catalyst: Option<(u8, &str)>,
) -> (Vec<StandaloneEntry>, HashSet<HybridFamilyKey<'a>>) {
    let mut sb_list = Vec::new();
    let mut families_b = HashSet::new();
    let Some((sid_b, idxs, _)) = pool.stat_skeleton_lookup(skel_b) else {
        return (sb_list, families_b);
    };
    let fixed_b = [eb_idx];
    for &idx in idxs {
        let c = &pool.mods[idx as usize];
        if c.pool != ModPoolKind::Item
            || !pool.is_mod_eligible(c, tag_refs)
            || (ilvl > 0 && c.level > ilvl)
        {
            continue;
        }
        if c.stats.len() == 1 {
            if let Some(r) = first_stat_range_of_scaled(pool, c, 0, catalyst) {
                sb_list.push((r.0, r.1, c.level, pool.mod_slot(c)));
            }
        } else if c.stats.len() >= 2
            && let Some(m_sids) = pool.mod_stat_skel_ids(c)
            && m_sids.len() == c.stats.len()
            && let Some(pos_b) = m_sids.iter().position(|&s| s == sid_b)
            && all_other_sids_present(m_sids, &[pos_b], &fixed_b, entry_sids)
        {
            families_b.insert(hybrid_family_key(pool, c));
        }
    }
    (sb_list, families_b)
}

fn eval_single_and_standalone_cases(
    ctx: &HybridEvalCtx,
    hyb_list: &[HybridRangeEntry],
    sa_list: &[StandaloneEntry],
    sb_list: &[StandaloneEntry],
    tracker: &mut DecompositionTracker,
) {
    // Case 1 (1 mod): pure single hybrid `h`
    for h in hyb_list {
        let ap = ctx.avail_prefixes.saturating_add(h.extra_p);
        let as_ = ctx.avail_suffixes.saturating_add(h.extra_s);
        if fits_slots(&[h.slot], ap, as_)
            && range_contains(h.ra, ctx.val_a)
            && range_contains(h.rb, ctx.val_b)
        {
            let parsed = if ctx.separate_parsed {
                &[ctx.mod_a_slot, ctx.mod_b_slot][..]
            } else {
                &[]
            };
            tracker.record(0, h.level, &[h.slot], &h.extra_sib_slots, parsed);
            if h.is_three_plus {
                tracker.used_three_plus = true;
            }
            if ctx.separate_parsed && (ctx.mod_a_slot != h.slot || ctx.mod_b_slot != h.slot) {
                tracker.consumed_cross_slot = true;
            }
        }
    }

    // Case 2 (2 mods): standalone A + standalone B
    let sa_hits: Vec<(u8, AffixSlot)> = sa_list
        .iter()
        .filter(|&&(lo, hi, _, _)| range_contains((lo, hi), ctx.val_a))
        .map(|&(_, _, lv, sl)| (lv, sl))
        .collect();
    let sb_hits: Vec<(u8, AffixSlot)> = sb_list
        .iter()
        .filter(|&&(lo, hi, _, _)| range_contains((lo, hi), ctx.val_b))
        .map(|&(_, _, lv, sl)| (lv, sl))
        .collect();
    for &(la, sa_slot) in &sa_hits {
        for &(lb, sb_slot) in &sb_hits {
            if fits_slots(&[sa_slot, sb_slot], ctx.avail_prefixes, ctx.avail_suffixes) {
                tracker.record(1, la.min(lb), &[sa_slot, sb_slot], &[], &[]);
            }
        }
    }
}

fn eval_hybrid_plus_single_cases(
    ctx: &HybridEvalCtx,
    hyb_list: &[HybridRangeEntry],
    sa_list: &[StandaloneEntry],
    sb_list: &[StandaloneEntry],
    tracker: &mut DecompositionTracker,
) {
    // Case 3 (2 mods): hybrid `h` + standalone A (sums A, hybrid supplies B)
    for h in hyb_list {
        if !range_contains(h.rb, ctx.val_b) {
            continue;
        }
        let ap = ctx.avail_prefixes.saturating_add(h.extra_p);
        let as_ = ctx.avail_suffixes.saturating_add(h.extra_s);
        let parsed = if ctx.separate_parsed {
            &[ctx.mod_b_slot][..]
        } else {
            &[]
        };
        for &(lo, hi, lv, a_slot) in sa_list {
            if fits_slots(&[h.slot, a_slot], ap, as_)
                && range_contains((h.ra.0 + lo, h.ra.1 + hi), ctx.val_a)
            {
                tracker.record(
                    2,
                    h.level.min(lv),
                    &[h.slot, a_slot],
                    &h.extra_sib_slots,
                    parsed,
                );
                if h.is_three_plus {
                    tracker.used_three_plus = true;
                }
                if ctx.separate_parsed && ctx.mod_b_slot != h.slot {
                    tracker.consumed_cross_slot = true;
                }
            }
        }
    }

    // Case 4 (2 mods): hybrid `h` + standalone B (hybrid supplies A, sums B)
    for h in hyb_list {
        if !range_contains(h.ra, ctx.val_a) {
            continue;
        }
        let ap = ctx.avail_prefixes.saturating_add(h.extra_p);
        let as_ = ctx.avail_suffixes.saturating_add(h.extra_s);
        let parsed = if ctx.separate_parsed {
            &[ctx.mod_a_slot][..]
        } else {
            &[]
        };
        for &(lo, hi, lv, b_slot) in sb_list {
            if fits_slots(&[h.slot, b_slot], ap, as_)
                && range_contains((h.rb.0 + lo, h.rb.1 + hi), ctx.val_b)
            {
                tracker.record(
                    3,
                    h.level.min(lv),
                    &[h.slot, b_slot],
                    &h.extra_sib_slots,
                    parsed,
                );
                if h.is_three_plus {
                    tracker.used_three_plus = true;
                }
                if ctx.separate_parsed && ctx.mod_a_slot != h.slot {
                    tracker.consumed_cross_slot = true;
                }
            }
        }
    }
}

fn eval_three_mod_summed_case(
    ctx: &HybridEvalCtx,
    hyb_list: &[HybridRangeEntry],
    sa_list: &[StandaloneEntry],
    sb_list: &[StandaloneEntry],
    tracker: &mut DecompositionTracker,
) {
    // Case 5 (3 mods): hybrid `h` + standalone A + standalone B
    // R02-04 + P03-10: NO premature `break`! Compute exact per-slot (min, max) matching levels.
    let slot_idx = |s: AffixSlot| -> usize {
        match s {
            AffixSlot::Prefix => 0,
            AffixSlot::Suffix => 1,
            _ => 2,
        }
    };
    let idx_slot = [AffixSlot::Prefix, AffixSlot::Suffix, AffixSlot::Unknown];
    for h in hyb_list {
        let ap = ctx.avail_prefixes.saturating_add(h.extra_p);
        let as_ = ctx.avail_suffixes.saturating_add(h.extra_s);
        if ap.saturating_add(as_) < 3 {
            continue;
        }
        let mut a_minmax: [Option<(u8, u8)>; 3] = [None; 3];
        let mut any_a = false;
        for &(lo, hi, lv, a_slot) in sa_list {
            if range_contains((h.ra.0 + lo, h.ra.1 + hi), ctx.val_a) {
                any_a = true;
                let si = slot_idx(a_slot);
                a_minmax[si] = Some(match a_minmax[si] {
                    None => (lv, lv),
                    Some((mn, mx)) => (mn.min(lv), mx.max(lv)),
                });
            }
        }
        if !any_a {
            continue;
        }
        let mut b_minmax: [Option<(u8, u8)>; 3] = [None; 3];
        let mut any_b = false;
        for &(lo, hi, lv, b_slot) in sb_list {
            if range_contains((h.rb.0 + lo, h.rb.1 + hi), ctx.val_b) {
                any_b = true;
                let si = slot_idx(b_slot);
                b_minmax[si] = Some(match b_minmax[si] {
                    None => (lv, lv),
                    Some((mn, mx)) => (mn.min(lv), mx.max(lv)),
                });
            }
        }
        if !any_b {
            continue;
        }
        for (ai, a_mm) in a_minmax.iter().enumerate() {
            let Some(&(a_min, a_max)) = a_mm.as_ref() else {
                continue;
            };
            for (bi, b_mm) in b_minmax.iter().enumerate() {
                let Some(&(b_min, b_max)) = b_mm.as_ref() else {
                    continue;
                };
                let slots = [h.slot, idx_slot[ai], idx_slot[bi]];
                if fits_slots(&slots, ap, as_) {
                    let lo_min = h.level.min(a_min).min(b_min);
                    tracker.record(4, lo_min, &slots, &h.extra_sib_slots, &[]);
                    let upper_min = h.level.min(a_max).min(b_max);
                    if upper_min != lo_min {
                        tracker.record(4, upper_min, &slots, &h.extra_sib_slots, &[]);
                    }
                    if h.is_three_plus {
                        tracker.used_three_plus = true;
                    }
                }
            }
        }
    }
}

fn infer_unmatched_hybrid_slot(
    ctx: &HybridEvalCtx,
    hyb_list: &[HybridRangeEntry],
    sa_list: &[StandaloneEntry],
    sb_list: &[StandaloneEntry],
) -> Option<AffixSlot> {
    let mut p_any = false;
    let mut s_any = false;
    for h in hyb_list {
        fold_slot_involvement(h.slot, &mut p_any, &mut s_any);
        for &es in &h.extra_sib_slots {
            fold_slot_involvement(es, &mut p_any, &mut s_any);
        }
    }
    for &(_, _, _, s) in sa_list.iter().chain(sb_list.iter()) {
        match s {
            AffixSlot::Prefix => p_any = true,
            AffixSlot::Suffix => s_any = true,
            _ => {}
        }
    }
    if ctx.separate_parsed {
        fold_slot_involvement(ctx.mod_a_slot, &mut p_any, &mut s_any);
        fold_slot_involvement(ctx.mod_b_slot, &mut p_any, &mut s_any);
    }
    match (p_any, s_any) {
        (true, false) => Some(AffixSlot::Prefix),
        (false, true) => Some(AffixSlot::Suffix),
        _ => None,
    }
}
