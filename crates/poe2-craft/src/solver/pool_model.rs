use std::collections::{BTreeMap, HashMap, HashSet};

use crate::data::{
    AffixSlot, CraftBase, CraftPool, EssenceResolver, EssenceTier, ModPoolKind,
    ResolvedEssenceOutcome,
};
use crate::item_state::CraftItemState;
use crate::weights::{ALPHA_MID, WeightProvenance, WeightTable, normalize_base_bucket};

use super::types::{CraftTargetSpec, MAX_TARGETS, SideCutoffs, compute_side_cutoffs_from_specs};

// ===========================================================================
// Precomputed Pool Statistics & CSR MDP Graph
// ===========================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum FloorBucket {
    None,
    F35,
    F40,
    F44,
    F50,
    F70,
}

impl FloorBucket {
    pub fn from_floor(floor: Option<u8>) -> Self {
        match floor {
            None => Self::None,
            Some(35) => Self::F35,
            Some(40) => Self::F40,
            Some(44) => Self::F44,
            Some(50) => Self::F50,
            Some(70) => Self::F70,
            Some(_) => Self::None,
        }
    }

    pub fn level(self) -> Option<u8> {
        match self {
            Self::None => None,
            Self::F35 => Some(35),
            Self::F40 => Some(40),
            Self::F44 => Some(44),
            Self::F50 => Some(50),
            Self::F70 => Some(70),
        }
    }

    #[inline]
    pub(crate) const fn idx(self) -> usize {
        match self {
            Self::None => 0,
            Self::F35 => 1,
            Self::F40 => 2,
            Self::F44 => 3,
            Self::F50 => 4,
            Self::F70 => 5,
        }
    }
}

#[inline]
const fn side_stats_idx(
    is_suffix: bool,
    include_veiled: bool,
    floor: FloorBucket,
    elock: u8,
) -> usize {
    let e = if elock > 2 { 2 } else { elock as usize };
    (is_suffix as usize) * 36 + (include_veiled as usize) * 18 + floor.idx() * 3 + e
}

#[derive(Debug, Clone)]
pub(super) struct SideRollStats {
    pub(super) total_w: f64,
    pub(super) target_hit_w: [f64; MAX_TARGETS],
    /// Weight of non-qualifying lower tiers of target `i`'s group with `level < l_min`.
    pub(super) target_low_below_w: [f64; MAX_TARGETS],
    /// Weight of non-qualifying lower tiers of target `i`'s group with `level >= l_min`.
    pub(super) target_low_above_w: [f64; MAX_TARGETS],
    pub(super) junk_low_w: f64,
    pub(super) junk_high_w: f64,
    /// Junk mods that add a dynamic negative tag blocking an unhit target element.
    pub(super) wrong_elem_low_w: f64,
    pub(super) wrong_elem_high_w: f64,
    /// Expected weight removed when one random pure (non-wrong-elem) junk group is on this side.
    pub(super) avg_junk_group_w: f64,
    /// Number of distinct pure (non-wrong-elem) junk groups available on this side.
    pub(super) junk_group_count: u8,
    /// Max rollable level of each pure junk group that has a tier `>= l_min` (for Pigeonhole Whittle math).
    pub(super) high_junk_group_max_lvls: Vec<u8>,
    /// Sorted `(level, prob)` PMF of `junk_low` mods (`level < l_min`) for exact cross-side min-iLvl Whittle math.
    pub(super) low_level_pmf: Vec<(u8, f64)>,
    /// Sorted `(level, prob)` PMF of `junk_high` mods (`level >= l_min`) for exact Erasure / high-Whittle math.
    pub(super) high_level_pmf: Vec<(u8, f64)>,
    /// Provenance of random rolls on this side.
    pub(super) provenance: WeightProvenance,
    /// Unveil group weights `(group_total_w, target_hit_w_per_target, is_low_w, is_high_w)` for Plackett-Luce 3-draw.
    pub(super) unveil_groups: Vec<UnveilGroupStat>,
}

