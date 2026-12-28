//! Exact hybrid pair decomposition solver (`solve_hybrid_pair_ambiguity`).

use crate::data::{AffixSlot, CraftPool, ModPoolKind, normalize_stat_skeleton};
use std::collections::HashSet;

use super::ResolvedCraftMod;
use super::hybrid::{
    HybridFamilyKey, HybridPairRef, all_other_sids_present, first_stat_range_of_scaled, fits_slots,
    hybrid_family_key, range_contains,
};
use super::range_match::extract_rolled_numbers;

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
    tag_refs: &HashSet<&str>,
    ilvl: u8,
    rare_max_prefixes: u8,
    rare_max_suffixes: u8,
    catalyst: Option<(u8, &str)>,
) -> Option<(Option<u8>, Option<AffixSlot>)> {
    let nums_a = extract_rolled_numbers(&pair.line_a);
    let nums_b = extract_rolled_numbers(&pair.line_b);
    let (&val_a, &val_b) = (nums_a.first()?, nums_b.first()?);

    let skel_a = normalize_stat_skeleton(&pair.line_a);
    let skel_b = normalize_stat_skeleton(&pair.line_b);

    let other_prefixes = mods
        .iter()
        .filter(|m| m.slot == AffixSlot::Prefix && m.index != pair.idx_a && m.index != pair.idx_b)
        .count() as u8;
    let other_suffixes = mods
        .iter()
        .filter(|m| m.slot == AffixSlot::Suffix && m.index != pair.idx_a && m.index != pair.idx_b)
        .count() as u8;
    let avail_prefixes = rare_max_prefixes.saturating_sub(other_prefixes);
    let avail_suffixes = rare_max_suffixes.saturating_sub(other_suffixes);

    // Flatten non-fractured, non-desecrated item sublines for sibling skeleton verification.
    let mut item_sublines: Vec<(usize, AffixSlot, Option<u32>, Option<f64>)> = Vec::new();
    for m in mods {
        if m.is_unrevealed_desecrated || m.is_desecrated || m.is_fractured {
            continue;
        }
        for sub in m.line.lines() {
            let t = sub.trim();
            if !t.is_empty() {
                let sid = pool.stat_skeleton_id(&normalize_stat_skeleton(t));
                let num = extract_rolled_numbers(t).first().copied();
                item_sublines.push((m.index, m.slot, sid, num));
            }
        }
    }
    let entry_sids: Vec<Option<u32>> = item_sublines.iter().map(|e| e.2).collect();
    let skel_a_id = pool.stat_skeleton_id(&skel_a);
    let skel_b_id = pool.stat_skeleton_id(&skel_b);
    let entry_a = item_sublines
        .iter()
        .position(|e| e.0 == pair.idx_a && e.2 == skel_a_id);
    let entry_b = item_sublines
        .iter()
        .enumerate()
        .position(|(ei, e)| Some(ei) != entry_a && e.0 == pair.idx_b && e.2 == skel_b_id);
    let fixed_entries: Vec<usize> = entry_a.into_iter().chain(entry_b).collect();

    // Gather eligible standalone A, standalone B, and 2+ stat hybrid (A, B, ...) mods at `<= ilvl`,
    // tracking actual `AffixSlot`, distinct hybrid families, and 3-stat sibling absorption.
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
    let mut sa_list: Vec<StandaloneEntry> = Vec::new();
    let mut sb_list: Vec<StandaloneEntry> = Vec::new();
    let mut hyb_list: Vec<HybridRangeEntry> = Vec::new();
    let mut families_a: HashSet<HybridFamilyKey<'_>> = HashSet::new();
    let mut families_b: HashSet<HybridFamilyKey<'_>> = HashSet::new();

    if let Some((sid_a, idxs, _)) = pool.stat_skeleton_lookup(&skel_a) {
        let fixed_a: Vec<usize> = entry_a.into_iter().collect();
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
                if all_other_sids_present(m_sids, &[pos_a], &fixed_a, &entry_sids) {
                    families_a.insert(hybrid_family_key(pool, c));
                }
                if let Some(sid_b) = skel_b_id
                    && let Some(pos_b) = m_sids
                        .iter()
                        .enumerate()
                        .position(|(k, &s)| k != pos_a && s == sid_b)
                    && all_other_sids_present(m_sids, &[pos_a, pos_b], &fixed_entries, &entry_sids)
                    && let (Some(ra), Some(rb)) = (
                        first_stat_range_of_scaled(pool, c, pos_a, catalyst),
                        first_stat_range_of_scaled(pool, c, pos_b, catalyst),
                    )
                {
                    let mut extra_p = 0u8;
                    let mut extra_s = 0u8;
                    let mut extra_sib_slots: Vec<AffixSlot> = Vec::new();
                    if c.stats.len() >= 3 {
                        let mut used_extra = fixed_entries.clone();
                        for (k, &sib_sid) in m_sids.iter().enumerate() {
                            if k == pos_a || k == pos_b {
                                continue;
                            }
                            let sib_range = first_stat_range_of_scaled(pool, c, k, catalyst);
                            if let Some((ei, &(mi, mslot, _, mval))) = item_sublines
                                .iter()
                                .enumerate()
                                .find(|&(ei, e)| !used_extra.contains(&ei) && e.2 == Some(sib_sid))
                            {
                                used_extra.push(ei);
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
                    }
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
    }

    // If no eligible hybrid mod even exists for this base/ilvl, there is ZERO hybrid ambiguity!
    if hyb_list.is_empty() {
        return None;
    }

    if let Some((sid_b, idxs, _)) = pool.stat_skeleton_lookup(&skel_b) {
        let fixed_b: Vec<usize> = entry_b.into_iter().collect();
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
                && all_other_sids_present(m_sids, &[pos_b], &fixed_b, &entry_sids)
            {
                families_b.insert(hybrid_family_key(pool, c));
            }
        }
    }

    // P03-10: Sort buckets by level ascending so lowest-iLvl matches appear first.
    sa_list.sort_unstable_by_key(|e| e.2);
    sb_list.sort_unstable_by_key(|e| e.2);
    hyb_list.sort_unstable_by_key(|e| e.level);

    // Track distinct decomposition kinds, lowest-iLvl possibilities, and participating AffixSlots.
    let mut kinds: u8 = 0; // bitmask over the 5 decomposition kinds
    let mut min_ilvl_all: Option<u8> = None;
    let mut distinct_min_ilvls: Vec<u8> = Vec::new();
    let mut involves_prefix = false;
    let mut involves_suffix = false;
    let mut used_three_plus = false;
    let mut consumed_cross_slot = false;

    let mod_a_slot = mods
        .iter()
        .find(|m| m.index == pair.idx_a)
        .map_or(AffixSlot::Unknown, |m| m.slot);
    let mod_b_slot = mods
        .iter()
        .find(|m| m.index == pair.idx_b)
        .map_or(AffixSlot::Unknown, |m| m.slot);
    let separate_parsed = pair.idx_a != pair.idx_b;

    let fold_inv = |s: AffixSlot, inv_p: &mut bool, inv_s: &mut bool| match s {
        AffixSlot::Prefix => *inv_p = true,
        AffixSlot::Suffix => *inv_s = true,
        _ => {
            *inv_p = true;
            *inv_s = true;
        }
    };

    let mut record = |kind_bit: u8,
                      min_lv: u8,
                      slots: &[AffixSlot],
                      extra_sibs: &[AffixSlot],
                      extra_parsed: &[AffixSlot]| {
        kinds |= 1u8 << kind_bit;
        min_ilvl_all = Some(min_ilvl_all.map_or(min_lv, |cur| cur.min(min_lv)));
        if !distinct_min_ilvls.contains(&min_lv) {
            distinct_min_ilvls.push(min_lv);
        }
        for &s in slots
            .iter()
            .chain(extra_sibs.iter())
            .chain(extra_parsed.iter())
        {
            fold_inv(s, &mut involves_prefix, &mut involves_suffix);
        }
    };

    // Case 1 (1 mod): pure single hybrid `h`
    for h in &hyb_list {
        let ap = avail_prefixes.saturating_add(h.extra_p);
        let as_ = avail_suffixes.saturating_add(h.extra_s);
        if fits_slots(&[h.slot], ap, as_)
            && range_contains(h.ra, val_a)
            && range_contains(h.rb, val_b)
        {
            let parsed = if separate_parsed {
                &[mod_a_slot, mod_b_slot][..]
            } else {
                &[]
            };
            record(0, h.level, &[h.slot], &h.extra_sib_slots, parsed);
            if h.is_three_plus {
                used_three_plus = true;
            }
            if separate_parsed && (mod_a_slot != h.slot || mod_b_slot != h.slot) {
                consumed_cross_slot = true;
            }
        }
    }

    // Case 2 (2 mods): standalone A + standalone B
    let mut sa_hits: Vec<(u8, AffixSlot)> = Vec::new();
    for &(lo, hi, lv, sl) in &sa_list {
        if range_contains((lo, hi), val_a) {
            sa_hits.push((lv, sl));
        }
    }
    let mut sb_hits: Vec<(u8, AffixSlot)> = Vec::new();
    for &(lo, hi, lv, sl) in &sb_list {
        if range_contains((lo, hi), val_b) {
            sb_hits.push((lv, sl));
        }
    }
    for &(la, sa_slot) in &sa_hits {
        for &(lb, sb_slot) in &sb_hits {
            if fits_slots(&[sa_slot, sb_slot], avail_prefixes, avail_suffixes) {
                record(1, la.min(lb), &[sa_slot, sb_slot], &[], &[]);
            }
        }
    }

    // Case 3 (2 mods): hybrid `h` + standalone A (sums A, hybrid supplies B)
    for h in &hyb_list {
        if !range_contains(h.rb, val_b) {
            continue;
        }
        let ap = avail_prefixes.saturating_add(h.extra_p);
        let as_ = avail_suffixes.saturating_add(h.extra_s);
        let parsed = if separate_parsed {
            &[mod_b_slot][..]
        } else {
            &[]
        };
        for &(lo, hi, lv, a_slot) in &sa_list {
            if fits_slots(&[h.slot, a_slot], ap, as_)
                && range_contains((h.ra.0 + lo, h.ra.1 + hi), val_a)
            {
                record(
                    2,
                    h.level.min(lv),
                    &[h.slot, a_slot],
                    &h.extra_sib_slots,
                    parsed,
                );
                if h.is_three_plus {
                    used_three_plus = true;
                }
                if separate_parsed && mod_b_slot != h.slot {
                    consumed_cross_slot = true;
                }
            }
        }
    }

    // Case 4 (2 mods): hybrid `h` + standalone B (hybrid supplies A, sums B)
    for h in &hyb_list {
        if !range_contains(h.ra, val_a) {
            continue;
        }
        let ap = avail_prefixes.saturating_add(h.extra_p);
        let as_ = avail_suffixes.saturating_add(h.extra_s);
        let parsed = if separate_parsed {
            &[mod_a_slot][..]
        } else {
            &[]
        };
        for &(lo, hi, lv, b_slot) in &sb_list {
            if fits_slots(&[h.slot, b_slot], ap, as_)
                && range_contains((h.rb.0 + lo, h.rb.1 + hi), val_b)
            {
                record(
                    3,
                    h.level.min(lv),
                    &[h.slot, b_slot],
                    &h.extra_sib_slots,
                    parsed,
                );
                if h.is_three_plus {
                    used_three_plus = true;
                }
                if separate_parsed && mod_a_slot != h.slot {
                    consumed_cross_slot = true;
                }
            }
        }
    }

    // Case 5 (3 mods): hybrid `h` + standalone A + standalone B
    // R02-04 + P03-10: NO premature `break 'c5`! Since `sa_list` and `sb_list` are sorted by level
    // ascending, compute exact per-slot (min, max) matching levels for A and B in O(A + B) per h.
    {
        let slot_idx = |s: AffixSlot| -> usize {
            match s {
                AffixSlot::Prefix => 0,
                AffixSlot::Suffix => 1,
                _ => 2,
            }
        };
        let idx_slot = [AffixSlot::Prefix, AffixSlot::Suffix, AffixSlot::Unknown];
        for h in &hyb_list {
            let ap = avail_prefixes.saturating_add(h.extra_p);
            let as_ = avail_suffixes.saturating_add(h.extra_s);
            if ap.saturating_add(as_) < 3 {
                continue;
            }
            let mut a_minmax: [Option<(u8, u8)>; 3] = [None; 3];
            let mut any_a = false;
            for &(lo, hi, lv, a_slot) in &sa_list {
                if range_contains((h.ra.0 + lo, h.ra.1 + hi), val_a) {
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
            for &(lo, hi, lv, b_slot) in &sb_list {
                if range_contains((h.rb.0 + lo, h.rb.1 + hi), val_b) {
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
                        record(
                            4,
                            h.level.min(a_min).min(b_min),
                            &slots,
                            &h.extra_sib_slots,
                            &[],
                        );
                        let upper_min = h.level.min(a_max).min(b_max);
                        if upper_min != h.level.min(a_min).min(b_min) {
                            record(4, upper_min, &slots, &h.extra_sib_slots, &[]);
                        }
                        if h.is_three_plus {
                            used_three_plus = true;
                        }
                    }
                }
            }
        }
    }

    let n_kinds = kinds.count_ones();
    if n_kinds == 0 {
        // Fallback when hybrid pool exists but no decomposition matched: infer slot participation
        // from candidate slots & parsed slots so we never misattribute a Prefix/Suffix-spanning pair.
        let mut p_any = false;
        let mut s_any = false;
        for h in &hyb_list {
            fold_inv(h.slot, &mut p_any, &mut s_any);
            for &es in &h.extra_sib_slots {
                fold_inv(es, &mut p_any, &mut s_any);
            }
        }
        for &(_, _, _, s) in sa_list.iter().chain(sb_list.iter()) {
            match s {
                AffixSlot::Prefix => p_any = true,
                AffixSlot::Suffix => s_any = true,
                _ => {}
            }
        }
        if separate_parsed {
            fold_inv(mod_a_slot, &mut p_any, &mut s_any);
            fold_inv(mod_b_slot, &mut p_any, &mut s_any);
        }
        let fb_slot = match (p_any, s_any) {
            (true, false) => Some(AffixSlot::Prefix),
            (false, true) => Some(AffixSlot::Suffix),
            _ => None,
        };
        return Some((None, fb_slot));
    }

    let has_summed_hybrid = (kinds & 0b11100) != 0;
    if n_kinds >= 2 || has_summed_hybrid || (distinct_min_ilvls.len() >= 2 && (kinds & !0b10) != 0)
    {
        let ambig_slot = match (involves_prefix, involves_suffix) {
            (true, false) => Some(AffixSlot::Prefix),
            (false, true) => Some(AffixSlot::Suffix),
            _ => None,
        };
        let final_min = if used_three_plus
            || consumed_cross_slot
            || families_a.len() >= 2
            || families_b.len() >= 2
        {
            None
        } else {
            min_ilvl_all
        };
        Some((final_min, ambig_slot))
    } else {
        None
    }
}
