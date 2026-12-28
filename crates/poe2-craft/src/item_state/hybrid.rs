//! Hybrid modifier ambiguity detection, pool/classic pair discovery, and overflow bounds.

use crate::data::{AffixSlot, CraftMod, CraftPool, ModPoolKind, normalize_stat_skeleton};
use std::collections::HashSet;

use super::hybrid_solver::solve_hybrid_pair_ambiguity;
use super::range_match::{
    extract_rolled_numbers, extract_template_ranges, mod_matches_catalyst,
    mod_stat_ranges_contain_scaled, scale_range_for_catalyst,
};
use super::{HYBRID_ALT_CTRL_C_MSG, ResolvedCraftMod};

/// Detects genuine merged hybrid ambiguity on plain `Ctrl+C` Rare items (no `Alt`).
///
/// Uses an exact mod-pool decomposition solver (respecting `ilvl`, both `rare_max_prefixes`
/// and `rare_max_suffixes`, per-candidate `AffixSlot`, and Catalyst scaling) so unambiguous
/// Rares never nag for `Alt+Ctrl+C`, while truly ambiguous items stay strictly protected and
/// report exact `min_possible_ilvl` + `ambiguous_slot` (`None` when spanning both P & S).
pub(super) fn detect_hybrid_ambiguity(
    mods: &[ResolvedCraftMod],
    pool: Option<&CraftPool>,
    effective_tags: &HashSet<String>,
    ilvl: u8,
    rare_max_prefixes: u8,
    rare_max_suffixes: u8,
    catalyst: Option<(u8, &str)>,
) -> (
    bool,
    Option<String>,
    Option<u8>,
    Option<AffixSlot>,
    Vec<usize>,
) {
    let mut any_ambig = false;
    let mut min_possible_ilvl: Option<u8> = None;
    let mut any_unknown_min = false;
    let mut any_prefix_ambig = false;
    let mut any_suffix_ambig = false;
    let mut bounded_indices: Vec<usize> = Vec::new();

    let mut merge_ambig = |opt_min_lv: Option<u8>, opt_slot: Option<AffixSlot>, idxs: &[usize]| {
        any_ambig = true;
        match opt_min_lv {
            Some(lv) => {
                min_possible_ilvl = Some(min_possible_ilvl.map_or(lv, |cur| cur.min(lv)));
                for &id in idxs {
                    if !bounded_indices.contains(&id) {
                        bounded_indices.push(id);
                    }
                }
            }
            None => any_unknown_min = true,
        }
        match opt_slot {
            Some(AffixSlot::Prefix) => any_prefix_ambig = true,
            Some(AffixSlot::Suffix) => any_suffix_ambig = true,
            _ => {
                any_prefix_ambig = true;
                any_suffix_ambig = true;
            }
        }
    };

    // 1. Pool-backed overflow check: aggregate across ALL overflowing non-Desecrated,
    //    non-Essence-only mods (unscaling Catalyst-boosted rolls before checking ranges!).
    let Some(p) = pool else {
        let classic_pairs = find_classic_hybrid_pairs(mods);
        if classic_pairs.is_empty() {
            return (false, None, None, None, Vec::new());
        }
        let mut p_hit = false;
        let mut s_hit = false;
        for pair in &classic_pairs {
            match pair.fallback_slot {
                Some(AffixSlot::Prefix) => p_hit = true,
                Some(AffixSlot::Suffix) => s_hit = true,
                _ => {
                    p_hit = true;
                    s_hit = true;
                }
            }
        }
        let slot = match (p_hit, s_hit) {
            (true, false) => Some(AffixSlot::Prefix),
            (false, true) => Some(AffixSlot::Suffix),
            _ => None,
        };
        return (
            true,
            Some(HYBRID_ALT_CTRL_C_MSG.to_string()),
            None,
            slot,
            Vec::new(),
        );
    };

    // Precompute `tag_refs`, flattened `item_sublines`, and `entry_sids` ONCE per call!
    let tag_refs: HashSet<&str> = effective_tags.iter().map(String::as_str).collect();
    let mut item_sublines: Vec<ItemSubline> = Vec::with_capacity(mods.len() * 2);
    for m in mods {
        if m.is_unrevealed_desecrated || m.is_desecrated || m.is_fractured {
            continue;
        }
        for sub in m.line.lines() {
            let t = sub.trim();
            if !t.is_empty() {
                let skel = normalize_stat_skeleton(t);
                let sid = p.stat_skeleton_id(&skel);
                let first_num = extract_rolled_numbers(t).first().copied();
                item_sublines.push(ItemSubline {
                    mod_index: m.index,
                    slot: m.slot,
                    skel,
                    sid,
                    first_num,
                });
            }
        }
    }
    let entry_sids: Vec<Option<u32>> = item_sublines.iter().map(|e| e.sid).collect();

    for m in mods {
        if m.is_unrevealed_desecrated
            || m.is_desecrated
            || m.is_fractured
            || m.line.contains('\n')
            || m.mod_id
                .as_deref()
                .is_some_and(|id| id.starts_with("Essence"))
        {
            continue;
        }
        let nums = extract_rolled_numbers(&m.line);
        if nums.is_empty() {
            continue;
        }
        let skel = item_sublines
            .iter()
            .find(|e| e.mod_index == m.index)
            .map(|e| e.skel.as_str());
        let owned_skel;
        let skel_ref = match skel {
            Some(s) => s,
            None => {
                owned_skel = normalize_stat_skeleton(&m.line);
                &owned_skel
            }
        };
        let Some((my_sid, cand_idxs, _)) = p.stat_skeleton_lookup(skel_ref) else {
            continue;
        };
        let mut saw_elig = false;
        let mut any_contained = false;
        for &idx in cand_idxs {
            let c = &p.mods[idx as usize];
            if c.pool != ModPoolKind::Item {
                continue;
            }
            let fits_single_line = if c.stats.len() == 1 {
                mod_stat_ranges_contain_scaled(Some(p), c, &nums, catalyst)
            } else {
                // For multi-line hybrids sharing this stat line, check ONLY the matching stat's
                // range using interned `mod_stat_skel_ids` (zero per-stat skeleton allocations!).
                nums.first().is_some_and(|&v| {
                    if let Some(m_sids) = p.mod_stat_skel_ids(c) {
                        m_sids.iter().enumerate().any(|(si, &sid)| {
                            sid == my_sid
                                && first_stat_range_of_scaled(p, c, si, catalyst)
                                    .is_some_and(|r| range_contains(r, v))
                        })
                    } else {
                        c.stats.iter().enumerate().any(|(si, st)| {
                            normalize_stat_skeleton(st) == skel_ref
                                && first_stat_range_of_scaled(p, c, si, catalyst)
                                    .is_some_and(|r| range_contains(r, v))
                        })
                    }
                })
            };
            let is_essence_only = !p.mod_has_positive_weight(c)
                && (c.id.starts_with("Essence")
                    || c.name.eq_ignore_ascii_case("of the Essence")
                    || c.name.eq_ignore_ascii_case("Essence"));
            if is_essence_only {
                if fits_single_line {
                    any_contained = true;
                    break;
                }
                continue;
            }
            if p.is_mod_eligible(c, &tag_refs) && (ilvl == 0 || c.level <= ilvl) {
                saw_elig = true;
                if fits_single_line {
                    any_contained = true;
                    break;
                }
            }
        }
        if saw_elig && !any_contained {
            let (min_lvl, slot) = estimate_overflow_bounds(
                p,
                m,
                skel_ref,
                &item_sublines,
                &tag_refs,
                ilvl,
                rare_max_prefixes,
                rare_max_suffixes,
                catalyst,
            );
            merge_ambig(min_lvl, slot, &[m.index]);
        }
    }

    // 2. Hybrid pair decomposition: dynamically derived from multi-line eligible pool mods
    //    (covering all PoE 2 hybrids including `dex_int_armour`, Flat+% defence,
    //    Sceptre `% Spirit + Mana`, `+Acc + Light Radius`, `% Mana Regen + Light Radius`, and
    //    `% Armour/Eva/ES + Stun Threshold`).
    let candidate_pairs = find_pool_hybrid_pairs(p, &item_sublines, &entry_sids, &tag_refs, ilvl);
    for pair in candidate_pairs {
        if let Some((pair_min_ilvl, pair_slot)) = solve_hybrid_pair_ambiguity(
            p,
            mods,
            &pair,
            &item_sublines,
            &entry_sids,
            &tag_refs,
            ilvl,
            rare_max_prefixes,
            rare_max_suffixes,
            catalyst,
        ) {
            merge_ambig(pair_min_ilvl, pair_slot, &[pair.idx_a, pair.idx_b]);
        }
    }

    if any_ambig {
        let final_min = if any_unknown_min {
            None
        } else {
            min_possible_ilvl
        };
        let final_slot = match (any_prefix_ambig, any_suffix_ambig) {
            (true, false) => Some(AffixSlot::Prefix),
            (false, true) => Some(AffixSlot::Suffix),
            _ => None,
        };
        (
            true,
            Some(HYBRID_ALT_CTRL_C_MSG.to_string()),
            final_min,
            final_slot,
            if any_unknown_min {
                Vec::new()
            } else {
                bounded_indices
            },
        )
    } else {
        (false, None, None, None, Vec::new())
    }
}