#[derive(Debug, Clone)]
pub(super) struct UnveilGroupStat {
    pub(super) total_w: f64,
    /// If this group belongs to target `i`, `(i, hit_w_in_group)`.
    pub(super) target: Option<(usize, f64)>,
    pub(super) low_w: f64,
    pub(super) high_w: f64,
    pub(super) wrong_elem: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct ResolvedEssenceEntry {
    pub essence_id: String,
    pub tier: EssenceTier,
    pub target_idx: usize,
    pub target_slot: AffixSlot,
    /// `1.0` for deterministic single-mod essences; `matching/total` for `AttributeChoice`.
    pub hit_prob: f64,
    /// Level of the added mod (used for low/high junk classification on `AttributeChoice` miss).
    pub added_mod_ilvl: u8,
    /// Concrete `ModItem.lua` IDs granted (`len == 1` for GuaranteedMod, `>1` for AttributeChoice).
    pub mod_ids: Vec<String>,
}

/// Precomputed base-level pool tables shared by graph construction & Monte Carlo.
#[derive(Debug, Clone)]
pub struct BasePoolModel {
    pub item_type: String,
    pub base_name: String,
    pub ilvl: u8,
    pub is_flask_or_charm: bool,
    pub max_prefixes: u8,
    pub max_suffixes: u8,
    pub magic_max_prefixes: u8,
    pub magic_max_suffixes: u8,
    pub target_slots: Vec<AffixSlot>,
    /// 4-bit target masks for O(1) prefix/suffix/elem-blocker checks.
    pub(crate) target_prefix_mask: u8,
    pub(crate) target_suffix_mask: u8,
    pub(crate) target_elem_blocker_mask: u8,
    pub(crate) cutoffs: SideCutoffs,
    pub base_elem_lock: u8,
    pub target_elem_blockers: Vec<Vec<String>>,
    /// Bitmask of sides that can roll a wrong-element junk mod (`bit 0 = Prefix`, `bit 1 = Suffix`).
    pub wrong_elem_sides_mask: u8,
    /// Bitmask of targets `0..K` that actually have non-qualifying blocking mods with
    /// `l_min <= level < target_min_ilvl[i]` (i.e. able to sit inside `junk_*_high`).
    pub target_can_block_high_mask: u8,
    /// True if two targets mutually exclude each other via `added_tags` (e.g. Fire + Cold Spell Skills).
    pub mutually_exclusive_targets: bool,
    /// Flat 72-entry table indexed by `side_stats_idx(is_suffix, include_veiled, floor, elem_lock)`.
    side_stats: Vec<Option<SideRollStats>>,
    pub(crate) essences: Vec<ResolvedEssenceEntry>,
    pub overall_provenance: WeightProvenance,
    pub has_elem_lock_mechanics: bool,
    /// Shared `(mod_idx, tier_rank, w_mid)` list from clean-base `eligible_mods_for_item`
    /// reused by `ConcreteSimPool::build` to skip a redundant 4,160-mod scan + weight pass!
    pub(crate) cached_base_elig: Vec<(u32, u8, f64)>,
}

impl BasePoolModel {
    pub fn build(
        pool: &CraftPool,
        item: &CraftItemState,
        targets: &[CraftTargetSpec],
        weights: &WeightTable,
    ) -> Self {
        let k = targets.len().min(MAX_TARGETS);
        let active_targets = &targets[..k];
        let ilvl = if item.ilvl > 0 { item.ilvl } else { 82 };
        let low_type = item.item_type.to_ascii_lowercase();
        let is_jewel = low_type == "jewel";
        let is_flask = low_type.contains("flask");
        let is_charm = low_type.contains("charm");
        let is_flask_or_charm = is_flask || is_charm;
        let base_bucket = normalize_base_bucket(&item.item_type);

        // Clean base tags (without existing mods' dynamic added_tags) & exact Rare + Magic caps.
        let base_meta: Option<&CraftBase> = pool.find_base(&item.base_name);
        let mut extra_cap_lines: Vec<String> =
            Vec::with_capacity(item.runes.len() + item.enchant_lines.len());
        extra_cap_lines.extend(item.runes.iter().cloned());
        extra_cap_lines.extend(item.enchant_lines.iter().cloned());
        let (max_prefixes, max_suffixes) = pool.max_affix_caps_detailed(
            &item.base_name,
            &item.item_type,
            "Rare",
            &item.implicit_lines,
            &extra_cap_lines,
            item.corrupted,
        );
        let (magic_max_prefixes, magic_max_suffixes) = pool.max_affix_caps_detailed(
            &item.base_name,
            &item.item_type,
            "Magic",
            &item.implicit_lines,
            &extra_cap_lines,
            item.corrupted,
        );
        let base_tags_owned: HashSet<String> = if let Some(b) = base_meta {
            pool.base_tags_iter(b).map(str::to_string).collect()
        } else {
            let mut t = item.effective_tags.clone();
            for m in &item.explicit_mods {
                for at in &m.added_tags {
                    t.remove(at);
                }
            }
            t
        };
        let base_tag_refs: HashSet<&str> = base_tags_owned.iter().map(String::as_str).collect();

        // Collect all structurally eligible mods on the clean base (Item + Veiled, Jewel, Flask, or Charm).
        let query_pools: &[ModPoolKind] = if is_jewel {
            &[ModPoolKind::Jewel]
        } else if is_flask {
            &[ModPoolKind::Flask]
        } else if is_charm {
            &[ModPoolKind::Charm]
        } else {
            &[ModPoolKind::Item, ModPoolKind::Veiled]
        };
        let all_base_elig = pool.eligible_mods_for_item(
            &base_tag_refs,
            ilvl,
            query_pools,
            None,
            !is_jewel && !is_flask_or_charm,
        );

        // Precompute `(mod_idx, tier_rank, w_mid)` once so `ConcreteSimPool::build` skips the
        // second 4,160-mod scan and redundant `weights.mod_weight` calls!
        let mut cached_base_elig: Vec<(u32, u8, f64)> = Vec::with_capacity(all_base_elig.len());
        let mut cached_w_mid: Vec<f64> = Vec::with_capacity(all_base_elig.len());
        let mut cached_prov: Vec<WeightProvenance> = Vec::with_capacity(all_base_elig.len());
        for em in &all_base_elig {
            let (w, prov) = weights.mod_weight(em, base_bucket, ALPHA_MID);
            cached_w_mid.push(w);
            cached_prov.push(prov);
            if let Some(midx) = pool.mod_index_of(em.mod_entry) {
                cached_base_elig.push((midx as u32, em.tier_rank, w));
            }
        }

        // Resolve exact target min_ilvl cutoffs & target element blocker tags!
        let mut resolved_ilvls = vec![0u8; k];
        let mut target_elem_blockers: Vec<Vec<String>> = vec![Vec::new(); k];
        let mut has_elem_lock_mechanics = false;

        for i in 0..k {
            let spec = &active_targets[i];
            let mut min_qual = u8::MAX;
            let mut blocker_set: HashSet<String> = HashSet::new();
            let mut saw_any_elig_for_spec = false;
            for em in &all_base_elig {
                if !em.mod_entry.group.eq_ignore_ascii_case(&spec.group) {
                    continue;
                }
                if spec.affix_type != AffixSlot::Unknown
                    && pool.mod_slot(em.mod_entry) != spec.affix_type
                {
                    continue;
                }
                saw_any_elig_for_spec = true;
                let tier_ok = spec.min_tier == 0 || em.tier_rank <= spec.min_tier;
                let lvl_ok = spec.min_ilvl == 0 || em.mod_entry.level >= spec.min_ilvl;
                if tier_ok && lvl_ok && em.mod_entry.level < min_qual {
                    min_qual = em.mod_entry.level;
                }
                // Detect any negative tag in ordered weight rules before the first positive match!
                for (key, is_pos) in pool.mod_weight_rules_iter(em.mod_entry) {
                    if !is_pos && key.starts_with("no_") {
                        blocker_set.insert(key.to_string());
                    } else if is_pos && base_tag_refs.contains(key) {
                        break;
                    }
                }
            }
            // Also scan pool.mods directly ONLY if base tags blocked the target completely (e.g. Withered Wand!).
            if blocker_set.is_empty() && !saw_any_elig_for_spec {
                for m in pool.mods_in_group(&spec.group) {
                    if spec.affix_type != AffixSlot::Unknown && pool.mod_slot(m) != spec.affix_type
                    {
                        continue;
                    }
                    for (key, is_pos) in pool.mod_weight_rules_iter(m) {
                        if !is_pos && key.starts_with("no_") {
                            blocker_set.insert(key.to_string());
                        }
                    }
                }
            }
            if !blocker_set.is_empty() {
                has_elem_lock_mechanics = true;
            }
            target_elem_blockers[i] = blocker_set.into_iter().collect();
            target_elem_blockers[i].sort();

            if min_qual < u8::MAX {
                resolved_ilvls[i] = min_qual;
            } else if spec.min_ilvl > 0 {
                resolved_ilvls[i] = spec.min_ilvl;
            }
        }

        // Check if base itself permanently blocks a target element (e.g. Withered Wand blocks Fire!).
        let base_blocks_any = (0..k).any(|i| {
            target_elem_blockers[i]
                .iter()
                .any(|b| base_tags_owned.contains(b))
        });
        let base_elem_lock = if base_blocks_any { 2 } else { 0 };

        let cutoffs = compute_side_cutoffs_from_specs(active_targets, Some(&resolved_ilvls));

        // Detect mutually exclusive targets: if EVERY qualifying mod for target `i` adds a dynamic
        // negative tag that blocks target `j` (`j != i`), no item can ever hold both targets!
        let mut target_guaranteed_added: Vec<Option<HashSet<&str>>> = vec![None; k];
        for em in &all_base_elig {
            let m = em.mod_entry;
            let m_slot = pool.mod_slot(m);
            for i in 0..k {
                let spec = &active_targets[i];
                let explicit_ess_match = spec
                    .essence_mod_id
                    .as_deref()
                    .is_some_and(|want| want.eq_ignore_ascii_case(&m.id));
                if !explicit_ess_match {
                    if !m.group.eq_ignore_ascii_case(&spec.group) {
                        continue;
                    }
                    if spec.affix_type != AffixSlot::Unknown && m_slot != spec.affix_type {
                        continue;
                    }
                }
                let qualifies = explicit_ess_match
                    || (m.level >= cutoffs.target_min_ilvl[i]
                        && (spec.min_tier == 0
                            || em.tier_rank <= spec.min_tier
                            || spec.min_ilvl > 0));
                if !qualifies {
                    continue;
                }
                let tags_of_m: HashSet<&str> = pool.mod_added_tags_iter(m).collect();
                match &mut target_guaranteed_added[i] {
                    None => target_guaranteed_added[i] = Some(tags_of_m),
                    Some(inter) => inter.retain(|t| tags_of_m.contains(t)),
                }
            }
        }
        let mut mutually_exclusive_targets = false;
        'mutex_check: for (i, added_opt) in target_guaranteed_added.iter().enumerate().take(k) {
            if let Some(added_i) = added_opt
                && !added_i.is_empty()
            {
                for (j, blockers_j) in target_elem_blockers.iter().enumerate().take(k) {
                    if i == j {
                        continue;
                    }
                    if blockers_j.iter().any(|blk| added_i.contains(blk.as_str())) {
                        mutually_exclusive_targets = true;
                        break 'mutex_check;
                    }
                }
            }
        }

        let target_slots: Vec<AffixSlot> = active_targets
            .iter()
            .map(|t| {
                if t.affix_type == AffixSlot::Unknown {
                    AffixSlot::Prefix
                } else {
                    t.affix_type
                }
            })
            .collect();
        let mut target_prefix_mask = 0u8;
        let mut target_suffix_mask = 0u8;
        let mut target_elem_blocker_mask = 0u8;
        for i in 0..k {
            if target_slots[i] == AffixSlot::Prefix {
                target_prefix_mask |= 1u8 << i;
            } else {
                target_suffix_mask |= 1u8 << i;
            }
            if !target_elem_blockers[i].is_empty() {
                target_elem_blocker_mask |= 1u8 << i;
            }
        }

        // Collect all dynamic blocker tags relevant to targets.
        let all_target_blockers: HashSet<&str> = target_elem_blockers
            .iter()
            .flat_map(|v| v.iter().map(String::as_str))
            .collect();

        // Build side stats for every `(is_suffix, include_veiled, floor, elem_lock)` using a
        // single-pass `PreparedSideMod` per `(include_veiled, is_suffix)` (eliminating redundant
        // per-floor HashMap/sort/HashSet builds and per-(floor, elock) target/tag scans!).
        let floors = [
            FloorBucket::None,
            FloorBucket::F35,
            FloorBucket::F40,
            FloorBucket::F44,
            FloorBucket::F50,
            FloorBucket::F70,
        ];
        let elem_states: &[u8] = if has_elem_lock_mechanics {
            &[0, 1, 2]
        } else {
            &[0]
        };