pub(super) struct ItemSubline {
    pub(super) mod_index: usize,
    pub(super) slot: AffixSlot,
    pub(super) skel: String,
    pub(super) sid: Option<u32>,
    pub(super) first_num: Option<f64>,
}

pub(super) struct HybridPairRef {
    /// Index of the mod carrying stat A.
    pub(super) idx_a: usize,
    /// Index of the mod carrying stat B (`== idx_a` if already merged into one 2-line mod).
    pub(super) idx_b: usize,
    /// Precomputed subline indices in `item_sublines` (or `None` in pool-less fallback).
    pub(super) entry_a: Option<usize>,
    pub(super) entry_b: Option<usize>,
    /// Conservative slot hint used only when `CraftPool` is unavailable (`None`).
    fallback_slot: Option<AffixSlot>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum HybridFamilyKey<'a> {
    Group(&'a str),
    Skels(Vec<u32>),
}

pub(super) fn hybrid_family_key<'a>(pool: &'a CraftPool, c: &'a CraftMod) -> HybridFamilyKey<'a> {
    if !c.group.is_empty() {
        HybridFamilyKey::Group(c.group.as_str())
    } else {
        let mut sids = pool
            .mod_stat_skel_ids(c)
            .map(<[u32]>::to_vec)
            .unwrap_or_default();
        sids.sort_unstable();
        HybridFamilyKey::Skels(sids)
    }
}

pub(super) fn all_other_sids_present(
    m_sids: &[u32],
    fixed_mod_positions: &[usize],
    fixed_entry_indices: &[usize],
    entry_sids: &[Option<u32>],
) -> bool {
    let mut used_entries: Vec<usize> = fixed_entry_indices.to_vec();
    for (k, &want_sid) in m_sids.iter().enumerate() {
        if fixed_mod_positions.contains(&k) {
            continue;
        }
        if want_sid == 0 {
            return false;
        }
        if let Some(pos) = entry_sids
            .iter()
            .enumerate()
            .position(|(ei, &sid)| !used_entries.contains(&ei) && sid == Some(want_sid))
        {
            used_entries.push(pos);
        } else {
            return false;
        }
    }
    true
}

/// Dynamically discovers all unordered pairs of non-fractured, non-desecrated item sublines
/// that share an eligible 2+ stat `ModPoolKind::Item` hybrid in `pool` at `<= ilvl` (verifying
/// that all sibling stat skeletons of 3-stat hybrids also exist on the item).
fn find_pool_hybrid_pairs(
    pool: &CraftPool,
    entries: &[ItemSubline],
    entry_sids: &[Option<u32>],
    tag_refs: &HashSet<&str>,
    ilvl: u8,
) -> Vec<HybridPairRef> {
    let mut pairs = Vec::new();
    let mut seen: HashSet<(usize, usize)> = HashSet::new();
    for i in 0..entries.len() {
        let entry_a = &entries[i];
        let Some(sid_a) = entry_a.sid else {
            continue;
        };
        let Some((_, idxs, true)) = pool.stat_skeleton_lookup(&entry_a.skel) else {
            continue;
        };
        for &midx in idxs {
            let c = &pool.mods[midx as usize];
            if c.pool != ModPoolKind::Item
                || c.stats.len() < 2
                || !pool.is_mod_eligible(c, tag_refs)
                || (ilvl > 0 && c.level > ilvl)
            {
                continue;
            }
            let Some(m_sids) = pool.mod_stat_skel_ids(c) else {
                continue;
            };
            if m_sids.len() != c.stats.len() {
                continue;
            }
            let Some(pos_a) = m_sids.iter().position(|&s| s == sid_a) else {
                continue;
            };
            if !all_other_sids_present(m_sids, &[pos_a], &[i], entry_sids) {
                continue;
            }
            for (k, &other_sid) in m_sids.iter().enumerate() {
                if k == pos_a || other_sid == 0 {
                    continue;
                }
                for (j, entry_b) in entries.iter().enumerate().skip(i + 1) {
                    if entry_b.sid == Some(other_sid) && seen.insert((i, j)) {
                        pairs.push(HybridPairRef {
                            idx_a: entry_a.mod_index,
                            idx_b: entry_b.mod_index,
                            entry_a: Some(i),
                            entry_b: Some(j),
                            fallback_slot: None,
                        });
                    }
                }
            }
        }
    }
    pairs
}

fn find_classic_hybrid_pairs(mods: &[ResolvedCraftMod]) -> Vec<HybridPairRef> {
    // Flatten `(mod_index, subline)` across non-fractured, non-desecrated explicit lines.
    let mut entries: Vec<(usize, String, String)> = Vec::new();
    for m in mods {
        if m.is_unrevealed_desecrated || m.is_desecrated || m.is_fractured {
            continue;
        }
        for sub in m.line.lines() {
            let t = sub.trim();
            if !t.is_empty() {
                entries.push((m.index, t.to_string(), t.to_ascii_lowercase()));
            }
        }
    }

    let mut pairs = Vec::new();
    let mut seen: HashSet<(usize, usize)> = HashSet::new();
    for (i, (mi_a, raw_a, low_a)) in entries.iter().enumerate() {
        let family = if low_a.contains("% increased physical damage") {
            1u8
        } else if low_a.contains("% increased armour")
            || low_a.contains("% increased evasion")
            || low_a.contains("% increased energy shield")
        {
            2u8
        } else if low_a.contains("more spell damage") || low_a.contains("increased spell damage") {
            3u8
        } else if low_a.contains("% increased spirit") {
            4u8
        } else if low_a.contains("to accuracy rating") {
            5u8
        } else if low_a.contains("increased mana regeneration") {
            6u8
        } else {
            0u8
        };
        if family == 0 {
            continue;
        }
        for (j, (mi_b, raw_b, low_b)) in entries.iter().enumerate() {
            if i == j {
                continue;
            }
            let (matches_b, slot_hint) = match family {
                1 => (low_b.contains("to accuracy rating"), None),
                2 => {
                    if low_b.contains("to stun threshold") {
                        (true, None) // Spans Prefix hybrid & Suffix standalone Stun Threshold
                    } else if low_b.contains("to maximum life")
                        || low_b.contains("to maximum mana")
                        || low_b.contains("to spirit")
                        || low_b.contains("to armour")
                        || low_b.contains("to evasion rating")
                        || low_b.contains("to maximum energy shield")
                    {
                        (true, Some(AffixSlot::Prefix))
                    } else {
                        (false, None)
                    }
                }
                3 | 4 => (low_b.contains("to maximum mana"), Some(AffixSlot::Prefix)),
                5 | 6 => (
                    low_b.contains("increased light radius"),
                    Some(AffixSlot::Suffix),
                ),
                _ => (false, None),
            };
            let key = (i.min(j), i.max(j));
            if matches_b && seen.insert(key) {
                let _ = (raw_a, raw_b);
                pairs.push(HybridPairRef {
                    idx_a: *mi_a,
                    idx_b: *mi_b,
                    entry_a: None,
                    entry_b: None,
                    fallback_slot: slot_hint,
                });
            }
        }
    }
    pairs
}

fn first_stat_range_of(pool: &CraftPool, m: &CraftMod, stat_idx: usize) -> Option<(f64, f64)> {
    if let Some(ranges) = pool.mod_stat_ranges(m)
        && let Some(&(lo, hi)) = ranges.get(stat_idx)
    {
        let (a, b) = (f64::from(lo), f64::from(hi));
        return Some(if a <= b { (a, b) } else { (b, a) });
    }
    let st = m.stats.get(stat_idx)?;
    let rs = extract_template_ranges(st);
    let &(a, b) = rs.first()?;
    Some(if a <= b { (a, b) } else { (b, a) })
}

pub(super) fn first_stat_range_of_scaled(
    pool: &CraftPool,
    m: &CraftMod,
    stat_idx: usize,
    catalyst: Option<(u8, &str)>,
) -> Option<(f64, f64)> {
    let raw = first_stat_range_of(pool, m, stat_idx)?;
    if let Some((q, kind)) = catalyst
        && q > 0
        && mod_matches_catalyst(Some(pool), m, kind)
    {
        return Some(scale_range_for_catalyst(raw, q));
    }
    Some(raw)
}

#[inline]
pub(super) fn range_contains(r: (f64, f64), val: f64) -> bool {
    val >= r.0 - 0.05 && val <= r.1 + 0.05
}

#[inline]
pub(super) fn fits_slots(slots: &[AffixSlot], avail_p: u8, avail_s: u8) -> bool {
    let mut need_p = 0u8;
    let mut need_s = 0u8;
    for &s in slots {
        match s {
            AffixSlot::Prefix => need_p += 1,
            AffixSlot::Suffix => need_s += 1,
            _ => {}
        }
    }
    need_p <= avail_p && need_s <= avail_s
}

#[allow(clippy::too_many_arguments)]
fn estimate_overflow_bounds(
    pool: &CraftPool,
    overflow_mod: &ResolvedCraftMod,
    skel: &str,
    item_sublines: &[ItemSubline],
    tag_refs: &HashSet<&str>,
    ilvl: u8,
    rare_max_prefixes: u8,
    rare_max_suffixes: u8,
    catalyst: Option<(u8, &str)>,
) -> (Option<u8>, Option<AffixSlot>) {
    let fallback_slot = if overflow_mod.slot != AffixSlot::Unknown {
        Some(overflow_mod.slot)
    } else {
        None
    };
    let Some(overflow_val) = item_sublines
        .iter()
        .find(|e| e.mod_index == overflow_mod.index)
        .and_then(|e| e.first_num)
        .or_else(|| extract_rolled_numbers(&overflow_mod.line).first().copied())
    else {
        return (None, fallback_slot);
    };

    struct OverflowHybridCandidate {
        my_range: (f64, f64),
        level: u8,
        h_slot: AffixSlot,
        extra_partner: Option<(u8, AffixSlot)>,
        partner_slots: Vec<AffixSlot>,
        consumed_cross_slot: bool,
        is_three_plus: bool,
    }

    let mut standalones: Vec<((f64, f64), u8, AffixSlot)> = Vec::new();
    let mut hybrids: Vec<OverflowHybridCandidate> = Vec::new();
    let mut contributing_families: HashSet<HybridFamilyKey<'_>> = HashSet::new();

    if let Some((my_sid, idxs, _)) = pool.stat_skeleton_lookup(skel) {
        // Reuse precomputed `item_sublines` for partner mods (zero redundant skeleton/number parses!).
        let partner_entries: Vec<(usize, AffixSlot, Option<u32>, Option<f64>)> = item_sublines
            .iter()
            .filter(|e| e.mod_index != overflow_mod.index)
            .map(|e| (e.mod_index, e.slot, e.sid, e.first_num))
            .collect();
        let partner_sids: Vec<Option<u32>> = partner_entries.iter().map(|e| e.2).collect();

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
                    standalones.push((r, c.level, c_slot));
                }
            } else if c.stats.len() >= 2
                && let Some(m_sids) = pool.mod_stat_skel_ids(c)
                && m_sids.len() == c.stats.len()
                && let Some(my_idx) = m_sids.iter().position(|&s| s == my_sid)
                && all_other_sids_present(m_sids, &[my_idx], &[], &partner_sids)
                && let Some(my_range) = first_stat_range_of_scaled(pool, c, my_idx, catalyst)
            {
                contributing_families.insert(hybrid_family_key(pool, c));

                if c.stats.len() == 2 {
                    let other_idx = 1 - my_idx;
                    let other_sid = m_sids[other_idx];
                    let Some(other_range) =
                        first_stat_range_of_scaled(pool, c, other_idx, catalyst)
                    else {
                        continue;
                    };

                    let mut direct_partner_slots: Vec<AffixSlot> = Vec::new();
                    let mut partner_vals: Vec<(AffixSlot, f64)> = Vec::new();
                    for &(_, p_slot, p_sid, p_val) in &partner_entries {
                        if p_sid == Some(other_sid)
                            && let Some(v) = p_val
                        {
                            if range_contains(other_range, v)
                                && !direct_partner_slots.contains(&p_slot)
                            {
                                direct_partner_slots.push(p_slot);
                            }
                            partner_vals.push((p_slot, v));
                        }
                    }
                    for p_slot in direct_partner_slots {
                        hybrids.push(OverflowHybridCandidate {
                            my_range,
                            level: c.level,
                            h_slot: c_slot,
                            extra_partner: None,
                            partner_slots: vec![p_slot],
                            consumed_cross_slot: p_slot != c_slot,
                            is_three_plus: false,
                        });
                    }
                    // R02-04: Also allow partner to fit `other_range + standalone_partner_range`!
                    let other_skel = normalize_stat_skeleton(&c.stats[other_idx]);
                    if !partner_vals.is_empty()
                        && let Some((_, p_idxs, _)) = pool.stat_skeleton_lookup(&other_skel)
                    {
                        for &pidx in p_idxs {
                            let sp = &pool.mods[pidx as usize];
                            if sp.pool != ModPoolKind::Item
                                || sp.stats.len() != 1
                                || !pool.is_mod_eligible(sp, tag_refs)
                                || (ilvl > 0 && sp.level > ilvl)
                            {
                                continue;
                            }
                            if let Some(sp_r) = first_stat_range_of_scaled(pool, sp, 0, catalyst) {
                                let mut matched_p_slots: Vec<AffixSlot> = Vec::new();
                                for &(p_slot, v) in &partner_vals {
                                    if range_contains(
                                        (other_range.0 + sp_r.0, other_range.1 + sp_r.1),
                                        v,
                                    ) && !matched_p_slots.contains(&p_slot)
                                    {
                                        matched_p_slots.push(p_slot);
                                    }
                                }
                                if !matched_p_slots.is_empty() {
                                    hybrids.push(OverflowHybridCandidate {
                                        my_range,
                                        level: c.level,
                                        h_slot: c_slot,
                                        extra_partner: Some((sp.level, pool.mod_slot(sp))),
                                        partner_slots: matched_p_slots,
                                        consumed_cross_slot: false,
                                        is_three_plus: false,
                                    });
                                }
                            }
                        }
                    }
                } else {
                    // 3+ stat hybrid (e.g., 18 dual-defence `LocalIncreased*AndBase` hybrids):
                    // all sibling stat skeletons are verified present on the item.
                    let mut sib_slots: Vec<AffixSlot> = Vec::new();
                    let mut any_cross = false;
                    for (k, &sib_sid) in m_sids.iter().enumerate() {
                        if k == my_idx {
                            continue;
                        }
                        for &(_, p_slot, p_sid, _) in &partner_entries {
                            if p_sid == Some(sib_sid) {
                                if !sib_slots.contains(&p_slot) {
                                    sib_slots.push(p_slot);
                                }
                                if p_slot != c_slot {
                                    any_cross = true;
                                }
                            }
                        }
                    }
                    hybrids.push(OverflowHybridCandidate {
                        my_range,
                        level: c.level,
                        h_slot: c_slot,
                        extra_partner: None,
                        partner_slots: sib_slots,
                        consumed_cross_slot: any_cross,
                        is_three_plus: true,
                    });
                }
            }
        }
    }

    let mut min_lv: Option<u8> = None;
    let mut inv_p = false;
    let mut inv_s = false;
    let mut any_cross_slot_consumed = false;
    let mut any_three_plus = false;
    let mut matched_any = false;
    let total_cap = rare_max_prefixes.saturating_add(rare_max_suffixes);

    let fold_slot = |slot: AffixSlot, inv_p: &mut bool, inv_s: &mut bool| match slot {
        AffixSlot::Prefix => *inv_p = true,
        AffixSlot::Suffix => *inv_s = true,
        _ => {
            *inv_p = true;
            *inv_s = true;
        }
    };

    for &(sr, sl, s_slot) in &standalones {
        for h in &hybrids {
            if range_contains((sr.0 + h.my_range.0, sr.1 + h.my_range.1), overflow_val) {
                let mut comb_min = sl.min(h.level);
                let mut slots_used = [s_slot, h.h_slot, AffixSlot::Unknown];
                let mut n_slots = 2usize;
                if let Some((plv, pslot)) = h.extra_partner {
                    comb_min = comb_min.min(plv);
                    slots_used[2] = pslot;
                    n_slots = 3;
                }
                if total_cap > 0
                    && !fits_slots(&slots_used[..n_slots], rare_max_prefixes, rare_max_suffixes)
                {
                    continue;
                }
                matched_any = true;
                min_lv = Some(min_lv.map_or(comb_min, |cur| cur.min(comb_min)));
                for &sl_u in &slots_used[..n_slots] {
                    fold_slot(sl_u, &mut inv_p, &mut inv_s);
                }
                for &ps in &h.partner_slots {
                    fold_slot(ps, &mut inv_p, &mut inv_s);
                }
                if h.consumed_cross_slot {
                    any_cross_slot_consumed = true;
                }
                if h.is_three_plus {
                    any_three_plus = true;
                }
            }
        }
    }

    let multi_family = contributing_families.len() >= 2;
    if multi_family || (!matched_any && !hybrids.is_empty()) {
        for h in &hybrids {
            fold_slot(h.h_slot, &mut inv_p, &mut inv_s);
            if let Some((_, pslot)) = h.extra_partner {
                fold_slot(pslot, &mut inv_p, &mut inv_s);
            }
            for &ps in &h.partner_slots {
                fold_slot(ps, &mut inv_p, &mut inv_s);
            }
            if h.is_three_plus {
                any_three_plus = true;
            }
        }
    }

    if any_cross_slot_consumed || any_three_plus || multi_family {
        min_lv = None;
    }

    let resolved_slot = match (inv_p, inv_s) {
        (true, false) => Some(AffixSlot::Prefix),
        (false, true) => Some(AffixSlot::Suffix),
        (true, true) => None,
        (false, false) => fallback_slot,
    };
    (min_lv, resolved_slot)
}