        let mut side_stats: Vec<Option<SideRollStats>> = vec![None; 72];
        let mut overall_prov = WeightProvenance::Deterministic;
        let mut wrong_elem_sides_mask: u8 = 0;
        let mut target_can_block_high_mask: u8 = 0;

        for &include_veiled in &[false, true] {
            if include_veiled && (is_jewel || is_flask_or_charm) {
                continue;
            }
            for &is_suffix in &[false, true] {
                let slot = if is_suffix {
                    AffixSlot::Suffix
                } else {
                    AffixSlot::Prefix
                };

                // Pass 1: compute max rollable level per `(pool, group)` on this side once.
                let mut gmax_by_pool_group: HashMap<(ModPoolKind, &str), u8> =
                    HashMap::with_capacity(64);
                for em in &all_base_elig {
                    let m = em.mod_entry;
                    if pool.mod_slot(m) != slot
                        || (!include_veiled && m.pool == ModPoolKind::Veiled)
                        || m.level > ilvl
                    {
                        continue;
                    }
                    let e = gmax_by_pool_group
                        .entry((m.pool, m.group.as_str()))
                        .or_insert(0);
                    if m.level > *e {
                        *e = m.level;
                    }
                }

                // Pass 2: build compact `PreparedSideMod` once per `(include_veiled, is_suffix)`.
                let mut prepared_side: Vec<PreparedSideMod<'_>> =
                    Vec::with_capacity(all_base_elig.len() / 2 + 16);
                for (idx, em) in all_base_elig.iter().enumerate() {
                    let m = em.mod_entry;
                    if pool.mod_slot(m) != slot
                        || (!include_veiled && m.pool == ModPoolKind::Veiled)
                        || m.level > ilvl
                    {
                        continue;
                    }
                    let w = cached_w_mid[idx];
                    if !w.is_finite() || w <= 0.0 {
                        continue;
                    }
                    let prov = cached_prov[idx];
                    let group_max_level = gmax_by_pool_group
                        .get(&(m.pool, m.group.as_str()))
                        .copied()
                        .unwrap_or(m.level);

                    let mut matched_target: Option<u8> = None;
                    let mut qualifies = false;
                    for (i, target) in active_targets.iter().enumerate().take(k) {
                        let explicit_ess_match = target
                            .essence_mod_id
                            .as_deref()
                            .is_some_and(|want| want.eq_ignore_ascii_case(&m.id));
                        if explicit_ess_match
                            || ((target.affix_type == AffixSlot::Unknown
                                || target.affix_type == slot)
                                && m.group.eq_ignore_ascii_case(&target.group))
                        {
                            matched_target = Some(i as u8);
                            qualifies = explicit_ess_match
                                || (m.level >= cutoffs.target_min_ilvl[i]
                                    && (target.min_tier == 0
                                        || em.tier_rank <= target.min_tier
                                        || target.min_ilvl > 0));
                            break;
                        }
                    }
                    let is_wrong_elem = matched_target.is_none()
                        && !all_target_blockers.is_empty()
                        && pool
                            .mod_added_tags_iter(m)
                            .any(|t| all_target_blockers.contains(t));
                    let gkey = if m.group.is_empty() {
                        m.id.as_str()
                    } else {
                        m.group.as_str()
                    };
                    prepared_side.push(PreparedSideMod {
                        w,
                        prov,
                        level: m.level,
                        group_max_level,
                        gkey,
                        matched_target,
                        qualifies,
                        is_wrong_elem,
                        is_low: m.level < cutoffs.l_min,
                    });
                }

                for &floor_b in &floors {
                    // Only F40 & None are relevant for veiled/bone; all floors for item.
                    if include_veiled && !matches!(floor_b, FloorBucket::None | FloorBucket::F40) {
                        continue;
                    }
                    let floor_lvl = floor_b.level();
                    let need_whittle_pmfs = !include_veiled && floor_b == FloorBucket::None;
                    for &elock in elem_states {
                        let stats = build_side_roll_stats(
                            &prepared_side,
                            floor_lvl,
                            elock,
                            include_veiled,
                            need_whittle_pmfs,
                            target_elem_blocker_mask,
                        );
                        if !include_veiled && floor_b == FloorBucket::None && elock == 0 {
                            overall_prov = overall_prov.combine(stats.provenance);
                        }
                        if stats.wrong_elem_low_w + stats.wrong_elem_high_w > 0.0 {
                            wrong_elem_sides_mask |= if is_suffix { 2 } else { 1 };
                        }
                        for (i, &low_above) in stats.target_low_above_w.iter().enumerate().take(k) {
                            if low_above > 0.0 {
                                target_can_block_high_mask |= 1u8 << i;
                            }
                        }
                        side_stats[side_stats_idx(is_suffix, include_veiled, floor_b, elock)] =
                            Some(stats);
                    }
                }
            }
        }

        // Resolve applicable Essences for our `K` targets (never on Flasks or Charms)!
        let essences = if is_flask_or_charm {
            Vec::new()
        } else {
            resolve_target_essences(pool, base_meta, active_targets, &cutoffs, &target_slots)
        };

        Self {
            item_type: item.item_type.clone(),
            base_name: item.base_name.clone(),
            ilvl,
            is_flask_or_charm,
            max_prefixes,
            max_suffixes,
            magic_max_prefixes,
            magic_max_suffixes,
            target_slots,
            target_prefix_mask,
            target_suffix_mask,
            target_elem_blocker_mask,
            cutoffs,
            base_elem_lock,
            target_elem_blockers,
            wrong_elem_sides_mask,
            target_can_block_high_mask,
            mutually_exclusive_targets,
            side_stats,
            essences,
            overall_provenance: overall_prov,
            has_elem_lock_mechanics,
            cached_base_elig,
        }
    }

    #[inline]
    pub(super) fn get_side_stats(
        &self,
        slot: AffixSlot,
        include_veiled: bool,
        floor: FloorBucket,
        elem_lock: u8,
    ) -> Option<&SideRollStats> {
        let is_suffix = slot == AffixSlot::Suffix;
        let el = if self.has_elem_lock_mechanics {
            elem_lock
        } else {
            0
        };
        self.side_stats[side_stats_idx(is_suffix, include_veiled, floor, el)]
            .as_ref()
            .or_else(|| self.side_stats[side_stats_idx(is_suffix, false, floor, el)].as_ref())
    }

    /// O(1) rollability check: true if target `i` can roll natively on its target slot OR via any resolved Essence.
    pub(crate) fn is_target_rollable(&self, target_idx: usize) -> bool {
        if self
            .essences
            .iter()
            .any(|e| e.target_idx == target_idx && e.hit_prob > 0.0)
        {
            return true;
        }
        let el = if self.has_elem_lock_mechanics {
            self.base_elem_lock
        } else {
            0
        };
        let is_suffix = self
            .target_slots
            .get(target_idx)
            .copied()
            .is_some_and(|s| s == AffixSlot::Suffix);
        for &include_veiled in &[false, true] {
            for &floor in &[
                FloorBucket::None,
                FloorBucket::F35,
                FloorBucket::F40,
                FloorBucket::F44,
                FloorBucket::F50,
                FloorBucket::F70,
            ] {
                if let Some(st) =
                    self.side_stats[side_stats_idx(is_suffix, include_veiled, floor, el)].as_ref()
                    && st.target_hit_w[target_idx] > 0.0
                {
                    return true;
                }
            }
        }
        false
    }
}

struct PreparedSideMod<'a> {
    w: f64,
    prov: WeightProvenance,
    level: u8,
    group_max_level: u8,
    gkey: &'a str,
    matched_target: Option<u8>,
    qualifies: bool,
    is_wrong_elem: bool,
    is_low: bool,
}

fn build_side_roll_stats(
    prepared_side: &[PreparedSideMod<'_>],
    floor_lvl: Option<u8>,
    elem_lock: u8,
    need_unveil: bool,
    need_whittle_pmfs: bool,
    target_elem_blocker_mask: u8,
) -> SideRollStats {
    let mut total_w = 0.0f64;
    let mut target_hit_w = [0.0f64; MAX_TARGETS];
    let mut target_low_below_w = [0.0f64; MAX_TARGETS];
    let mut target_low_above_w = [0.0f64; MAX_TARGETS];
    let mut junk_low_w = 0.0f64;
    let mut junk_high_w = 0.0f64;
    let mut wrong_elem_low_w = 0.0f64;
    let mut wrong_elem_high_w = 0.0f64;
    let mut uncal_w = 0.0f64;
    let mut any_target_uncal = false;

    let mut low_lvl_weights: BTreeMap<u8, f64> = BTreeMap::new();
    let mut high_lvl_weights: BTreeMap<u8, f64> = BTreeMap::new();
    let mut all_low_lvl_weights: BTreeMap<u8, f64> = BTreeMap::new();
    let mut all_high_lvl_weights: BTreeMap<u8, f64> = BTreeMap::new();
    let mut junk_group_weights: HashMap<&str, f64> = HashMap::new();
    let mut high_junk_group_max: HashMap<&str, u8> = HashMap::new();
    let mut unveil_map: HashMap<&str, UnveilGroupStat> = if need_unveil {
        HashMap::with_capacity(48)
    } else {
        HashMap::new()
    };

    for pm in prepared_side {
        if let Some(min_lvl) = floor_lvl
            && pm.level < min_lvl
            && pm.level != pm.group_max_level
        {
            continue;
        }

        if elem_lock == 2 {
            if let Some(ti_u8) = pm.matched_target
                && (target_elem_blocker_mask & (1u8 << ti_u8)) != 0
            {
                continue;
            }
        } else if elem_lock == 1 && pm.is_wrong_elem {
            continue;
        }

        let w = pm.w;
        total_w += w;
        if pm.prov == WeightProvenance::UnweightedRange {
            uncal_w += w;
        }

        let u_entry = if need_unveil {
            let e = unveil_map.entry(pm.gkey).or_insert(UnveilGroupStat {
                total_w: 0.0,
                target: None,
                low_w: 0.0,
                high_w: 0.0,
                wrong_elem: false,
            });
            e.total_w += w;
            if pm.is_wrong_elem {
                e.wrong_elem = true;
            }
            Some(e)
        } else {
            None
        };

        if let Some(ti_u8) = pm.matched_target {
            let ti = ti_u8 as usize;
            if pm.qualifies {
                target_hit_w[ti] += w;
                if pm.prov == WeightProvenance::UnweightedRange {
                    any_target_uncal = true;
                }
                if let Some(ue) = u_entry {
                    match ue.target {
                        Some((_, ref mut hw)) => *hw += w,
                        None => ue.target = Some((ti, w)),
                    }
                }
            } else if pm.is_low {
                target_low_below_w[ti] += w;
                if need_whittle_pmfs {
                    *all_low_lvl_weights.entry(pm.level).or_insert(0.0) += w;
                }
                if let Some(ue) = u_entry {
                    if ue.target.is_none() {
                        ue.target = Some((ti, 0.0));
                    }
                    ue.low_w += w;
                }
            } else {
                target_low_above_w[ti] += w;
                if need_whittle_pmfs {
                    *all_high_lvl_weights.entry(pm.level).or_insert(0.0) += w;
                }
                if let Some(ue) = u_entry {
                    if ue.target.is_none() {
                        ue.target = Some((ti, 0.0));
                    }
                    ue.high_w += w;
                }
            }
        } else {
            if !pm.is_wrong_elem {
                *junk_group_weights.entry(pm.gkey).or_insert(0.0) += w;
            }
            if pm.is_low {
                if need_whittle_pmfs {
                    *low_lvl_weights.entry(pm.level).or_insert(0.0) += w;
                    *all_low_lvl_weights.entry(pm.level).or_insert(0.0) += w;
                }
                if pm.is_wrong_elem {
                    wrong_elem_low_w += w;
                } else {
                    junk_low_w += w;
                }
                if let Some(ue) = u_entry {
                    ue.low_w += w;
                }
            } else {
                if need_whittle_pmfs {
                    *high_lvl_weights.entry(pm.level).or_insert(0.0) += w;
                    *all_high_lvl_weights.entry(pm.level).or_insert(0.0) += w;
                }
                if pm.is_wrong_elem {
                    wrong_elem_high_w += w;
                } else {
                    junk_high_w += w;
                    if need_whittle_pmfs {
                        let e = high_junk_group_max.entry(pm.gkey).or_insert(0);
                        if pm.level > *e {
                            *e = pm.level;
                        }
                    }
                }
                if let Some(ue) = u_entry {
                    ue.high_w += w;
                }
            }
        }
    }

    let mut sum_jg = 0.0f64;
    let mut sum_jg_sq = 0.0f64;
    for &gw in junk_group_weights.values() {
        sum_jg += gw;
        sum_jg_sq += gw * gw;
    }
    let avg_junk_group_w = if sum_jg > 0.0 {
        sum_jg_sq / sum_jg
    } else {
        0.0
    };
    let junk_group_count = junk_group_weights.len().min(u8::MAX as usize) as u8;
    let high_junk_group_max_lvls: Vec<u8> = if need_whittle_pmfs {
        high_junk_group_max.into_values().collect()
    } else {
        Vec::new()
    };

    let low_level_pmf: Vec<(u8, f64)> = if need_whittle_pmfs {
        let chosen = if low_lvl_weights.is_empty() {
            all_low_lvl_weights
        } else {
            low_lvl_weights
        };
        let low_sum: f64 = chosen.values().sum();
        if low_sum > 0.0 {
            chosen
                .into_iter()
                .map(|(lvl, w)| (lvl, w / low_sum))
                .collect()
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };
    let high_level_pmf: Vec<(u8, f64)> = if need_whittle_pmfs {
        let chosen = if high_lvl_weights.is_empty() {
            all_high_lvl_weights
        } else {
            high_lvl_weights
        };
        let high_sum: f64 = chosen.values().sum();
        if high_sum > 0.0 {
            chosen
                .into_iter()
                .map(|(lvl, w)| (lvl, w / high_sum))
                .collect()
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };

    let provenance = if total_w <= 0.0 {
        WeightProvenance::Deterministic
    } else if !any_target_uncal && (uncal_w / total_w) < 0.25 {
        WeightProvenance::CalibratedEst
    } else {
        WeightProvenance::UnweightedRange
    };

    let mut unveil_groups: Vec<UnveilGroupStat> = if need_unveil {
        let mut ug: Vec<UnveilGroupStat> = unveil_map.into_values().collect();
        ug.sort_by(|a, b| b.total_w.total_cmp(&a.total_w));
        ug
    } else {
        Vec::new()
    };
    unveil_groups.shrink_to_fit();

    SideRollStats {
        total_w,
        target_hit_w,
        target_low_below_w,
        target_low_above_w,
        junk_low_w,
        junk_high_w,
        wrong_elem_low_w,
        wrong_elem_high_w,
        avg_junk_group_w,
        junk_group_count,
        high_junk_group_max_lvls,
        low_level_pmf,
        high_level_pmf,
        provenance,
        unveil_groups,
    }
}

fn resolve_target_essences(
    pool: &CraftPool,
    base_meta: Option<&CraftBase>,
    targets: &[CraftTargetSpec],
    cutoffs: &SideCutoffs,
    target_slots: &[AffixSlot],
) -> Vec<ResolvedEssenceEntry> {
    let Some(base) = base_meta else {
        return Vec::new();
    };
    let k = targets.len().min(MAX_TARGETS);
    let mut out: Vec<(u8, ResolvedEssenceEntry)> = Vec::new();

    for ess in &pool.essences {
        let tier = ess.tier_enum();
        if !tier.is_magic_only() && !tier.is_rare_only() {
            continue;
        }
        let Some(outcome) = EssenceResolver::resolve_with_pool(ess, base, pool) else {
            continue;
        };
        let mids: Vec<String> = match outcome {
            ResolvedEssenceOutcome::GuaranteedMod(mid) => vec![mid],
            ResolvedEssenceOutcome::AttributeChoice(ms) => ms,
            ResolvedEssenceOutcome::MarkOfTheAbyssalLord => continue,
        };
        if mids.is_empty() {
            continue;
        }

        for i in 0..k {
            let spec = &targets[i];
            let mut matching = 0usize;
            let mut mod_lvl = 60u8;
            let mut mod_slot = target_slots[i];

            for mid in &mids {
                let explicit_id_match = spec
                    .essence_mod_id
                    .as_deref()
                    .is_some_and(|want| want.eq_ignore_ascii_case(mid));
                if let Some(cm) = pool.find_mod(mid) {
                    mod_lvl = cm.level;
                    mod_slot = cm.slot();
                    if explicit_id_match
                        || (cm.group.eq_ignore_ascii_case(&spec.group)
                            && cm.level >= cutoffs.target_min_ilvl[i]
                            && (spec.affix_type == AffixSlot::Unknown
                                || cm.slot() == spec.affix_type))
                    {
                        matching += 1;
                    }
                } else if explicit_id_match {
                    matching += 1;
                }
            }

            if matching == 0 {
                continue;
            }
            let hit_prob = (matching as f64) / (mids.len() as f64);
            let entry = ResolvedEssenceEntry {
                essence_id: ess.id.clone(),
                tier,
                target_idx: i,
                target_slot: mod_slot,
                hit_prob,
                added_mod_ilvl: mod_lvl,
                mod_ids: mids.clone(),
            };
            out.push((ess.tier_level, entry));
        }
    }

    // Deterministic ordering: target_idx, magic-first, higher hit_prob first, lower tier_level, id.
    out.sort_by(|a, b| {
        a.1.target_idx
            .cmp(&b.1.target_idx)
            .then_with(|| a.1.tier.is_rare_only().cmp(&b.1.tier.is_rare_only()))
            .then_with(|| b.1.hit_prob.total_cmp(&a.1.hit_prob))
            .then_with(|| a.0.cmp(&b.0))
            .then_with(|| a.1.essence_id.cmp(&b.1.essence_id))
    });
    out.into_iter().map(|(_, e)| e).collect()
}
