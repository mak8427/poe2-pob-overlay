//! Craft M3 10,000-Trial Concrete-Pool Monte Carlo Verifier & Interactive Virtual Crafting Bench.
//!
//! Clean-room MIT PoE 2 1.0 implementation:
//! - `verify_policy_mc`: Runs a solved MDP policy directly on the exact un-abstracted
//!   concrete mod pool (`CraftDatabase` + exact ordered `weightKey` dynamic negative-tag
//!   blockers + exact mod iLvls + exact Max-Tier Retention + exact Plackett-Luce 3-draw
//!   unveil + exact 1/3 unrevealed-desecrated Fracture + exact integer SSF stock tracking)
//!   using deterministic `SplitMix64` (`10,000` trials in `< 5 ms` release!).
//! - `VirtualBenchState`: Interactive PoE 2 1.0 Virtual Crafting Bench + What-If Mod /
//!   Roll / Catalyst Editor with 50-step Undo stack, Reset, live Exalt cost ledger, and
//!   clean `to_pob_clipboard_text()` synthesis for instant PoB 2 `% DPS` / `% EHP` eval.

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::time::Instant;

use crate::craft::data::{
    AffixSlot, CraftBase, CraftMod, CraftPool, EssenceResolver, EssenceTier, ModPoolKind,
    ResolvedEssenceOutcome, is_mod_eligible_ordered,
};
use crate::craft::item_state::{CraftItemState, ItemRarity, ResolvedCraftMod};
use crate::craft::rules::{
    AbyssalBoneTier, ChaosOmens, CurrencyOrb, SideOmen, alchemy_affix_splits,
    chaos_add_possible_slots, chaos_removal_distribution, evaluate_fracturing_orb,
    filter_mods_with_floor_and_retention, orb_level_floor,
};
use crate::craft::solver::{
    CraftAbstractState, CraftPlanAction, FloorBucket, MAX_TARGETS, SSF_BASE_STOCK_KEY, SolveMode,
    SolvedCraftPolicy, action_cost_ex, concrete_mod_matches_target,
};
use crate::craft::wallet::{
    BudgetMode, WalletState, WalletValuationMode, canonicalize_currency_name,
};
use crate::craft::weights::{ALPHA_MID, WeightTable, normalize_base_bucket};
use crate::price::economy::EconomySnapshot;

/// Alias for `CraftPool` matching the Craft M3 virtual bench / simulator API.
pub type CraftDatabase = CraftPool;

const MAX_UNDO_STACK: usize = 50;
pub const MAX_STEP_LOG: usize = 100;
const MAX_MC_STEPS_PER_TRIAL: usize = 2_000;

// ===========================================================================
// Deterministic SplitMix64 PRNG
// ===========================================================================

/// Fast, deterministic, zero-dependency `SplitMix64` PRNG.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    pub fn new(seed: u64) -> Self {
        Self {
            state: if seed == 0 {
                0x9E37_79B9_7F4A_7C15
            } else {
                seed
            },
        }
    }

    #[inline]
    pub fn state(self) -> u64 {
        self.state
    }

    #[inline]
    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform `f64` strictly in `[0.0, 1.0)`.
    #[inline]
    pub fn next_f64(&mut self) -> f64 {
        ((self.next_u64() >> 11) as f64) * (1.0 / ((1u64 << 53) as f64))
    }

    #[inline]
    pub fn gen_range_usize(&mut self, bound: usize) -> usize {
        if bound <= 1 {
            return 0;
        }
        (self.next_u64() as usize) % bound
    }
}

// ===========================================================================
// Concrete-Pool 10,000-Trial Monte Carlo Verifier
// ===========================================================================

/// Ground-truth Concrete-Pool Monte Carlo verification report.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McVerificationReport {
    pub trials: usize,
    pub p10_ex: f64,
    pub p25_ex: f64,
    pub p50_ex: f64,
    pub p75_ex: f64,
    pub p90_ex: f64,
    pub mean_ex: f64,
    pub success_rate: f64,
    pub prob_within_budget: f64,
    pub abstract_ev_ex: f64,
    pub abstract_vs_concrete_gap_pct: f64,
    /// Automatically populated whenever `|mean_ex - abstract_ev_ex| / max(1.0, mean_ex) > 0.10`.
    pub gap_warning: Option<String>,
    pub avg_currency_used: Vec<(String, f64)>,
    pub elapsed_ms: f64,
}

/// Evaluates the abstract-vs-concrete EV gap percentage and auto-warning (`> 10%`).
pub fn evaluate_mc_gap_warning(mean_ex: f64, abstract_ev_ex: f64) -> (f64, Option<String>) {
    if !mean_ex.is_finite() || !abstract_ev_ex.is_finite() {
        return (
            0.0,
            Some("Could not compare abstract EV with concrete MC mean.".to_string()),
        );
    }
    let ratio = (mean_ex - abstract_ev_ex).abs() / mean_ex.max(1.0);
    let pct = ratio * 100.0;
    let warn = if ratio > 0.10 {
        Some(format!(
            "Concrete 10k simulation mean ({mean_ex:.1} Ex) differs from abstract MDP EV ({abstract_ev_ex:.1} Ex) by {pct:.1}% (>10%) — trust the concrete MC percentiles above."
        ))
    } else {
        None
    };
    (pct, warn)
}

#[derive(Debug, Clone)]
struct SimMod {
    group_id: u16,
    slot: AffixSlot,
    level: u8,
    weight: f64,
    /// `-1` for junk, or `0..K` if this concrete mod satisfies target `i`.
    target_idx: i8,
    /// Precomputed bitmask of targets `0..K` whose group this non-qualifying mod blocks!
    blocks_target_mask: u8,
    blocked_by_neg_mask: u32,
    adds_neg_mask: u32,
}

#[derive(Debug, Clone)]
struct FloorSlice {
    mod_indices: Vec<u16>,
    cdf: Vec<f64>,
    total_w: f64,
}

#[derive(Debug, Clone)]
struct ConcreteSimPool {
    mods: Vec<SimMod>,
    mod_id_to_sim_idx: HashMap<String, u16>,
    group_name_to_id: HashMap<String, u16>,
    num_groups: usize,
    base_neg_mask: u32,
    target_blocker_masks: [u32; MAX_TARGETS],
    /// `group_id` of each target `0..K` (`u16::MAX` if unknown) for exact `blocked_target_mask` projection.
    target_group_ids: [u16; MAX_TARGETS],
    target_slots: [AffixSlot; MAX_TARGETS],
    /// Flat 24-entry table indexed by `sim_slice_idx(is_suffix, include_veiled, floor)`.
    slices: Vec<Option<FloorSlice>>,
    max_p: u8,
    max_s: u8,
    k: usize,
    l_min: u8,
    has_elem_lock: bool,
    /// Pre-resolved concrete mod indices per `essence_id` -> `Vec<u16>`.
    essence_sim_mods: HashMap<String, Vec<u16>>,
    alchemy_splits: Vec<(u8, u8)>,
}

#[inline]
const fn sim_slice_idx(is_suffix: bool, include_veiled: bool, floor: FloorBucket) -> usize {
    (is_suffix as usize) * 12 + (include_veiled as usize) * 6 + floor.idx()
}

#[derive(Debug, Clone, Copy)]
struct SimModInst {
    group_id: u16,
    slot: AffixSlot,
    level: u8,
    target_idx: i8,
    blocks_target_mask: u8,
    is_fractured: bool,
    is_desecrated: bool,
    is_unrevealed_desec: bool,
    adds_neg_mask: u32,
}

#[derive(Debug, Clone, Copy)]
struct SimItem {
    rarity: u8,
    mods: [SimModInst; 8],
    len: u8,
}

impl SimItem {
    const fn empty(rarity: u8) -> Self {
        const EMPTY_MOD: SimModInst = SimModInst {
            group_id: u16::MAX,
            slot: AffixSlot::Unknown,
            level: 0,
            target_idx: -1,
            blocks_target_mask: 0,
            is_fractured: false,
            is_desecrated: false,
            is_unrevealed_desec: false,
            adds_neg_mask: 0,
        };
        Self {
            rarity,
            mods: [EMPTY_MOD; 8],
            len: 0,
        }
    }

    #[inline]
    fn push(&mut self, inst: SimModInst) {
        if (self.len as usize) < 8 {
            self.mods[self.len as usize] = inst;
            self.len += 1;
        }
    }

    #[inline]
    fn remove(&mut self, idx: usize) -> SimModInst {
        let removed = self.mods[idx];
        let last = (self.len as usize).saturating_sub(1);
        for i in idx..last {
            self.mods[i] = self.mods[i + 1];
        }
        self.len = last as u8;
        removed
    }

    #[inline]
    fn prefix_count(&self) -> u8 {
        let mut c = 0u8;
        for m in self.mods.iter().take(self.len as usize) {
            if m.slot == AffixSlot::Prefix {
                c += 1;
            }
        }
        c
    }

    #[inline]
    fn suffix_count(&self) -> u8 {
        let mut c = 0u8;
        for m in self.mods.iter().take(self.len as usize) {
            if m.slot == AffixSlot::Suffix {
                c += 1;
            }
        }
        c
    }

    #[inline]
    fn has_fractured(&self) -> bool {
        (0..(self.len as usize)).any(|i| self.mods[i].is_fractured)
    }

    #[inline]
    fn has_desecrated(&self) -> bool {
        (0..(self.len as usize)).any(|i| self.mods[i].is_desecrated || self.mods[i].is_unrevealed_desec)
    }

    #[inline]
    fn has_unrevealed_desecrated(&self) -> bool {
        (0..(self.len as usize)).any(|i| self.mods[i].is_unrevealed_desec)
    }

    #[inline]
    fn has_group(&self, gid: u16) -> bool {
        if gid == u16::MAX {
            return false;
        }
        (0..(self.len as usize)).any(|i| self.mods[i].group_id == gid)
    }

    #[inline]
    fn current_neg_mask(&self, base_neg_mask: u32) -> u32 {
        let mut mask = base_neg_mask;
        for m in self.mods.iter().take(self.len as usize) {
            mask |= m.adds_neg_mask;
        }
        mask
    }

    #[inline]
    fn target_mask(&self) -> u8 {
        let mut mask = 0u8;
        for m in self.mods.iter().take(self.len as usize) {
            let ti = m.target_idx;
            if ti >= 0 && !m.is_unrevealed_desec {
                mask |= 1u8 << (ti as u8);
            }
        }
        mask
    }

    #[inline]
    fn is_goal(&self, k: usize) -> bool {
        let goal_mask = if k == 0 { 0 } else { (1u8 << k.min(MAX_TARGETS)) - 1 };
        (self.target_mask() & goal_mask) == goal_mask
    }

    /// Zero-allocation exact projection of concrete `SimItem` to `CraftAbstractState`.
    fn project_abstract(self, sim_pool: &ConcreteSimPool) -> CraftAbstractState {
        let k = sim_pool.k;
        let mut target_mask = 0u8;
        let mut blocked_target_mask = 0u8;
        let mut frac_slot = 0u8;
        let mut desec_state = 0u8;
        let mut junk_p_low = 0u8;
        let mut junk_p_high = 0u8;
        let mut junk_s_low = 0u8;
        let mut junk_s_high = 0u8;

        for &m in self.mods.iter().take(self.len as usize) {
            if m.is_unrevealed_desec {
                if desec_state == 0 {
                    desec_state = if m.slot == AffixSlot::Suffix { 2 } else { 1 };
                }
                continue;
            }
            if m.target_idx >= 0 {
                let ti = m.target_idx as u8;
                target_mask |= 1u8 << ti;
                if m.is_fractured && frac_slot == 0 {
                    frac_slot = ti + 1;
                }
                if m.is_desecrated && desec_state == 0 {
                    desec_state = 3 + ti;
                }
                continue;
            }
            // Precomputed `blocks_target_mask` (zero inner loop per mod!)
            blocked_target_mask |= m.blocks_target_mask;
            let is_low = m.level < sim_pool.l_min;
            if m.is_fractured && frac_slot == 0 {
                frac_slot = if m.slot == AffixSlot::Suffix {
                    CraftAbstractState::frac_junk_s(k)
                } else {
                    CraftAbstractState::frac_junk_p(k)
                };
                continue;
            }
            if m.is_desecrated && desec_state == 0 {
                desec_state = match (m.slot, is_low) {
                    (AffixSlot::Suffix, true) => CraftAbstractState::desec_rev_junk_s_low(k),
                    (AffixSlot::Suffix, false) => CraftAbstractState::desec_rev_junk_s_high(k),
                    (_, true) => CraftAbstractState::desec_rev_junk_p_low(k),
                    (_, false) => CraftAbstractState::desec_rev_junk_p_high(k),
                };
                continue;
            }
            match (m.slot, is_low) {
                (AffixSlot::Prefix, true) => junk_p_low += 1,
                (AffixSlot::Prefix, false) => junk_p_high += 1,
                (AffixSlot::Suffix, true) => junk_s_low += 1,
                (AffixSlot::Suffix, false) => junk_s_high += 1,
                _ => {}
            }
        }

        let elem_lock = if sim_pool.has_elem_lock {
            let neg_mask = self.current_neg_mask(sim_pool.base_neg_mask);
            let mut wrong = false;
            let mut target_elem = false;
            for (i, &bmask) in sim_pool.target_blocker_masks.iter().enumerate().take(k) {
                if bmask == 0 {
                    continue;
                }
                if (target_mask & (1u8 << i)) != 0 {
                    target_elem = true;
                } else if (neg_mask & bmask) != 0 {
                    wrong = true;
                }
            }
            if wrong {
                2
            } else if target_elem {
                1
            } else {
                0
            }
        } else {
            0
        };

        CraftAbstractState {
            rarity: self.rarity,
            target_mask,
            frac_slot,
            desec_state,
            junk_p_low,
            junk_p_high,
            junk_s_low,
            junk_s_high,
            elem_lock,
            blocked_target_mask: blocked_target_mask & !target_mask,
        }
    }
}

impl ConcreteSimPool {
    fn build(
        policy: &SolvedCraftPolicy,
        item: &CraftItemState,
        db: &CraftDatabase,
        weights: &WeightTable,
    ) -> Self {
        let model = &policy.model;
        let k = policy.targets.len().min(MAX_TARGETS);
        let ilvl = model.ilvl;
        let is_jewel = item.item_type.eq_ignore_ascii_case("Jewel");
        let base_bucket = normalize_base_bucket(&item.item_type);
        let base_meta: Option<&CraftBase> = db.find_base(&item.base_name);

        let base_tags_owned: HashSet<String> = if let Some(b) = base_meta {
            b.tags.iter().cloned().collect()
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
        let query_pools: &[ModPoolKind] = if is_jewel {
            &[ModPoolKind::Jewel]
        } else {
            &[ModPoolKind::Item, ModPoolKind::Veiled]
        };
        let all_base_elig =
            db.eligible_mods_for_item(&base_tag_refs, ilvl, query_pools, None, !is_jewel);

        // Build dynamic negative-tag bit index (exact equivalence with ordered weightKey!)
        let mut neg_tag_index: HashMap<String, u32> = HashMap::new();
        let mut register_neg = |tag: &str| -> u32 {
            let len = neg_tag_index.len();
            if let Some(&bit) = neg_tag_index.get(tag) {
                return bit;
            }
            if len >= 32 {
                return 0;
            }
            let bit = 1u32 << (len as u32);
            neg_tag_index.insert(tag.to_string(), bit);
            bit
        };

        for em in &all_base_elig {
            for at in &em.mod_entry.added_tags {
                if at.starts_with("no_") {
                    register_neg(at);
                }
            }
        }
        for blist in &model.target_elem_blockers {
            for b in blist {
                register_neg(b);
            }
        }
        let mut base_neg_mask = 0u32;
        for t in &base_tags_owned {
            if let Some(&bit) = neg_tag_index.get(t) {
                base_neg_mask |= bit;
            }
        }
        let mut target_blocker_masks = [0u32; MAX_TARGETS];
        for i in 0..k {
            let mut mask = 0u32;
            for b in &model.target_elem_blockers[i] {
                if let Some(&bit) = neg_tag_index.get(b) {
                    mask |= bit;
                }
            }
            target_blocker_masks[i] = mask;
        }

        // Index all eligible mods + essence-only mods (weightVal = 0 on normal pool)
        let mut group_name_to_id: HashMap<String, u16> = HashMap::new();
        let mut get_gid = |group: &str, fallback_id: &str| -> u16 {
            let key = if group.is_empty() { fallback_id } else { group };
            let next_id = group_name_to_id.len() as u16;
            *group_name_to_id
                .entry(key.to_ascii_lowercase())
                .or_insert(next_id)
        };

        let mut mods: Vec<SimMod> = Vec::with_capacity(all_base_elig.len() + 16);
        let mut mod_id_to_sim_idx: HashMap<String, u16> = HashMap::with_capacity(all_base_elig.len());

        // Helper to compute exact `blocked_by_neg_mask` from ordered `weight_keys`
        let calc_blocked_mask = |m: &CraftMod, neg_map: &HashMap<String, u32>| -> u32 {
            let n = m.weight_keys.len().min(m.weight_vals.len());
            let mut bmask = 0u32;
            for i in 0..n {
                let key = &m.weight_keys[i];
                let val = m.weight_vals[i];
                if val == 0 {
                    if let Some(&bit) = neg_map.get(key) {
                        bmask |= bit;
                    }
                } else if base_tag_refs.contains(key.as_str()) {
                    // First positive static base tag reached; any negative tag AFTER this
                    // can never override the earlier positive match!
                    break;
                }
            }
            bmask
        };

        for em in &all_base_elig {
            let m = em.mod_entry;
            let gid = get_gid(&m.group, &m.id);
            let (w, _) = weights.mod_weight(em, base_bucket, ALPHA_MID);
            let mut target_idx = -1i8;
            for i in 0..k {
                let spec = &policy.targets[i];
                if m.group.eq_ignore_ascii_case(&spec.group)
                    && (spec.affix_type == AffixSlot::Unknown || m.slot() == spec.affix_type)
                    && m.level >= model.cutoffs.target_min_ilvl[i]
                    && (spec.min_tier == 0 || em.tier_rank <= spec.min_tier || spec.min_ilvl > 0)
                {
                    target_idx = i as i8;
                    break;
                }
            }
            let blocked_by_neg_mask = calc_blocked_mask(m, &neg_tag_index);
            let mut adds_neg_mask = 0u32;
            for at in &m.added_tags {
                if let Some(&bit) = neg_tag_index.get(at) {
                    adds_neg_mask |= bit;
                }
            }
            let mut blocks_target_mask = 0u8;
            if target_idx < 0 {
                for (i, spec) in policy.targets.iter().enumerate().take(k) {
                    if m.group.eq_ignore_ascii_case(&spec.group)
                        && (spec.affix_type == AffixSlot::Unknown || m.slot() == spec.affix_type)
                    {
                        blocks_target_mask |= 1u8 << i;
                    }
                }
            }
            let sim_idx = mods.len() as u16;
            mod_id_to_sim_idx.insert(m.id.clone(), sim_idx);
            mods.push(SimMod {
                group_id: gid,
                slot: m.slot(),
                level: m.level,
                weight: w.max(0.0),
                target_idx,
                blocks_target_mask,
                blocked_by_neg_mask,
                adds_neg_mask,
            });
        }

        // Also register Essence-only target mods (e.g., Perfect Essence mods with weightVal = 0)
        let mut essence_sim_mods: HashMap<String, Vec<u16>> = HashMap::new();
        for ess in &model.essences {
            let mut idxs = Vec::with_capacity(ess.mod_ids.len());
            for mid in &ess.mod_ids {
                if let Some(&existing_idx) = mod_id_to_sim_idx.get(mid) {
                    idxs.push(existing_idx);
                } else if let Some(cm) = db.find_mod(mid) {
                    let gid = get_gid(&cm.group, &cm.id);
                    let mut target_idx = -1i8;
                    for i in 0..k {
                        let spec = &policy.targets[i];
                        let id_match = spec
                            .essence_mod_id
                            .as_deref()
                            .is_some_and(|w| w.eq_ignore_ascii_case(mid));
                        if id_match
                            || (cm.group.eq_ignore_ascii_case(&spec.group)
                                && cm.level >= model.cutoffs.target_min_ilvl[i])
                        {
                            target_idx = i as i8;
                            break;
                        }
                    }
                    let mut adds_neg_mask = 0u32;
                    for at in &cm.added_tags {
                        if let Some(&bit) = neg_tag_index.get(at) {
                            adds_neg_mask |= bit;
                        }
                    }
                    let mut blocks_target_mask = 0u8;
                    if target_idx < 0 {
                        for (i, spec) in policy.targets.iter().enumerate().take(k) {
                            if cm.group.eq_ignore_ascii_case(&spec.group)
                                && (spec.affix_type == AffixSlot::Unknown
                                    || cm.slot() == spec.affix_type)
                            {
                                blocks_target_mask |= 1u8 << i;
                            }
                        }
                    }
                    let sim_idx = mods.len() as u16;
                    mod_id_to_sim_idx.insert(cm.id.clone(), sim_idx);
                    mods.push(SimMod {
                        group_id: gid,
                        slot: cm.slot(),
                        level: cm.level,
                        weight: 0.0,
                        target_idx,
                        blocks_target_mask,
                        blocked_by_neg_mask: 0,
                        adds_neg_mask,
                    });
                    idxs.push(sim_idx);
                }
            }
            essence_sim_mods.insert(ess.essence_id.clone(), idxs);
        }

        // Build pre-filtered CDF slices per `(is_suffix, include_veiled, floor)` WITH Max-Tier Retention!
        let floors = [
            FloorBucket::None,
            FloorBucket::F35,
            FloorBucket::F40,
            FloorBucket::F44,
            FloorBucket::F50,
            FloorBucket::F70,
        ];
        let mut slices: Vec<Option<FloorSlice>> = vec![None; 24];
        for &include_veiled in &[false, true] {
            if include_veiled && is_jewel {
                continue;
            }
            for &is_suffix in &[false, true] {
                let slot = if is_suffix {
                    AffixSlot::Suffix
                } else {
                    AffixSlot::Prefix
                };
                let raw_side: Vec<&CraftMod> = all_base_elig
                    .iter()
                    .filter(|em| {
                        em.mod_entry.slot() == slot
                            && (include_veiled || em.mod_entry.pool != ModPoolKind::Veiled)
                    })
                    .map(|em| em.mod_entry)
                    .collect();

                for &fb in &floors {
                    if include_veiled && !matches!(fb, FloorBucket::None | FloorBucket::F40) {
                        continue;
                    }
                    let retained = filter_mods_with_floor_and_retention(&raw_side, ilvl, fb.level());
                    let mut mod_indices = Vec::with_capacity(retained.len());
                    let mut cdf = Vec::with_capacity(retained.len());
                    let mut acc = 0.0f64;
                    for m in retained {
                        if let Some(&sidx) = mod_id_to_sim_idx.get(&m.id) {
                            let w = mods[sidx as usize].weight;
                            if w > 0.0 {
                                acc += w;
                                mod_indices.push(sidx);
                                cdf.push(acc);
                            }
                        }
                    }
                    slices[sim_slice_idx(is_suffix, include_veiled, fb)] = Some(FloorSlice {
                        mod_indices,
                        cdf,
                        total_w: acc,
                    });
                }
            }
        }

        let alchemy_splits = alchemy_affix_splits(model.max_prefixes, model.max_suffixes);
        let num_groups = group_name_to_id.len();
        let mut target_group_ids = [u16::MAX; MAX_TARGETS];
        let mut target_slots = [AffixSlot::Unknown; MAX_TARGETS];
        for i in 0..k {
            if let Some(&gid) = group_name_to_id.get(&policy.targets[i].group.to_ascii_lowercase()) {
                target_group_ids[i] = gid;
            }
            target_slots[i] = policy.targets[i].affix_type;
        }

        Self {
            mods,
            mod_id_to_sim_idx,
            group_name_to_id,
            num_groups,
            base_neg_mask,
            target_blocker_masks,
            target_group_ids,
            target_slots,
            slices,
            max_p: model.max_prefixes,
            max_s: model.max_suffixes,
            k,
            l_min: model.cutoffs.l_min,
            has_elem_lock: model.has_elem_lock_mechanics,
            essence_sim_mods,
            alchemy_splits,
        }
    }

    fn item_to_sim_item(&self, item: &CraftItemState, policy: &SolvedCraftPolicy) -> SimItem {
        let rarity = match item.rarity {
            ItemRarity::Normal => 0,
            ItemRarity::Magic => 1,
            _ => 2,
        };
        let mut si = SimItem::empty(rarity);
        for m in &item.explicit_mods {
            if m.is_unrevealed_desecrated {
                si.push(SimModInst {
                    group_id: u16::MAX,
                    slot: m.slot,
                    level: 0,
                    target_idx: -1,
                    blocks_target_mask: 0,
                    is_fractured: false,
                    is_desecrated: true,
                    is_unrevealed_desec: true,
                    adds_neg_mask: 0,
                });
                continue;
            }
            if let Some(ref mid) = m.mod_id
                && let Some(&sidx) = self.mod_id_to_sim_idx.get(mid)
            {
                let sm = &self.mods[sidx as usize];
                si.push(SimModInst {
                    group_id: sm.group_id,
                    slot: sm.slot,
                    level: sm.level,
                    target_idx: sm.target_idx,
                    blocks_target_mask: sm.blocks_target_mask,
                    is_fractured: m.is_fractured,
                    is_desecrated: m.is_desecrated,
                    is_unrevealed_desec: false,
                    adds_neg_mask: sm.adds_neg_mask,
                });
                continue;
            }
            // Fallback for custom/unindexed concrete mods
            let gid = self
                .group_name_to_id
                .get(&m.group.to_ascii_lowercase())
                .copied()
                .unwrap_or(u16::MAX);
            let mut target_idx = -1i8;
            for i in 0..self.k {
                if concrete_mod_matches_target(
                    m,
                    &policy.targets[i],
                    policy.model.cutoffs.target_min_ilvl[i],
                ) {
                    target_idx = i as i8;
                    break;
                }
            }
            let mut blocks_target_mask = 0u8;
            if target_idx < 0 && gid != u16::MAX {
                for i in 0..self.k {
                    if self.target_group_ids[i] == gid
                        && (self.target_slots[i] == AffixSlot::Unknown
                            || self.target_slots[i] == m.slot)
                    {
                        blocks_target_mask |= 1u8 << i;
                    }
                }
            }
            si.push(SimModInst {
                group_id: gid,
                slot: m.slot,
                level: m.tier_ilvl.unwrap_or(policy.model.ilvl),
                target_idx,
                blocks_target_mask,
                is_fractured: m.is_fractured,
                is_desecrated: m.is_desecrated,
                is_unrevealed_desec: false,
                adds_neg_mask: 0,
            });
        }
        si
    }

    /// Samples 1 concrete mod from `allowed_slots` at `floor` honoring group exclusion and
    /// exact ordered `weightKey` dynamic negative-tag bitmasks!
    fn sample_one_mod(
        &self,
        item: &SimItem,
        allow_p: bool,
        allow_s: bool,
        floor: FloorBucket,
        rng: &mut SplitMix64,
    ) -> Option<SimModInst> {
        let neg_mask = item.current_neg_mask(self.base_neg_mask);
        let slice_p = if allow_p {
            self.slices[sim_slice_idx(false, false, floor)].as_ref()
        } else {
            None
        };
        let slice_s = if allow_s {
            self.slices[sim_slice_idx(true, false, floor)].as_ref()
        } else {
            None
        };

        let wp = slice_p.map_or(0.0, |s| s.total_w);
        let ws = slice_s.map_or(0.0, |s| s.total_w);
        let wtot = wp + ws;
        if wtot <= 0.0 {
            return None;
        }

        // Fast rejection-sampling path (4 attempts, ~10 ns binary search!)
        for _ in 0..4 {
            let u = rng.next_f64() * wtot;
            let (sl, local_u) = if u < wp {
                (slice_p.unwrap(), u)
            } else {
                (slice_s.unwrap(), u - wp)
            };
            let pos = sl
                .cdf
                .partition_point(|&c| c < local_u)
                .min(sl.mod_indices.len().saturating_sub(1));
            let sm = &self.mods[sl.mod_indices[pos] as usize];
            if !item.has_group(sm.group_id) && (neg_mask & sm.blocked_by_neg_mask) == 0 {
                return Some(SimModInst {
                    group_id: sm.group_id,
                    slot: sm.slot,
                    level: sm.level,
                    target_idx: sm.target_idx,
                    blocks_target_mask: sm.blocks_target_mask,
                    is_fractured: false,
                    is_desecrated: false,
                    is_unrevealed_desec: false,
                    adds_neg_mask: sm.adds_neg_mask,
                });
            }
        }

        // Exact fallback linear scan over remaining valid mods (zero infinite-loop risk!)
        let mut avail_w = 0.0f64;
        for sl in [slice_p, slice_s].into_iter().flatten() {
            for &sidx in &sl.mod_indices {
                let sm = &self.mods[sidx as usize];
                if !item.has_group(sm.group_id) && (neg_mask & sm.blocked_by_neg_mask) == 0 {
                    avail_w += sm.weight;
                }
            }
        }
        if avail_w <= 0.0 {
            return None;
        }
        let mut pick = rng.next_f64() * avail_w;
        for sl in [slice_p, slice_s].into_iter().flatten() {
            for &sidx in &sl.mod_indices {
                let sm = &self.mods[sidx as usize];
                if !item.has_group(sm.group_id) && (neg_mask & sm.blocked_by_neg_mask) == 0 {
                    pick -= sm.weight;
                    if pick <= 0.0 {
                        return Some(SimModInst {
                            group_id: sm.group_id,
                            slot: sm.slot,
                            level: sm.level,
                            target_idx: sm.target_idx,
                            blocks_target_mask: sm.blocks_target_mask,
                            is_fractured: false,
                            is_desecrated: false,
                            is_unrevealed_desec: false,
                            adds_neg_mask: sm.adds_neg_mask,
                        });
                    }
                }
            }
        }
        None
    }

    /// Exact concrete Plackett-Luce 3-distinct-group unveil on `side` at `floor`
    /// (with optional `Abyssal Echoes` 1-time commit-or-discard reroll).
    fn sample_unveil_on_side(
        &self,
        item: &SimItem,
        side: AffixSlot,
        floor: FloorBucket,
        echoes: bool,
        rng: &mut SplitMix64,
    ) -> Option<SimModInst> {
        let is_suffix = side == AffixSlot::Suffix;
        let sl = self.slices[sim_slice_idx(is_suffix, true, floor)]
            .as_ref()
            .or_else(|| self.slices[sim_slice_idx(is_suffix, false, floor)].as_ref())?;
        let neg_mask = item.current_neg_mask(self.base_neg_mask);
        let cur_tmask = item.target_mask();

        let draw_batch_of_3 = |rng: &mut SplitMix64| -> ([Option<SimModInst>; 3], usize) {
            let mut chosen: [Option<SimModInst>; 3] = [None; 3];
            let mut chosen_gids: [u16; 3] = [u16::MAX; 3];
            let mut count = 0usize;

            for slot_i in 0..3 {
                // Fast rejection sampling over precomputed CDF (O(log N) binary search!)
                let mut fast_pick: Option<&SimMod> = None;
                if sl.total_w > 0.0 && !sl.mod_indices.is_empty() {
                    for _ in 0..4 {
                        let u = rng.next_f64() * sl.total_w;
                        let pos = sl
                            .cdf
                            .partition_point(|&c| c < u)
                            .min(sl.mod_indices.len() - 1);
                        let sm = &self.mods[sl.mod_indices[pos] as usize];
                        if !item.has_group(sm.group_id)
                            && (neg_mask & sm.blocked_by_neg_mask) == 0
                            && !chosen_gids[..slot_i].contains(&sm.group_id)
                        {
                            fast_pick = Some(sm);
                            break;
                        }
                    }
                }
                let picked = if let Some(sm) = fast_pick {
                    Some(sm)
                } else {
                    let mut avail_w = 0.0f64;
                    for &sidx in &sl.mod_indices {
                        let sm = &self.mods[sidx as usize];
                        if item.has_group(sm.group_id)
                            || (neg_mask & sm.blocked_by_neg_mask) != 0
                            || chosen_gids[..slot_i].contains(&sm.group_id)
                        {
                            continue;
                        }
                        avail_w += sm.weight;
                    }
                    if avail_w <= 0.0 {
                        break;
                    }
                    let mut pick = rng.next_f64() * avail_w;
                    let mut found = None;
                    for &sidx in &sl.mod_indices {
                        let sm = &self.mods[sidx as usize];
                        if item.has_group(sm.group_id)
                            || (neg_mask & sm.blocked_by_neg_mask) != 0
                            || chosen_gids[..slot_i].contains(&sm.group_id)
                        {
                            continue;
                        }
                        pick -= sm.weight;
                        if pick <= 0.0 {
                            found = Some(sm);
                            break;
                        }
                    }
                    found
                };
                if let Some(sm) = picked {
                    chosen_gids[slot_i] = sm.group_id;
                    chosen[slot_i] = Some(SimModInst {
                        group_id: sm.group_id,
                        slot: sm.slot,
                        level: sm.level,
                        target_idx: sm.target_idx,
                        blocks_target_mask: sm.blocks_target_mask,
                        is_fractured: false,
                        is_desecrated: true,
                        is_unrevealed_desec: false,
                        adds_neg_mask: sm.adds_neg_mask,
                    });
                    count += 1;
                }
            }
            (chosen, count)
        };

        let pick_best_from_batch = |batch: &[Option<SimModInst>; 3], cnt: usize| -> (Option<SimModInst>, bool) {
            // 1. Prefer any unhit target mod!
            for inst in batch.iter().take(cnt).flatten() {
                if inst.target_idx >= 0 && (cur_tmask & (1u8 << (inst.target_idx as u8))) == 0 {
                    return (Some(*inst), true);
                }
            }
            // 2. On a miss, a rational crafter NEVER picks a low-tier roll of an unhit target group
            //    if a non-blocking junk option is available (and picks the lowest-iLv junk option).
            let is_blocking_unhit_target = |m: &SimModInst| -> bool {
                if m.group_id == u16::MAX {
                    return false;
                }
                (0..self.k).any(|i| {
                    (cur_tmask & (1u8 << i)) == 0 && self.target_group_ids[i] == m.group_id
                })
            };
            let best_junk = batch
                .iter()
                .take(cnt)
                .flatten()
                .min_by_key(|m| (is_blocking_unhit_target(m), m.level))
                .copied();
            (best_junk, false)
        };

        let (batch1, cnt1) = draw_batch_of_3(rng);
        if cnt1 == 0 {
            return None;
        }
        let (choice1, hit1) = pick_best_from_batch(&batch1, cnt1);
        if hit1 || !echoes {
            return choice1;
        }
        // Omen of Abyssal Echoes: discard batch 1 completely and draw 3 fresh distinct groups!
        let (batch2, cnt2) = draw_batch_of_3(rng);
        if cnt2 == 0 {
            return choice1;
        }
        let (choice2, _) = pick_best_from_batch(&batch2, cnt2);
        choice2
    }
}

/// Applies `action` directly to the concrete `SimItem`. Returns `true` if applied legally.
fn apply_sim_action(
    item: &mut SimItem,
    action: &CraftPlanAction,
    sp: &ConcreteSimPool,
    rng: &mut SplitMix64,
) -> bool {
    let p_cnt = item.prefix_count();
    let s_cnt = item.suffix_count();
    let (cap_p, cap_s) = if item.rarity == 1 {
        (sp.max_p.min(1), sp.max_s.min(1))
    } else {
        (sp.max_p, sp.max_s)
    };
    let open_p = cap_p.saturating_sub(p_cnt);
    let open_s = cap_s.saturating_sub(s_cnt);

    match action {
        CraftPlanAction::RestartFreshBase => {
            *item = SimItem::empty(0);
            true
        }

        CraftPlanAction::Transmute
        | CraftPlanAction::GreaterTransmute
        | CraftPlanAction::PerfectTransmute => {
            if item.rarity != 0 {
                return false;
            }
            let floor = match action {
                CraftPlanAction::GreaterTransmute => FloorBucket::F44,
                CraftPlanAction::PerfectTransmute => FloorBucket::F70,
                _ => FloorBucket::None,
            };
            let Some(m) = sp.sample_one_mod(item, sp.max_p > 0, sp.max_s > 0, floor, rng) else {
                return false;
            };
            item.rarity = 1;
            item.push(m);
            true
        }

        CraftPlanAction::Augment
        | CraftPlanAction::GreaterAugment
        | CraftPlanAction::PerfectAugment => {
            if item.rarity != 1 || (open_p == 0 && open_s == 0) {
                return false;
            }
            let floor = match action {
                CraftPlanAction::GreaterAugment => FloorBucket::F44,
                CraftPlanAction::PerfectAugment => FloorBucket::F70,
                _ => FloorBucket::None,
            };
            let Some(m) = sp.sample_one_mod(item, open_p > 0, open_s > 0, floor, rng) else {
                return false;
            };
            item.push(m);
            true
        }

        CraftPlanAction::Regal | CraftPlanAction::GreaterRegal | CraftPlanAction::PerfectRegal => {
            if item.rarity != 1 {
                return false;
            }
            let floor = match action {
                CraftPlanAction::GreaterRegal => FloorBucket::F35,
                CraftPlanAction::PerfectRegal => FloorBucket::F50,
                _ => FloorBucket::None,
            };
            let rp = sp.max_p.saturating_sub(p_cnt);
            let rs = sp.max_s.saturating_sub(s_cnt);
            let Some(m) = sp.sample_one_mod(item, rp > 0, rs > 0, floor, rng) else {
                return false;
            };
            item.rarity = 2;
            item.push(m);
            true
        }

        CraftPlanAction::Alchemy => {
            if item.rarity != 0 || sp.alchemy_splits.is_empty() {
                return false;
            }
            let (np, ns) = sp.alchemy_splits[rng.gen_range_usize(sp.alchemy_splits.len())];
            item.rarity = 2;
            for _ in 0..np {
                if let Some(m) = sp.sample_one_mod(item, true, false, FloorBucket::None, rng) {
                    item.push(m);
                }
            }
            for _ in 0..ns {
                if let Some(m) = sp.sample_one_mod(item, false, true, FloorBucket::None, rng) {
                    item.push(m);
                }
            }
            true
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
            if item.rarity != 2 {
                return false;
            }
            let (allow_p, allow_s, floor) = match action {
                CraftPlanAction::Exalt | CraftPlanAction::LegacyHomogenisingExalt => {
                    (open_p > 0, open_s > 0, FloorBucket::None)
                }
                CraftPlanAction::GreaterExalt => (open_p > 0, open_s > 0, FloorBucket::F35),
                CraftPlanAction::PerfectExalt => (open_p > 0, open_s > 0, FloorBucket::F50),
                CraftPlanAction::ExaltSinistral => (open_p > 0, false, FloorBucket::None),
                CraftPlanAction::ExaltDextral => (false, open_s > 0, FloorBucket::None),
                CraftPlanAction::ExaltGreaterSinistral => (open_p > 0, false, FloorBucket::F35),
                CraftPlanAction::ExaltGreaterDextral => (false, open_s > 0, FloorBucket::F35),
                CraftPlanAction::ExaltPerfectSinistral => (open_p > 0, false, FloorBucket::F50),
                CraftPlanAction::ExaltPerfectDextral => (false, open_s > 0, FloorBucket::F50),
                _ => (false, false, FloorBucket::None),
            };
            if !allow_p && !allow_s {
                return false;
            }
            let Some(m) = sp.sample_one_mod(item, allow_p, allow_s, floor, rng) else {
                return false;
            };
            item.push(m);
            true
        }

        CraftPlanAction::Chaos
        | CraftPlanAction::GreaterChaos
        | CraftPlanAction::PerfectChaos
        | CraftPlanAction::WhittleChaos
        | CraftPlanAction::WhittleSinistralErasure
        | CraftPlanAction::WhittleDextralErasure => {
            if item.rarity != 2 {
                return false;
            }
            let (is_whittle, side_filter, floor) = match action {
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
            if is_whittle && item.has_unrevealed_desecrated() {
                return false;
            }
            let mut cand_idxs = [0usize; 8];
            let mut cand_cnt = 0usize;
            if is_whittle {
                let mut min_lvl = u8::MAX;
                for (i, &m) in item.mods.iter().enumerate().take(item.len as usize) {
                    if m.is_fractured || side_filter.is_some_and(|s| m.slot != s) {
                        continue;
                    }
                    if m.level < min_lvl {
                        min_lvl = m.level;
                        cand_idxs[0] = i;
                        cand_cnt = 1;
                    } else if m.level == min_lvl {
                        cand_idxs[cand_cnt] = i;
                        cand_cnt += 1;
                    }
                }
            } else {
                for (i, &m) in item.mods.iter().enumerate().take(item.len as usize) {
                    if m.is_fractured || side_filter.is_some_and(|s| m.slot != s) {
                        continue;
                    }
                    cand_idxs[cand_cnt] = i;
                    cand_cnt += 1;
                }
            }
            if cand_cnt == 0 {
                return false;
            }
            let rem_idx = cand_idxs[rng.gen_range_usize(cand_cnt)];
            item.remove(rem_idx);

            let np = item.prefix_count();
            let ns = item.suffix_count();
            let Some(m) = sp.sample_one_mod(item, np < sp.max_p, ns < sp.max_s, floor, rng) else {
                return false;
            };
            item.push(m);
            true
        }

        CraftPlanAction::Annul | CraftPlanAction::AnnulSinistral | CraftPlanAction::AnnulDextral => {
            if item.rarity == 0 {
                return false;
            }
            let side_filter = match action {
                CraftPlanAction::AnnulSinistral => Some(AffixSlot::Prefix),
                CraftPlanAction::AnnulDextral => Some(AffixSlot::Suffix),
                _ => None,
            };
            let mut cand = [0usize; 8];
            let mut cnt = 0usize;
            for (i, &m) in item.mods.iter().enumerate().take(item.len as usize) {
                if !m.is_fractured && side_filter.map(|s| m.slot == s).unwrap_or(true) {
                    cand[cnt] = i;
                    cnt += 1;
                }
            }
            if cnt == 0 {
                return false;
            }
            let rem_idx = cand[rng.gen_range_usize(cnt)];
            item.remove(rem_idx);
            true
        }

        CraftPlanAction::AnnulLight => {
            if item.rarity == 0 {
                return false;
            }
            for i in 0..(item.len as usize) {
                let m = item.mods[i];
                if (m.is_desecrated || m.is_unrevealed_desec) && !m.is_fractured {
                    item.remove(i);
                    return true;
                }
            }
            false
        }

        CraftPlanAction::EssenceMagic { essence_id, .. } => {
            if item.rarity != 1 {
                return false;
            }
            let Some(sidxs) = sp.essence_sim_mods.get(essence_id) else {
                return false;
            };
            if sidxs.is_empty() {
                return false;
            }
            let sm = &sp.mods[sidxs[rng.gen_range_usize(sidxs.len())] as usize];
            if item.has_group(sm.group_id) {
                return false;
            }
            if (sm.slot == AffixSlot::Prefix && p_cnt >= sp.max_p)
                || (sm.slot == AffixSlot::Suffix && s_cnt >= sp.max_s)
            {
                return false;
            }
            item.rarity = 2;
            item.push(SimModInst {
                group_id: sm.group_id,
                slot: sm.slot,
                level: sm.level,
                target_idx: sm.target_idx,
                blocks_target_mask: sm.blocks_target_mask,
                is_fractured: false,
                is_desecrated: false,
                is_unrevealed_desec: false,
                adds_neg_mask: sm.adds_neg_mask,
            });
            true
        }

        CraftPlanAction::PerfectEssence {
            essence_id,
            crystallisation,
            ..
        } => {
            if item.rarity != 2 {
                return false;
            }
            let Some(sidxs) = sp.essence_sim_mods.get(essence_id) else {
                return false;
            };
            if sidxs.is_empty() {
                return false;
            }
            let sm = &sp.mods[sidxs[rng.gen_range_usize(sidxs.len())] as usize];
            let target_open = if sm.slot == AffixSlot::Prefix {
                open_p > 0
            } else {
                open_s > 0
            };
            if let Some(c_side) = crystallisation
                && *c_side != sm.slot
                && !target_open
            {
                return false;
            }
            let rem_side = crystallisation.or_else(|| (!target_open).then_some(sm.slot));
            let mut cand = [0usize; 8];
            let mut cnt = 0usize;
            for (i, &m) in item.mods.iter().enumerate().take(item.len as usize) {
                if !m.is_fractured && rem_side.map(|s| m.slot == s).unwrap_or(true) {
                    cand[cnt] = i;
                    cnt += 1;
                }
            }
            if cnt == 0 {
                return false;
            }
            let rem_idx = cand[rng.gen_range_usize(cnt)];
            let removed = item.remove(rem_idx);
            // If item STILL has the essence mod group on another slot (cannot happen after removal unless duplicate), guard safely.
            if item.has_group(sm.group_id) {
                item.push(removed);
                return false;
            }
            item.push(SimModInst {
                group_id: sm.group_id,
                slot: sm.slot,
                level: sm.level,
                target_idx: sm.target_idx,
                blocks_target_mask: sm.blocks_target_mask,
                is_fractured: false,
                is_desecrated: false,
                is_unrevealed_desec: false,
                adds_neg_mask: sm.adds_neg_mask,
            });
            true
        }

        CraftPlanAction::DesecrateBone {
            bone_tier,
            necro,
            echoes,
        } => {
            if item.rarity != 2 || item.has_desecrated() {
                return false;
            }
            let floor = FloorBucket::from_floor(orb_level_floor(CurrencyOrb::AbyssalBone(*bone_tier)));
            let is_full = open_p == 0 && open_s == 0;
            let chosen_side = if is_full {
                let mut cand = [0usize; 8];
                let mut cnt = 0usize;
                for (i, &m) in item.mods.iter().enumerate().take(item.len as usize) {
                    if !m.is_fractured && necro.map(|s| m.slot == s).unwrap_or(true) {
                        cand[cnt] = i;
                        cnt += 1;
                    }
                }
                if cnt == 0 {
                    return false;
                }
                let rem = item.remove(cand[rng.gen_range_usize(cnt)]);
                rem.slot
            } else {
                match necro {
                    Some(AffixSlot::Prefix) if open_p > 0 => AffixSlot::Prefix,
                    Some(AffixSlot::Suffix) if open_s > 0 => AffixSlot::Suffix,
                    None => match (open_p > 0, open_s > 0) {
                        (true, true) => {
                            if rng.next_f64() < 0.5 {
                                AffixSlot::Prefix
                            } else {
                                AffixSlot::Suffix
                            }
                        }
                        (true, false) => AffixSlot::Prefix,
                        (false, true) => AffixSlot::Suffix,
                        (false, false) => return false,
                    },
                    _ => return false,
                }
            };
            let Some(m) = sp.sample_unveil_on_side(item, chosen_side, floor, *echoes, rng) else {
                return false;
            };
            item.push(m);
            true
        }

        CraftPlanAction::DesecrateStageUnrevealed { necro, .. } => {
            if item.rarity != 2 || item.has_desecrated() {
                return false;
            }
            let is_full = open_p == 0 && open_s == 0;
            let chosen_side = if is_full {
                let mut cand = [0usize; 8];
                let mut cnt = 0usize;
                for (i, &m) in item.mods.iter().enumerate().take(item.len as usize) {
                    if !m.is_fractured && necro.map(|s| m.slot == s).unwrap_or(true) {
                        cand[cnt] = i;
                        cnt += 1;
                    }
                }
                if cnt == 0 {
                    return false;
                }
                item.remove(cand[rng.gen_range_usize(cnt)]).slot
            } else {
                match necro {
                    Some(AffixSlot::Prefix) if open_p > 0 => AffixSlot::Prefix,
                    Some(AffixSlot::Suffix) if open_s > 0 => AffixSlot::Suffix,
                    None => match (open_p > 0, open_s > 0) {
                        (true, true) => {
                            if rng.next_f64() < 0.5 {
                                AffixSlot::Prefix
                            } else {
                                AffixSlot::Suffix
                            }
                        }
                        (true, false) => AffixSlot::Prefix,
                        (false, true) => AffixSlot::Suffix,
                        (false, false) => return false,
                    },
                    _ => return false,
                }
            };
            item.push(SimModInst {
                group_id: u16::MAX,
                slot: chosen_side,
                level: 0,
                target_idx: -1,
                blocks_target_mask: 0,
                is_fractured: false,
                is_desecrated: true,
                is_unrevealed_desec: true,
                adds_neg_mask: 0,
            });
            true
        }

        CraftPlanAction::DesecrateUnveil { bone_tier, echoes } => {
            if item.rarity != 2 {
                return false;
            }
            let unrev_pos = (0..(item.len as usize)).find(|&i| item.mods[i].is_unrevealed_desec);
            let Some(pos) = unrev_pos else {
                return false;
            };
            let side = item.mods[pos].slot;
            item.remove(pos);
            let floor = FloorBucket::from_floor(orb_level_floor(CurrencyOrb::AbyssalBone(*bone_tier)));
            let Some(m) = sp.sample_unveil_on_side(item, side, floor, *echoes, rng) else {
                return false;
            };
            item.push(m);
            true
        }

        CraftPlanAction::FractureOrb => {
            if item.rarity != 2 || item.has_fractured() || item.len < 4 {
                return false;
            }
            // Unrevealed Desecrated mods COUNT toward `len >= 4` yet CANNOT be fractured (1/3 trick!).
            let mut frac_cands = [0usize; 8];
            let mut cnt = 0usize;
            for (i, &m) in item.mods.iter().enumerate().take(item.len as usize) {
                if !m.is_unrevealed_desec {
                    frac_cands[cnt] = i;
                    cnt += 1;
                }
            }
            if cnt == 0 {
                return false;
            }
            let pick = frac_cands[rng.gen_range_usize(cnt)];
            item.mods[pick].is_fractured = true;
            true
        }
    }
}

/// Runs `trials` (default `10,000`) concrete-pool Monte Carlo simulations of `policy` starting
/// from `start_item`, returning ground-truth cost percentiles, survival rate, gap warning,
/// and average currency consumed per trial.
#[allow(clippy::too_many_arguments)]
pub fn verify_policy_mc(
    policy: &SolvedCraftPolicy,
    start_item: &CraftItemState,
    db: &CraftDatabase,
    weights: &WeightTable,
    wallet: &WalletState,
    economy: Option<&EconomySnapshot>,
    trials: usize,
    seed: u64,
) -> McVerificationReport {
    let t0 = Instant::now();
    if trials == 0 || !policy.feasible || policy.graph.states.is_empty() {
        return McVerificationReport {
            trials,
            p10_ex: 0.0,
            p25_ex: 0.0,
            p50_ex: 0.0,
            p75_ex: 0.0,
            p90_ex: 0.0,
            mean_ex: 0.0,
            success_rate: 0.0,
            prob_within_budget: 0.0,
            abstract_ev_ex: policy.abstract_ev_ex,
            abstract_vs_concrete_gap_pct: 0.0,
            gap_warning: None,
            avg_currency_used: Vec::new(),
            elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
        };
    }

    let sp = ConcreteSimPool::build(policy, start_item, db, weights);
    let initial_sim = sp.item_to_sim_item(start_item, policy);

    // Pre-index dense currency material IDs & unit prices for ZERO-alloc inner loop!
    let mut mat_names: Vec<String> = Vec::new();
    let mut mat_to_id: HashMap<String, usize> = HashMap::new();
    let mut get_mat_id = |name: &str| -> usize {
        if let Some(&id) = mat_to_id.get(name) {
            return id;
        }
        let id = mat_names.len();
        mat_names.push(name.to_string());
        mat_to_id.insert(name.to_string(), id);
        id
    };

    let mut act_costs: Vec<f64> = Vec::with_capacity(policy.graph.action_catalog.len());
    let mut act_mats_dense: Vec<Vec<(usize, u32, f64)>> =
        Vec::with_capacity(policy.graph.action_catalog.len());
    let mut restart_aid: Option<usize> = None;

    for (aid, act) in policy.graph.action_catalog.iter().enumerate() {
        if matches!(act, CraftPlanAction::RestartFreshBase) {
            restart_aid = Some(aid);
            let mid = get_mat_id(SSF_BASE_STOCK_KEY);
            let c = policy.config.base_cost_ex.max(0.5);
            act_costs.push(c);
            act_mats_dense.push(vec![(mid, 1, c)]);
        } else {
            let raw_mats = act.materials(&policy.model.item_type, Some(db));
            let mut dense = Vec::with_capacity(raw_mats.len());
            let mut total_c = 0.0f64;
            for (name, qty) in raw_mats {
                let canon = canonicalize_currency_name(&name);
                let (unit_ex, _) = crate::craft::solver::solver_price_material_ex(&name, economy);
                let mid = get_mat_id(&canon);
                dense.push((mid, qty, unit_ex));
                total_c += (qty as f64) * unit_ex;
            }
            act_costs.push(total_c);
            act_mats_dense.push(dense);
        }
    }

    let ssf_mode =
        policy.config.mode == SolveMode::SsfOwnedOnly || wallet.mode == BudgetMode::SsfOwnedOnly;
    let budget_mode = policy.config.mode == SolveMode::MaxBudgetSurvival;
    let owned_free = wallet.valuation == WalletValuationMode::OwnedFree;
    let budget_ex = policy.budget_ex;

    let num_mats = mat_names.len();
    let mut init_stock: Vec<u32> = vec![0; num_mats];
    for (mid, canon) in mat_names.iter().enumerate() {
        if canon == SSF_BASE_STOCK_KEY {
            init_stock[mid] = if ssf_mode {
                policy.config.base_stock_ssf
            } else {
                0
            };
        } else {
            init_stock[mid] = wallet.owned_qty(canon);
        }
    }

    let mut rng = SplitMix64::new(seed);
    let mut costs: Vec<f64> = Vec::with_capacity(trials);
    let mut action_counts: Vec<u64> = vec![0; policy.graph.action_catalog.len()];
    let mut trial_stock: Vec<u32> = vec![0; num_mats];
    let track_stock = ssf_mode || owned_free;

    let mut successes = 0usize;
    let mut within_budget_count = 0usize;
    let mut sum_cost_success = 0.0f64;

    let step0_aid_cached = policy.select_action_id(
        &initial_sim.project_abstract(&sp),
        true,
        budget_mode.then_some(budget_ex),
    );
    let state_to_id = &policy.graph.state_to_id;
    let min_ev_policy = &policy.min_ev_policy;
    let action_catalog = &policy.graph.action_catalog;

    for _ in 0..trials {
        let mut item = initial_sim;
        let mut spent_ex = 0.0f64;
        let mut is_step_zero = true;
        if track_stock {
            trial_stock.copy_from_slice(&init_stock);
        }

        for _step in 0..MAX_MC_STEPS_PER_TRIAL {
            if item.is_goal(sp.k) {
                break;
            }

            let mut chosen_aid = if is_step_zero {
                step0_aid_cached
            } else if !budget_mode {
                let abs_st = item.project_abstract(&sp);
                state_to_id
                    .get(&abs_st)
                    .and_then(|sid| min_ev_policy[sid as usize].map(|a| a as usize))
                    .or_else(|| {
                        if abs_st.blocked_target_mask != 0 && abs_st.desec_state != 0 {
                            let mut relaxed = abs_st;
                            relaxed.blocked_target_mask = 0;
                            state_to_id
                                .get(&relaxed)
                                .and_then(|sid| min_ev_policy[sid as usize].map(|a| a as usize))
                        } else {
                            None
                        }
                    })
            } else {
                let abs_st = item.project_abstract(&sp);
                let rem_b = Some((budget_ex - spent_ex).max(0.0));
                policy.select_action_id(&abs_st, false, rem_b).or_else(|| {
                    if abs_st.blocked_target_mask != 0 && abs_st.desec_state != 0 {
                        let mut relaxed = abs_st;
                        relaxed.blocked_target_mask = 0;
                        policy.select_action_id(&relaxed, false, rem_b)
                    } else {
                        None
                    }
                })
            };

            if chosen_aid.is_none() {
                if budget_mode {
                    break;
                }
                chosen_aid = restart_aid;
            }
            let Some(aid) = chosen_aid else {
                break;
            };

            let step_cost = if owned_free {
                let mut c = 0.0f64;
                for &(mid, qty, unit_ex) in &act_mats_dense[aid] {
                    let avail = trial_stock[mid];
                    let paid = qty.saturating_sub(avail);
                    c += (paid as f64) * unit_ex;
                }
                c
            } else {
                act_costs[aid]
            };

            if budget_mode && spent_ex + step_cost > budget_ex + 1e-6 {
                break;
            }
            if ssf_mode {
                let can_pay = act_mats_dense[aid]
                    .iter()
                    .all(|&(mid, qty, _)| trial_stock[mid] >= qty);
                if !can_pay {
                    break;
                }
            }

            let act = &action_catalog[aid];
            let applied = apply_sim_action(&mut item, act, &sp, &mut rng);
            if !applied {
                if let Some(r_aid) = restart_aid
                    && r_aid != aid
                    && (!budget_mode || spent_ex + act_costs[r_aid] <= budget_ex + 1e-6)
                    && (!ssf_mode
                        || act_mats_dense[r_aid]
                            .iter()
                            .all(|&(mid, qty, _)| trial_stock[mid] >= qty))
                {
                    spent_ex += act_costs[r_aid];
                    action_counts[r_aid] += 1;
                    if track_stock {
                        for &(mid, qty, _) in &act_mats_dense[r_aid] {
                            trial_stock[mid] = trial_stock[mid].saturating_sub(qty);
                        }
                    }
                    apply_sim_action(&mut item, &CraftPlanAction::RestartFreshBase, &sp, &mut rng);
                    is_step_zero = false;
                    continue;
                }
                break;
            }

            spent_ex += step_cost;
            action_counts[aid] += 1;
            if track_stock {
                for &(mid, qty, _) in &act_mats_dense[aid] {
                    trial_stock[mid] = trial_stock[mid].saturating_sub(qty);
                }
            }
            is_step_zero = false;
        }

        if item.is_goal(sp.k) {
            successes += 1;
            sum_cost_success += spent_ex;
            costs.push(spent_ex);
            if spent_ex <= budget_ex + 1e-6 {
                within_budget_count += 1;
            }
        }
    }

    let mut total_mat_used: Vec<u64> = vec![0; num_mats];
    for (aid, &cnt) in action_counts.iter().enumerate() {
        if cnt == 0 {
            continue;
        }
        for &(mid, qty, _) in &act_mats_dense[aid] {
            total_mat_used[mid] += cnt * (qty as u64);
        }
    }

    let success_rate = (successes as f64) / (trials as f64);
    let prob_within_budget = (within_budget_count as f64) / (trials as f64);
    let mean_ex = if successes > 0 {
        sum_cost_success / (successes as f64)
    } else {
        0.0
    };

    costs.sort_unstable_by(f64::total_cmp);
    let pct = |q: f64| -> f64 {
        if costs.is_empty() {
            return 0.0;
        }
        let idx = ((costs.len() - 1) as f64 * q).round() as usize;
        costs[idx.min(costs.len() - 1)]
    };

    let (abstract_vs_concrete_gap_pct, gap_warning) = if budget_mode {
        // In MaxBudgetSurvival mode, compare DP survival prob against MC survival prob!
        let dp_p = policy.dp_budget_success_prob;
        let gap_pct = ((prob_within_budget - dp_p).abs() * 100.0).min(100.0);
        let warn = if gap_pct > 10.0 {
            Some(format!(
                "Concrete 10k budget survival ({:.1}%) differs from DP estimate ({:.1}%) by {:.1}% (>10%).",
                prob_within_budget * 100.0,
                dp_p * 100.0,
                gap_pct
            ))
        } else {
            None
        };
        (gap_pct, warn)
    } else {
        evaluate_mc_gap_warning(mean_ex, policy.abstract_ev_ex)
    };

    let mut avg_currency_used: Vec<(String, f64)> = mat_names
        .into_iter()
        .enumerate()
        .filter_map(|(mid, name)| {
            let cnt = total_mat_used[mid];
            if cnt == 0 {
                None
            } else {
                Some((name, (cnt as f64) / (trials as f64)))
            }
        })
        .collect();
    avg_currency_used.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    McVerificationReport {
        trials,
        p10_ex: pct(0.10),
        p25_ex: pct(0.25),
        p50_ex: pct(0.50),
        p75_ex: pct(0.75),
        p90_ex: pct(0.90),
        mean_ex,
        success_rate,
        prob_within_budget,
        abstract_ev_ex: policy.abstract_ev_ex,
        abstract_vs_concrete_gap_pct,
        gap_warning,
        avg_currency_used,
        elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
    }
}

// ===========================================================================
// Interactive Virtual Crafting Bench & What-If Mod Editor (`VirtualBenchState`)
// ===========================================================================

/// Snapshot saved onto `VirtualBenchState::undo_stack` (capped at 50 entries).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VirtualBenchSnapshot {
    pub item: CraftItemState,
    pub total_spent_ex: f64,
    pub catalyst_tag: Option<String>,
    pub catalyst_quality: u8,
    pub rng_state: u64,
    pub log_len: usize,
    #[serde(default)]
    pub next_step_num: usize,
}

/// Human-readable log entry recorded on every virtual crafting bench action.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VirtualBenchLogEntry {
    pub step_num: usize,
    pub action_label: String,
    pub cost_ex: f64,
    pub summary: String,
    pub added_mods: Vec<String>,
    pub removed_mods: Vec<String>,
}

/// Return payload of `VirtualBenchState::apply_action`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VirtualBenchStepResult {
    pub action_label: String,
    pub cost_ex: f64,
    pub summary: String,
    pub added_mods: Vec<String>,
    pub removed_mods: Vec<String>,
    pub total_spent_ex: f64,
}

/// Interactive PoE 2 1.0 Virtual Crafting Bench & What-If Mod Editor.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VirtualBenchState {
    pub item: CraftItemState,
    pub initial_item: CraftItemState,
    pub undo_stack: Vec<VirtualBenchSnapshot>,
    pub total_spent_ex: f64,
    pub step_log: Vec<VirtualBenchLogEntry>,
    #[serde(default)]
    pub next_step_num: usize,
    pub catalyst_tag: Option<String>,
    pub catalyst_quality: u8,
    pub rng_state: u64,
    base_tags: HashSet<String>,
}

impl VirtualBenchState {
    /// Initializes a Virtual Crafting Bench session from a concrete `CraftItemState` and RNG seed.
    pub fn from_item(item: CraftItemState, seed: u64) -> Self {
        let rng = SplitMix64::new(seed);
        let mut base_tags = item.effective_tags.clone();
        for m in &item.explicit_mods {
            for t in &m.added_tags {
                base_tags.remove(t);
            }
        }
        let catalyst_tag = item.catalyst_kind.clone();
        let catalyst_quality = item.quality;
        Self {
            initial_item: item.clone(),
            item,
            undo_stack: Vec::new(),
            total_spent_ex: 0.0,
            step_log: Vec::new(),
            next_step_num: 1,
            catalyst_tag,
            catalyst_quality,
            rng_state: rng.state(),
            base_tags,
        }
    }

    fn push_undo_snapshot(&mut self) {
        if self.undo_stack.len() >= MAX_UNDO_STACK {
            self.undo_stack.remove(0);
        }
        let next_step_num = self
            .next_step_num
            .max(self.step_log.last().map_or(1, |e| e.step_num + 1));
        self.next_step_num = next_step_num;
        self.undo_stack.push(VirtualBenchSnapshot {
            item: self.item.clone(),
            total_spent_ex: self.total_spent_ex,
            catalyst_tag: self.catalyst_tag.clone(),
            catalyst_quality: self.catalyst_quality,
            rng_state: self.rng_state,
            log_len: self.step_log.len(),
            next_step_num,
        });
    }

    fn recompute_item_bookkeeping(&mut self, db: Option<&CraftDatabase>) {
        let (base_p, base_s) = if let Some(pool) = db
            && let Some(b) = pool.find_base(&self.item.base_name)
        {
            (b.max_prefixes, b.max_suffixes)
        } else {
            crate::craft::data::parse_base_affix_caps_from_implicits(
                &self.item.base_name,
                &self.item.item_type,
                &self.item.implicit_lines,
            )
        };
        let (mp, ms) = if self.item.rarity == ItemRarity::Magic {
            (base_p.min(1), base_s.min(1))
        } else {
            (base_p, base_s)
        };
        self.item.rare_max_prefixes = base_p;
        self.item.rare_max_suffixes = base_s;
        self.item.max_prefixes = mp;
        self.item.max_suffixes = ms;

        let used_p = self
            .item
            .explicit_mods
            .iter()
            .filter(|m| m.slot == AffixSlot::Prefix)
            .count() as u8;
        let used_s = self
            .item
            .explicit_mods
            .iter()
            .filter(|m| m.slot == AffixSlot::Suffix)
            .count() as u8;
        self.item.open_prefixes = mp.saturating_sub(used_p);
        self.item.open_suffixes = ms.saturating_sub(used_s);

        for (i, m) in self.item.explicit_mods.iter_mut().enumerate() {
            m.index = i;
        }

        let mut tags = if let Some(pool) = db
            && let Some(b) = pool.find_base(&self.item.base_name)
        {
            b.tags.iter().cloned().collect::<HashSet<String>>()
        } else {
            self.base_tags.clone()
        };
        for m in &self.item.explicit_mods {
            for t in &m.added_tags {
                tags.insert(t.clone());
            }
        }
        self.item.effective_tags = tags;
    }

    /// Applies a real PoE 2 1.0 crafting action on the virtual bench, rolling concrete mods from
    /// `db`, deducting live Exalt cost, pushing an undo snapshot, and logging the step.
    pub fn apply_action(
        &mut self,
        action: &CraftPlanAction,
        db: &CraftDatabase,
        weights: &WeightTable,
        econ: Option<&EconomySnapshot>,
    ) -> Result<VirtualBenchStepResult, String> {
        if !matches!(action, CraftPlanAction::RestartFreshBase) && !self.item.is_craftable() {
            return Err(self
                .item
                .lock_reason()
                .unwrap_or("Item cannot be crafted in its current state.")
                .to_string());
        }

        let action_label = action.display_label(&self.item.item_type, Some(db));
        let cost_ex = action_cost_ex(action, &self.item.item_type, Some(db), None, econ, 5.0, false);

        // Snapshot before mutating; if action validation fails, roll back cleanly!
        self.push_undo_snapshot();
        let mut rng = SplitMix64::new(self.rng_state);

        let result = self.execute_virtual_action_inner(action, db, weights, &mut rng);
        match result {
            Ok((summary, added_mods, removed_mods)) => {
                self.rng_state = rng.state();
                self.recompute_item_bookkeeping(Some(db));
                self.total_spent_ex += cost_ex;
                let step_num = self
                    .next_step_num
                    .max(self.step_log.last().map_or(1, |e| e.step_num + 1));
                self.next_step_num = step_num + 1;
                self.step_log.push(VirtualBenchLogEntry {
                    step_num,
                    action_label: action_label.clone(),
                    cost_ex,
                    summary: summary.clone(),
                    added_mods: added_mods.clone(),
                    removed_mods: removed_mods.clone(),
                });
                if self.step_log.len() > MAX_STEP_LOG {
                    let excess = self.step_log.len() - MAX_STEP_LOG;
                    self.step_log.drain(..excess);
                }
                Ok(VirtualBenchStepResult {
                    action_label,
                    cost_ex,
                    summary,
                    added_mods,
                    removed_mods,
                    total_spent_ex: self.total_spent_ex,
                })
            }
            Err(err) => {
                // Roll back cleanly via `undo()` so any mid-action mutation is completely restored!
                let _ = self.undo();
                Err(err)
            }
        }
    }

    fn execute_virtual_action_inner(
        &mut self,
        action: &CraftPlanAction,
        db: &CraftDatabase,
        weights: &WeightTable,
        rng: &mut SplitMix64,
    ) -> Result<(String, Vec<String>, Vec<String>), String> {
        let ilvl = if self.item.ilvl > 0 { self.item.ilvl } else { 82 };
        let is_jewel = self.item.item_type.eq_ignore_ascii_case("Jewel");
        let base_bucket = normalize_base_bucket(&self.item.item_type);
        let item_pools: &[ModPoolKind] = if is_jewel {
            &[ModPoolKind::Jewel]
        } else {
            &[ModPoolKind::Item]
        };

        let mut added = Vec::new();
        let mut removed = Vec::new();

        match action {
            CraftPlanAction::RestartFreshBase => {
                removed = self.item.explicit_mods.iter().map(|m| m.line.clone()).collect();
                self.item.rarity = ItemRarity::Normal;
                self.item.item_name = self.item.base_name.clone();
                self.item.explicit_mods.clear();
                self.item.corrupted = false;
                self.item.sanctified = false;
                self.item.mirrored = false;
                self.recompute_item_bookkeeping(Some(db));
                Ok((
                    format!("Swapped to a fresh Normal {} (iLv {ilvl})", self.item.base_name),
                    added,
                    removed,
                ))
            }

            CraftPlanAction::Transmute
            | CraftPlanAction::GreaterTransmute
            | CraftPlanAction::PerfectTransmute => {
                if self.item.rarity != ItemRarity::Normal {
                    return Err("Orb of Transmutation only works on Normal items.".to_string());
                }
                let floor = match action {
                    CraftPlanAction::GreaterTransmute => Some(44),
                    CraftPlanAction::PerfectTransmute => Some(70),
                    _ => None,
                };
                let slots = [AffixSlot::Prefix, AffixSlot::Suffix];
                let rolled = roll_concrete_virtual_mod(
                    db, &self.item, item_pools, &slots, ilvl, floor, weights, base_bucket, rng,
                )
                .ok_or_else(|| "No eligible modifier found in pool.".to_string())?;
                added.push(rolled.line.clone());
                self.item.rarity = ItemRarity::Magic;
                self.item.explicit_mods.push(rolled);
                Ok((format!("Upgraded to Magic: {}", added[0]), added, removed))
            }

            CraftPlanAction::Augment
            | CraftPlanAction::GreaterAugment
            | CraftPlanAction::PerfectAugment => {
                if self.item.rarity != ItemRarity::Magic {
                    return Err("Orb of Augmentation only works on Magic items.".to_string());
                }
                let mut slots = Vec::new();
                if self.item.open_prefixes > 0 {
                    slots.push(AffixSlot::Prefix);
                }
                if self.item.open_suffixes > 0 {
                    slots.push(AffixSlot::Suffix);
                }
                if slots.is_empty() {
                    return Err("Magic item already has both Prefix and Suffix.".to_string());
                }
                let floor = match action {
                    CraftPlanAction::GreaterAugment => Some(44),
                    CraftPlanAction::PerfectAugment => Some(70),
                    _ => None,
                };
                let rolled = roll_concrete_virtual_mod(
                    db, &self.item, item_pools, &slots, ilvl, floor, weights, base_bucket, rng,
                )
                .ok_or_else(|| "No eligible modifier found for Augment.".to_string())?;
                added.push(rolled.line.clone());
                self.item.explicit_mods.push(rolled);
                Ok((format!("Augmented: {}", added[0]), added, removed))
            }

            CraftPlanAction::Regal | CraftPlanAction::GreaterRegal | CraftPlanAction::PerfectRegal => {
                if self.item.rarity != ItemRarity::Magic {
                    return Err("Regal Orb only works on Magic items.".to_string());
                }
                let floor = match action {
                    CraftPlanAction::GreaterRegal => Some(35),
                    CraftPlanAction::PerfectRegal => Some(50),
                    _ => None,
                };
                self.item.rarity = ItemRarity::Rare;
                self.recompute_item_bookkeeping(Some(db));
                let mut slots = Vec::new();
                if self.item.open_prefixes > 0 {
                    slots.push(AffixSlot::Prefix);
                }
                if self.item.open_suffixes > 0 {
                    slots.push(AffixSlot::Suffix);
                }
                let rolled = roll_concrete_virtual_mod(
                    db, &self.item, item_pools, &slots, ilvl, floor, weights, base_bucket, rng,
                )
                .ok_or_else(|| "No eligible modifier found for Regal.".to_string())?;
                added.push(rolled.line.clone());
                self.item.explicit_mods.push(rolled);
                Ok((format!("Regaled to Rare: {}", added[0]), added, removed))
            }

            CraftPlanAction::Alchemy => {
                if self.item.rarity != ItemRarity::Normal {
                    return Err("Orb of Alchemy only works on Normal items.".to_string());
                }
                let splits = alchemy_affix_splits(self.item.max_prefixes, self.item.max_suffixes);
                if splits.is_empty() {
                    return Err("Base cannot hold Rare modifiers.".to_string());
                }
                let (np, ns) = splits[rng.gen_range_usize(splits.len())];
                self.item.rarity = ItemRarity::Rare;
                self.recompute_item_bookkeeping(Some(db));
                for _ in 0..np {
                    if let Some(m) = roll_concrete_virtual_mod(
                        db,
                        &self.item,
                        item_pools,
                        &[AffixSlot::Prefix],
                        ilvl,
                        None,
                        weights,
                        base_bucket,
                        rng,
                    ) {
                        added.push(m.line.clone());
                        self.item.explicit_mods.push(m);
                        self.recompute_item_bookkeeping(Some(db));
                    }
                }
                for _ in 0..ns {
                    if let Some(m) = roll_concrete_virtual_mod(
                        db,
                        &self.item,
                        item_pools,
                        &[AffixSlot::Suffix],
                        ilvl,
                        None,
                        weights,
                        base_bucket,
                        rng,
                    ) {
                        added.push(m.line.clone());
                        self.item.explicit_mods.push(m);
                        self.recompute_item_bookkeeping(Some(db));
                    }
                }
                Ok((
                    format!("Alched to {}-mod Rare ({np}P/{ns}S)", added.len()),
                    added,
                    removed,
                ))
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
                if self.item.rarity != ItemRarity::Rare {
                    return Err("Exalted Orb only works on Rare items.".to_string());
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
                    Some(AffixSlot::Prefix) if self.item.open_prefixes > 0 => {
                        vec![AffixSlot::Prefix]
                    }
                    Some(AffixSlot::Suffix) if self.item.open_suffixes > 0 => {
                        vec![AffixSlot::Suffix]
                    }
                    None => {
                        let mut v = Vec::new();
                        if self.item.open_prefixes > 0 {
                            v.push(AffixSlot::Prefix);
                        }
                        if self.item.open_suffixes > 0 {
                            v.push(AffixSlot::Suffix);
                        }
                        v
                    }
                    _ => Vec::new(),
                };
                if slots.is_empty() {
                    return Err("No open affix slot on the targeted side.".to_string());
                }
                let rolled = roll_concrete_virtual_mod(
                    db, &self.item, item_pools, &slots, ilvl, floor, weights, base_bucket, rng,
                )
                .ok_or_else(|| "No eligible modifier remaining in pool.".to_string())?;
                added.push(rolled.line.clone());
                self.item.explicit_mods.push(rolled);
                Ok((format!("Exalted: {}", added[0]), added, removed))
            }

            CraftPlanAction::Chaos
            | CraftPlanAction::GreaterChaos
            | CraftPlanAction::PerfectChaos
            | CraftPlanAction::WhittleChaos
            | CraftPlanAction::WhittleSinistralErasure
            | CraftPlanAction::WhittleDextralErasure => {
                if self.item.rarity != ItemRarity::Rare {
                    return Err("Chaos Orb only works on Rare items.".to_string());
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
                if whittling && self.item.has_unrevealed_desecrated() {
                    return Err(
                        "Reveal the Desecrated modifier at the Well of Souls before Whittling."
                            .to_string(),
                    );
                }
                let rem_dist = chaos_removal_distribution(&self.item, ChaosOmens { whittling, erasure });
                if rem_dist.is_empty() {
                    return Err("No removable non-fractured modifier on the targeted side.".to_string());
                }
                let pick_pos = rng.gen_range_usize(rem_dist.len());
                let rem_idx = rem_dist[pick_pos].0;
                let rem_slot = self.item.explicit_mods[rem_idx].slot;
                let add_slots = chaos_add_possible_slots(&self.item, rem_slot);
                let rem_mod = self.item.explicit_mods.remove(rem_idx);
                removed.push(rem_mod.line.clone());
                self.recompute_item_bookkeeping(Some(db));

                let rolled = roll_concrete_virtual_mod(
                    db, &self.item, item_pools, &add_slots, ilvl, floor, weights, base_bucket, rng,
                )
                .ok_or_else(|| "No eligible replacement modifier in pool.".to_string())?;
                added.push(rolled.line.clone());
                self.item.explicit_mods.push(rolled);
                Ok((
                    format!("Removed '{}' -> Added '{}'", removed[0], added[0]),
                    added,
                    removed,
                ))
            }

            CraftPlanAction::Annul | CraftPlanAction::AnnulSinistral | CraftPlanAction::AnnulDextral => {
                if !matches!(self.item.rarity, ItemRarity::Magic | ItemRarity::Rare) {
                    return Err("Orb of Annulment requires a Magic or Rare item.".to_string());
                }
                let side_filter = match action {
                    CraftPlanAction::AnnulSinistral => Some(AffixSlot::Prefix),
                    CraftPlanAction::AnnulDextral => Some(AffixSlot::Suffix),
                    _ => None,
                };
                let cands: Vec<usize> = self
                    .item
                    .explicit_mods
                    .iter()
                    .enumerate()
                    .filter(|(_, m)| !m.is_fractured && side_filter.map(|s| m.slot == s).unwrap_or(true))
                    .map(|(i, _)| i)
                    .collect();
                if cands.is_empty() {
                    return Err("No removable non-fractured modifier.".to_string());
                }
                let rem_idx = cands[rng.gen_range_usize(cands.len())];
                let rm = self.item.explicit_mods.remove(rem_idx);
                removed.push(rm.line.clone());
                Ok((format!("Annulled '{}'", removed[0]), added, removed))
            }

            CraftPlanAction::AnnulLight => {
                if !self.item.has_desecrated() {
                    return Err("Omen of Light requires a Desecrated modifier on the item.".to_string());
                }
                let Some(idx) = self
                    .item
                    .explicit_mods
                    .iter()
                    .position(|m| (m.is_desecrated || m.is_unrevealed_desecrated) && !m.is_fractured)
                else {
                    return Err("Desecrated modifier is fractured and cannot be removed.".to_string());
                };
                let rm = self.item.explicit_mods.remove(idx);
                removed.push(rm.line.clone());
                Ok((format!("Omen of Light removed '{}'", removed[0]), added, removed))
            }

            CraftPlanAction::EssenceMagic { essence_id, .. } => {
                if self.item.rarity != ItemRarity::Magic {
                    return Err("Lesser/Normal/Greater Essences only apply to Magic items in PoE 2 1.0.".to_string());
                }
                let ess = db
                    .essences
                    .iter()
                    .find(|e| e.id == *essence_id || e.name.eq_ignore_ascii_case(essence_id))
                    .ok_or_else(|| format!("Essence '{essence_id}' not found in database."))?;
                if !ess.tier_enum().is_magic_only() {
                    return Err("Expected a Magic-tier Essence (Lesser/Normal/Greater).".to_string());
                }
                let base = db
                    .find_base(&self.item.base_name)
                    .ok_or_else(|| format!("Unknown base '{}'.", self.item.base_name))?;
                let outcome = EssenceResolver::resolve(ess, base)
                    .ok_or_else(|| format!("{} does not apply to {}.", ess.name, base.name))?;
                let cm = pick_essence_mod(db, &outcome, rng)?;
                if self
                    .item
                    .explicit_mods
                    .iter()
                    .any(|m| !cm.group.is_empty() && m.group.eq_ignore_ascii_case(&cm.group))
                {
                    return Err(format!("Item already has modifier group '{}'.", cm.group));
                }
                self.item.rarity = ItemRarity::Rare;
                self.recompute_item_bookkeeping(Some(db));
                let roll_pct = rng.next_f64();
                let inst = craft_mod_to_resolved(cm, roll_pct, false, false, db, &self.item, ilvl);
                added.push(inst.line.clone());
                self.item.explicit_mods.push(inst);
                Ok((format!("{} guaranteed '{}'", ess.name, added[0]), added, removed))
            }

            CraftPlanAction::PerfectEssence {
                essence_id,
                crystallisation,
                ..
            } => {
                if self.item.rarity != ItemRarity::Rare {
                    return Err("Perfect Essences only apply to Rare items in PoE 2 1.0.".to_string());
                }
                let ess = db
                    .essences
                    .iter()
                    .find(|e| e.id == *essence_id || e.name.eq_ignore_ascii_case(essence_id))
                    .ok_or_else(|| format!("Essence '{essence_id}' not found in database."))?;
                if ess.tier_enum() != EssenceTier::Perfect {
                    return Err("Expected a Perfect Essence.".to_string());
                }
                let base = db
                    .find_base(&self.item.base_name)
                    .ok_or_else(|| format!("Unknown base '{}'.", self.item.base_name))?;
                let outcome = EssenceResolver::resolve(ess, base)
                    .ok_or_else(|| format!("{} does not apply to {}.", ess.name, base.name))?;
                let cm = pick_essence_mod(db, &outcome, rng)?;
                let target_slot = cm.slot();
                let target_open = if target_slot == AffixSlot::Prefix {
                    self.item.open_prefixes > 0
                } else {
                    self.item.open_suffixes > 0
                };
                if let Some(c_side) = crystallisation
                    && *c_side != target_slot
                    && !target_open
                {
                    return Err(
                        "Target side is full and Crystallisation removes from the opposite side."
                            .to_string(),
                    );
                }
                let rem_side = crystallisation.or_else(|| (!target_open).then_some(target_slot));
                let cands: Vec<usize> = self
                    .item
                    .explicit_mods
                    .iter()
                    .enumerate()
                    .filter(|(_, m)| !m.is_fractured && rem_side.map(|s| m.slot == s).unwrap_or(true))
                    .map(|(i, _)| i)
                    .collect();
                if cands.is_empty() {
                    return Err("No removable non-fractured modifier on the Crystallisation side.".to_string());
                }
                let rem_idx = cands[rng.gen_range_usize(cands.len())];
                let rm = self.item.explicit_mods.remove(rem_idx);
                removed.push(rm.line.clone());
                self.recompute_item_bookkeeping(Some(db));

                if !cm.group.is_empty()
                    && self
                        .item
                        .explicit_mods
                        .iter()
                        .any(|m| m.group.eq_ignore_ascii_case(&cm.group))
                {
                    return Err(format!(
                        "Item already has modifier group '{}' (Perfect Essence cannot create duplicate mod groups).",
                        cm.group
                    ));
                }

                let roll_pct = rng.next_f64();
                let inst = craft_mod_to_resolved(cm, roll_pct, false, false, db, &self.item, ilvl);
                added.push(inst.line.clone());
                self.item.explicit_mods.push(inst);
                Ok((
                    format!("{} removed '{}' -> added '{}'", ess.name, removed[0], added[0]),
                    added,
                    removed,
                ))
            }

            CraftPlanAction::DesecrateBone {
                bone_tier,
                necro,
                echoes,
            } => {
                if CraftPlanAction::bone_noun_for_type(&self.item.item_type).is_none() {
                    return Err(format!(
                        "Abyssal Bones cannot be applied to {} items.",
                        self.item.item_type
                    ));
                }
                if self.item.rarity != ItemRarity::Rare {
                    return Err("Abyssal Bones require a Rare item.".to_string());
                }
                if self.item.has_desecrated() {
                    return Err("Item already has a Desecrated modifier (clear with Omen of Light + Annul first).".to_string());
                }
                if *bone_tier == AbyssalBoneTier::Gnawed && ilvl > 64 {
                    return Err("Gnawed Abyssal Bones only apply up to iLv 64.".to_string());
                }
                let is_full = self.item.open_prefixes == 0 && self.item.open_suffixes == 0;
                let side = if is_full {
                    let cands: Vec<usize> = self
                        .item
                        .explicit_mods
                        .iter()
                        .enumerate()
                        .filter(|(_, m)| !m.is_fractured && necro.map(|s| m.slot == s).unwrap_or(true))
                        .map(|(i, _)| i)
                        .collect();
                    if cands.is_empty() {
                        return Err("No removable non-fractured mod on the targeted Necromancy side.".to_string());
                    }
                    let rm = self.item.explicit_mods.remove(cands[rng.gen_range_usize(cands.len())]);
                    removed.push(rm.line.clone());
                    self.recompute_item_bookkeeping(Some(db));
                    rm.slot
                } else {
                    match necro {
                        Some(AffixSlot::Prefix) if self.item.open_prefixes > 0 => AffixSlot::Prefix,
                        Some(AffixSlot::Suffix) if self.item.open_suffixes > 0 => AffixSlot::Suffix,
                        None => match (self.item.open_prefixes > 0, self.item.open_suffixes > 0) {
                            (true, true) => {
                                if rng.next_f64() < 0.5 {
                                    AffixSlot::Prefix
                                } else {
                                    AffixSlot::Suffix
                                }
                            }
                            (true, false) => AffixSlot::Prefix,
                            (false, true) => AffixSlot::Suffix,
                            (false, false) => return Err("No open affix slots.".to_string()),
                        },
                        _ => return Err("Targeted Necromancy side has no open slot.".to_string()),
                    }
                };
                let floor = orb_level_floor(CurrencyOrb::AbyssalBone(*bone_tier));
                let rolled = unveil_concrete_virtual_mod(
                    db, &self.item, side, ilvl, floor, *echoes, weights, base_bucket, rng,
                )
                .ok_or_else(|| "No eligible unveil modifiers available.".to_string())?;
                added.push(rolled.line.clone());
                self.item.explicit_mods.push(rolled);
                Ok((format!("Desecrated & unveiled: {}", added[0]), added, removed))
            }

            CraftPlanAction::DesecrateStageUnrevealed { bone_tier, necro } => {
                if CraftPlanAction::bone_noun_for_type(&self.item.item_type).is_none() {
                    return Err(format!(
                        "Abyssal Bones cannot be applied to {} items.",
                        self.item.item_type
                    ));
                }
                if self.item.rarity != ItemRarity::Rare {
                    return Err("Abyssal Bones require a Rare item.".to_string());
                }
                if self.item.has_desecrated() {
                    return Err("Item already has a Desecrated modifier.".to_string());
                }
                if *bone_tier == AbyssalBoneTier::Gnawed && ilvl > 64 {
                    return Err("Gnawed Abyssal Bones only apply up to iLv 64.".to_string());
                }
                let is_full = self.item.open_prefixes == 0 && self.item.open_suffixes == 0;
                let side = if is_full {
                    let cands: Vec<usize> = self
                        .item
                        .explicit_mods
                        .iter()
                        .enumerate()
                        .filter(|(_, m)| !m.is_fractured && necro.map(|s| m.slot == s).unwrap_or(true))
                        .map(|(i, _)| i)
                        .collect();
                    if cands.is_empty() {
                        return Err("No removable non-fractured mod on Necromancy side.".to_string());
                    }
                    let rm = self.item.explicit_mods.remove(cands[rng.gen_range_usize(cands.len())]);
                    removed.push(rm.line.clone());
                    self.recompute_item_bookkeeping(Some(db));
                    rm.slot
                } else {
                    match necro {
                        Some(AffixSlot::Prefix) if self.item.open_prefixes > 0 => AffixSlot::Prefix,
                        Some(AffixSlot::Suffix) if self.item.open_suffixes > 0 => AffixSlot::Suffix,
                        None => match (self.item.open_prefixes > 0, self.item.open_suffixes > 0) {
                            (true, true) => {
                                if rng.next_f64() < 0.5 {
                                    AffixSlot::Prefix
                                } else {
                                    AffixSlot::Suffix
                                }
                            }
                            (true, false) => AffixSlot::Prefix,
                            (false, true) => AffixSlot::Suffix,
                            (false, false) => return Err("No open affix slots.".to_string()),
                        },
                        _ => return Err("Targeted Necromancy side has no open slot.".to_string()),
                    }
                };
                let label = if side == AffixSlot::Suffix {
                    "Desecrated Suffix"
                } else {
                    "Desecrated Prefix"
                };
                added.push(label.to_string());
                self.item.explicit_mods.push(ResolvedCraftMod {
                    index: self.item.explicit_mods.len(),
                    mod_id: None,
                    group: "UnrevealedDesecrated".to_string(),
                    slot: side,
                    affix_name: None,
                    tier_rank: None,
                    tier_ilvl: None,
                    is_fractured: false,
                    is_desecrated: true,
                    is_unrevealed_desecrated: true,
                    is_bloodmarked: false,
                    grants_skill: false,
                    mod_tags: vec!["unveiled_mod".to_string()],
                    added_tags: Vec::new(),
                    line: label.to_string(),
                });
                Ok((
                    format!("Staged unrevealed {label} (ready for 1/3 Fracture trick)"),
                    added,
                    removed,
                ))
            }

            CraftPlanAction::DesecrateUnveil { bone_tier, echoes } => {
                let Some(pos) = self
                    .item
                    .explicit_mods
                    .iter()
                    .position(|m| m.is_unrevealed_desecrated)
                else {
                    return Err("Item has no unrevealed Desecrated modifier.".to_string());
                };
                let rm = self.item.explicit_mods.remove(pos);
                let side = rm.slot;
                removed.push(rm.line.clone());
                self.recompute_item_bookkeeping(Some(db));
                let floor = orb_level_floor(CurrencyOrb::AbyssalBone(*bone_tier));
                let rolled = unveil_concrete_virtual_mod(
                    db, &self.item, side, ilvl, floor, *echoes, weights, base_bucket, rng,
                )
                .ok_or_else(|| "No eligible unveil modifiers available.".to_string())?;
                added.push(rolled.line.clone());
                self.item.explicit_mods.push(rolled);
                Ok((format!("Unveiled at Well of Souls: {}", added[0]), added, removed))
            }

            CraftPlanAction::FractureOrb => {
                let outcome = evaluate_fracturing_orb(&self.item);
                if !outcome.eligible || outcome.fracturable_mod_indices.is_empty() {
                    return Err(outcome
                        .ineligible_reason
                        .unwrap_or_else(|| "Item cannot be Fractured.".to_string()));
                }
                let pick = outcome.fracturable_mod_indices
                    [rng.gen_range_usize(outcome.fracturable_mod_indices.len())];
                self.item.explicit_mods[pick].is_fractured = true;
                let line = self.item.explicit_mods[pick].line.clone();
                Ok((
                    format!(
                        "Fractured '{}' ({:.1}% odds)",
                        line,
                        outcome.per_mod_probability * 100.0
                    ),
                    added,
                    removed,
                ))
            }
        }
    }

    /// What-If Editor: manually adds any concrete `mod_id` from `db` interpolated at `roll_pct` (`0.0..=1.0`).
    pub fn add_what_if_mod(
        &mut self,
        mod_id: &str,
        roll_pct: f64,
        db: &CraftDatabase,
    ) -> Result<(), String> {
        let cm = db
            .find_mod(mod_id)
            .ok_or_else(|| format!("Modifier '{mod_id}' not found in database."))?;
        if !cm.group.is_empty()
            && self
                .item
                .explicit_mods
                .iter()
                .any(|m| m.group.eq_ignore_ascii_case(&cm.group))
        {
            return Err(format!(
                "Item already has a modifier from group '{}'.",
                cm.group
            ));
        }

        self.push_undo_snapshot();
        if self.item.rarity == ItemRarity::Normal {
            self.item.rarity = ItemRarity::Rare;
            self.recompute_item_bookkeeping(Some(db));
        }
        let slot = cm.slot();
        if (slot == AffixSlot::Prefix && self.item.open_prefixes == 0)
            || (slot == AffixSlot::Suffix && self.item.open_suffixes == 0)
        {
            // If Magic item ran out of 1P/1S cap, promote to Rare automatically for What-If convenience.
            if self.item.rarity == ItemRarity::Magic {
                self.item.rarity = ItemRarity::Rare;
                self.recompute_item_bookkeeping(Some(db));
            }
        }
        if (slot == AffixSlot::Prefix && self.item.open_prefixes == 0)
            || (slot == AffixSlot::Suffix && self.item.open_suffixes == 0)
        {
            self.undo();
            return Err(format!("No open {} slot remaining on item.", slot.short_label()));
        }

        let ilvl = if self.item.ilvl > 0 { self.item.ilvl } else { 82 };
        let inst = craft_mod_to_resolved(
            cm,
            roll_pct.clamp(0.0, 1.0),
            false,
            cm.pool == ModPoolKind::Veiled,
            db,
            &self.item,
            ilvl,
        );
        self.item.explicit_mods.push(inst);
        self.recompute_item_bookkeeping(Some(db));
        Ok(())
    }

    /// What-If Editor: removes explicit modifier at `mod_index`.
    pub fn remove_what_if_mod(&mut self, mod_index: usize) -> Result<(), String> {
        if mod_index >= self.item.explicit_mods.len() {
            return Err(format!("Mod index {mod_index} out of bounds."));
        }
        self.push_undo_snapshot();
        self.item.explicit_mods.remove(mod_index);
        self.recompute_item_bookkeeping(None);
        Ok(())
    }

    /// What-If Editor: adjusts roll percentile (`0.0` = min, `0.5` = mid, `1.0` = max) for `mod_index`.
    pub fn edit_what_if_roll(
        &mut self,
        mod_index: usize,
        roll_pct: f64,
        db: &CraftDatabase,
    ) -> Result<(), String> {
        if mod_index >= self.item.explicit_mods.len() {
            return Err(format!("Mod index {mod_index} out of bounds."));
        }
        let pct = roll_pct.clamp(0.0, 1.0);
        let mod_id = self.item.explicit_mods[mod_index]
            .mod_id
            .clone()
            .ok_or_else(|| "Selected modifier has no template mod_id to re-roll.".to_string())?;
        let cm = db
            .find_mod(&mod_id)
            .ok_or_else(|| format!("Template '{mod_id}' not found in database."))?;

        self.push_undo_snapshot();
        self.item.explicit_mods[mod_index].line = render_mod_stats_at_roll(&cm.stats, pct);
        Ok(())
    }

    /// What-If Editor: sets Catalyst family (e.g. `Some("Life and Mana")`) and quality `%`.
    pub fn set_catalyst(&mut self, tag: Option<String>, quality: u8) {
        self.push_undo_snapshot();
        let max_q = self.item.max_quality.max(20);
        let clamped_q = quality.min(max_q);
        self.catalyst_tag = tag.and_then(|t| {
            let clean = t.trim().to_string();
            if clean.is_empty() { None } else { Some(clean) }
        });
        self.catalyst_quality = clamped_q;
        self.item.catalyst_kind = self.catalyst_tag.clone();
        self.item.quality = clamped_q;
    }

    /// Undoes the last virtual bench or what-if edit (`true` if undone, `false` if stack empty).
    pub fn undo(&mut self) -> bool {
        let Some(snap) = self.undo_stack.pop() else {
            return false;
        };
        self.item = snap.item;
        self.total_spent_ex = snap.total_spent_ex;
        self.catalyst_tag = snap.catalyst_tag;
        self.catalyst_quality = snap.catalyst_quality;
        self.rng_state = snap.rng_state;
        self.next_step_num = snap.next_step_num;
        if snap.next_step_num > 0 {
            self.step_log.retain(|e| e.step_num < snap.next_step_num);
        } else {
            self.step_log.truncate(snap.log_len);
        }
        true
    }

    /// Resets the virtual bench back to `initial_item`, clearing undo history and spent ledger.
    pub fn reset(&mut self) {
        self.item = self.initial_item.clone();
        self.undo_stack.clear();
        self.step_log.clear();
        self.next_step_num = 1;
        self.total_spent_ex = 0.0;
        self.catalyst_tag = self.initial_item.catalyst_kind.clone();
        self.catalyst_quality = self.initial_item.quality;
    }

    /// Synthesizes clean, roundtrip-valid PoE 2 clipboard text reflecting all virtual mods,
    /// fracture/desecrate markers, catalyst quality, sockets, runes, enchants, and implicits
    /// so PoB 2 Lua can immediately calculate live `% DPS` / `% EHP` deltas.
    pub fn to_pob_clipboard_text(&self) -> String {
        let mut out = String::with_capacity(512);
        let item_class = if self.item.item_class.is_empty() {
            infer_class_plural(&self.item.item_type)
        } else {
            self.item.item_class.as_str()
        };
        out.push_str(&format!("Item Class: {item_class}\n"));
        out.push_str(&format!("Rarity: {}\n", self.item.rarity.as_str()));
        if matches!(self.item.rarity, ItemRarity::Rare | ItemRarity::Unique) {
            let title = if !self.item.item_name.is_empty()
                && !self.item.item_name.eq_ignore_ascii_case(&self.item.base_name)
            {
                self.item.item_name.as_str()
            } else {
                "Virtual Craft"
            };
            out.push_str(&format!("{title}\n"));
        }
        out.push_str(&format!("{}\n", self.item.base_name));

        // Quality & Sockets property section
        let mut prop_lines: Vec<String> = Vec::new();
        if self.catalyst_quality > 0 {
            if let Some(ref cat) = self.catalyst_tag {
                let cat_label = if cat.to_ascii_lowercase().contains("modifier") {
                    cat.clone()
                } else {
                    format!("{cat} Modifiers")
                };
                prop_lines.push(format!(
                    "Quality ({cat_label}): +{}% (augmented)",
                    self.catalyst_quality
                ));
            } else {
                prop_lines.push(format!("Quality: +{}% (augmented)", self.catalyst_quality));
            }
        }
        if self.item.sockets > 0 {
            let socks = vec!["S"; self.item.sockets as usize].join(" ");
            prop_lines.push(format!("Sockets: {socks}"));
        }
        if !prop_lines.is_empty() {
            out.push_str("--------\n");
            for l in prop_lines {
                out.push_str(&l);
                out.push('\n');
            }
        }

        // Item Level
        out.push_str("--------\n");
        let ilvl = if self.item.ilvl > 0 { self.item.ilvl } else { 82 };
        out.push_str(&format!("Item Level: {ilvl}\n"));

        // Enchants
        if !self.item.enchant_lines.is_empty() {
            out.push_str("--------\n");
            for l in &self.item.enchant_lines {
                let clean = l.trim_end_matches("(enchant)").trim();
                out.push_str(&format!("{clean} (enchant)\n"));
            }
        }

        // Runes
        if !self.item.runes.is_empty() {
            out.push_str("--------\n");
            for r in &self.item.runes {
                let clean = r.trim_end_matches("(rune)").trim();
                out.push_str(&format!("{clean} (rune)\n"));
            }
        }

        // Implicits
        if !self.item.implicit_lines.is_empty() {
            out.push_str("--------\n");
            for l in &self.item.implicit_lines {
                if l.starts_with("Grants Skill:") {
                    out.push_str(&format!("{l}\n"));
                } else {
                    let clean = l.trim_end_matches("(implicit)").trim();
                    out.push_str(&format!("{clean} (implicit)\n"));
                }
            }
        }

        // Explicit modifiers
        if !self.item.explicit_mods.is_empty() {
            out.push_str("--------\n");
            for m in &self.item.explicit_mods {
                if m.is_unrevealed_desecrated {
                    let line = if m.slot == AffixSlot::Suffix {
                        "Desecrated Suffix"
                    } else {
                        "Desecrated Prefix"
                    };
                    out.push_str(line);
                    out.push('\n');
                    continue;
                }
                let suffix_tag = if m.is_fractured {
                    " (fractured)"
                } else if m.is_desecrated {
                    " (desecrated)"
                } else {
                    ""
                };
                for subline in m.line.split(" / ") {
                    let clean = subline
                        .trim()
                        .trim_end_matches("(fractured)")
                        .trim_end_matches("(desecrated)")
                        .trim();
                    if !clean.is_empty() {
                        out.push_str(&format!("{clean}{suffix_tag}\n"));
                    }
                }
            }
        }

        // Lock state flags
        if self.item.corrupted {
            out.push_str("--------\nCorrupted\n");
        }
        if self.item.sanctified {
            out.push_str("--------\nSanctified\n");
        }
        if self.item.mirrored {
            out.push_str("--------\nMirrored\n");
        }

        out
    }
}

// ===========================================================================
// Virtual Bench Concrete Roll & Stat Interpolation Helpers
// ===========================================================================

#[allow(clippy::too_many_arguments)]
fn roll_concrete_virtual_mod(
    db: &CraftDatabase,
    item: &CraftItemState,
    pools: &[ModPoolKind],
    allowed_slots: &[AffixSlot],
    ilvl: u8,
    floor: Option<u8>,
    weights: &WeightTable,
    base_bucket: &str,
    rng: &mut SplitMix64,
) -> Option<ResolvedCraftMod> {
    let tag_refs = item.effective_tag_refs();
    let existing_groups: HashSet<&str> = item
        .explicit_mods
        .iter()
        .filter(|m| !m.group.is_empty())
        .map(|m| m.group.as_str())
        .collect();
    let is_jewel = item.item_type.eq_ignore_ascii_case("Jewel");
    let elig = db.eligible_mods_for_item(&tag_refs, ilvl, pools, None, !is_jewel);

    let raw_refs: Vec<&CraftMod> = elig
        .iter()
        .filter(|em| {
            allowed_slots.contains(&em.mod_entry.slot())
                && (em.mod_entry.group.is_empty()
                    || !existing_groups.contains(em.mod_entry.group.as_str()))
                && is_mod_eligible_ordered(em.mod_entry, &tag_refs)
        })
        .map(|em| em.mod_entry)
        .collect();
    let retained_ids: HashSet<&str> = filter_mods_with_floor_and_retention(&raw_refs, ilvl, floor)
        .into_iter()
        .map(|m| m.id.as_str())
        .collect();

    let mut weighted: Vec<(&CraftMod, u8, f64)> = Vec::new();
    let mut total_w = 0.0f64;
    for em in &elig {
        if !retained_ids.contains(em.mod_entry.id.as_str()) {
            continue;
        }
        let (w, _) = weights.mod_weight(em, base_bucket, ALPHA_MID);
        if w > 0.0 {
            total_w += w;
            weighted.push((em.mod_entry, em.tier_rank, w));
        }
    }
    if weighted.is_empty() || total_w <= 0.0 {
        return None;
    }

    let mut pick = rng.next_f64() * total_w;
    let mut chosen = weighted[0];
    for entry in weighted {
        pick -= entry.2;
        if pick <= 0.0 {
            chosen = entry;
            break;
        }
    }
    let roll_pct = rng.next_f64();
    let mut res = craft_mod_to_resolved(chosen.0, roll_pct, false, false, db, item, ilvl);
    res.tier_rank = Some(chosen.1);
    Some(res)
}

#[allow(clippy::too_many_arguments)]
fn unveil_concrete_virtual_mod(
    db: &CraftDatabase,
    item: &CraftItemState,
    side: AffixSlot,
    ilvl: u8,
    floor: Option<u8>,
    echoes: bool,
    weights: &WeightTable,
    base_bucket: &str,
    rng: &mut SplitMix64,
) -> Option<ResolvedCraftMod> {
    let tag_refs = item.effective_tag_refs();
    let existing_groups: HashSet<&str> = item
        .explicit_mods
        .iter()
        .filter(|m| !m.group.is_empty())
        .map(|m| m.group.as_str())
        .collect();
    let elig = db.eligible_mods_for_item(
        &tag_refs,
        ilvl,
        &[ModPoolKind::Item, ModPoolKind::Veiled],
        Some(side),
        true,
    );
    let raw_refs: Vec<&CraftMod> = elig
        .iter()
        .filter(|em| {
            em.mod_entry.group.is_empty() || !existing_groups.contains(em.mod_entry.group.as_str())
        })
        .map(|em| em.mod_entry)
        .collect();
    let retained_ids: HashSet<&str> = filter_mods_with_floor_and_retention(&raw_refs, ilvl, floor)
        .into_iter()
        .map(|m| m.id.as_str())
        .collect();

    let candidates: Vec<(&CraftMod, u8, f64)> = elig
        .iter()
        .filter(|em| retained_ids.contains(em.mod_entry.id.as_str()))
        .map(|em| {
            let (w, _) = weights.mod_weight(em, base_bucket, ALPHA_MID);
            (em.mod_entry, em.tier_rank, w)
        })
        .filter(|(_, _, w)| *w > 0.0)
        .collect();
    if candidates.is_empty() {
        return None;
    }

    let draw_3 = |rng: &mut SplitMix64| -> Vec<(&CraftMod, u8)> {
        let mut used_groups: HashSet<&str> = HashSet::new();
        let mut out = Vec::with_capacity(3);
        for _ in 0..3 {
            let avail_w: f64 = candidates
                .iter()
                .filter(|(m, _, _)| m.group.is_empty() || !used_groups.contains(m.group.as_str()))
                .map(|(_, _, w)| *w)
                .sum();
            if avail_w <= 0.0 {
                break;
            }
            let mut pick = rng.next_f64() * avail_w;
            for &(m, tr, w) in &candidates {
                if !m.group.is_empty() && used_groups.contains(m.group.as_str()) {
                    continue;
                }
                pick -= w;
                if pick <= 0.0 {
                    if !m.group.is_empty() {
                        used_groups.insert(m.group.as_str());
                    }
                    out.push((m, tr));
                    break;
                }
            }
        }
        out
    };

    let mut batch = draw_3(rng);
    if batch.is_empty() {
        return None;
    }
    // With Abyssal Echoes, reroll if no T1/Veiled high-tier mod appeared in batch 1!
    let has_good = batch
        .iter()
        .any(|(m, tr)| *tr == 1 || m.pool == ModPoolKind::Veiled);
    if echoes && !has_good {
        let b2 = draw_3(rng);
        if !b2.is_empty() {
            batch = b2;
        }
    }
    // Choose best tier (preferring Veiled or T1 / highest level)
    batch.sort_by(|a, b| {
        let a_veiled = a.0.pool == ModPoolKind::Veiled;
        let b_veiled = b.0.pool == ModPoolKind::Veiled;
        b_veiled
            .cmp(&a_veiled)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| b.0.level.cmp(&a.0.level))
    });
    let (chosen, tr) = batch[0];
    let roll_pct = rng.next_f64();
    let mut res = craft_mod_to_resolved(chosen, roll_pct, false, true, db, item, ilvl);
    res.tier_rank = Some(tr);
    Some(res)
}

fn pick_essence_mod<'a>(
    db: &'a CraftDatabase,
    outcome: &ResolvedEssenceOutcome,
    rng: &mut SplitMix64,
) -> Result<&'a CraftMod, String> {
    match outcome {
        ResolvedEssenceOutcome::GuaranteedMod(mid) => db
            .find_mod(mid)
            .ok_or_else(|| format!("Essence mod '{mid}' not found in database.")),
        ResolvedEssenceOutcome::AttributeChoice(mids) => {
            if mids.is_empty() {
                return Err("Essence yielded no attribute mods.".to_string());
            }
            let mid = &mids[rng.gen_range_usize(mids.len())];
            db.find_mod(mid)
                .ok_or_else(|| format!("Essence mod '{mid}' not found in database."))
        }
        ResolvedEssenceOutcome::MarkOfTheAbyssalLord => {
            Err("Essence of the Abyss applies Mark of the Abyssal Lord rather than a direct stat mod.".to_string())
        }
    }
}

fn craft_mod_to_resolved(
    cm: &CraftMod,
    roll_pct: f64,
    is_fractured: bool,
    is_desecrated: bool,
    db: &CraftDatabase,
    item: &CraftItemState,
    ilvl: u8,
) -> ResolvedCraftMod {
    let tier_rank = db
        .eligible_mods_for_item(
            &item.effective_tag_refs(),
            ilvl,
            &[cm.pool],
            Some(cm.slot()),
            true,
        )
        .into_iter()
        .find(|em| em.mod_entry.id == cm.id)
        .map(|em| em.tier_rank)
        .or(Some(1));

    ResolvedCraftMod {
        index: item.explicit_mods.len(),
        mod_id: Some(cm.id.clone()),
        group: cm.group.clone(),
        slot: cm.slot(),
        affix_name: if cm.name.is_empty() {
            None
        } else {
            Some(cm.name.clone())
        },
        tier_rank,
        tier_ilvl: Some(cm.level),
        is_fractured,
        is_desecrated,
        is_unrevealed_desecrated: false,
        is_bloodmarked: cm.pool == ModPoolKind::Bloodmarked,
        grants_skill: cm.grants_skill(),
        mod_tags: cm.mod_tags.clone(),
        added_tags: cm.added_tags.clone(),
        line: render_mod_stats_at_roll(&cm.stats, roll_pct),
    }
}

/// Interpolates all `(min-max)` numeric ranges inside a `CraftMod.stats` template slice
/// at `roll_pct` (`0.0` = minimum roll, `0.5` = midpoint, `1.0` = maximum roll).
pub fn render_mod_stats_at_roll(stats: &[String], roll_pct: f64) -> String {
    let pct = roll_pct.clamp(0.0, 1.0);
    let rendered: Vec<String> = stats
        .iter()
        .map(|line| interpolate_stat_line(line, pct))
        .collect();
    rendered.join(" / ")
}

fn interpolate_stat_line(line: &str, pct: f64) -> String {
    let mut out = String::with_capacity(line.len());
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'('
            && let Some(close_rel) = line[i + 1..].find(')')
        {
            let inner = &line[i + 1..i + 1 + close_rel];
            if let Some((lo, hi, has_decimal)) = parse_numeric_range(inner) {
                let val = lo + (hi - lo) * pct;
                if has_decimal {
                    out.push_str(&format!("{val:.1}"));
                } else {
                    out.push_str(&format!("{}", val.round() as i64));
                }
                i += close_rel + 2;
                continue;
            }
        }
        let Some(ch) = line[i..].chars().next() else {
            break;
        };
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn parse_numeric_range(inner: &str) -> Option<(f64, f64, bool)> {
    let s = inner.trim();
    // Find separator `-` after index 0 (so negative start numbers like `-50-30` parse cleanly).
    let dash_pos = s[1..].find('-')? + 1;
    let lo_s = s[..dash_pos].trim();
    let hi_s = s[dash_pos + 1..].trim();
    let lo = lo_s.parse::<f64>().ok()?;
    let hi = hi_s.parse::<f64>().ok()?;
    let has_decimal = lo_s.contains('.') || hi_s.contains('.');
    Some((lo, hi, has_decimal))
}

fn infer_class_plural(item_type: &str) -> &str {
    match item_type {
        "Ring" => "Rings",
        "Amulet" => "Amulets",
        "Belt" => "Belts",
        "Body Armour" => "Body Armours",
        "Helmet" => "Helmets",
        "Gloves" => "Gloves",
        "Boots" => "Boots",
        "Shield" => "Shields",
        "Focus" => "Foci",
        "Wand" => "Wands",
        "Staff" => "Staves",
        "Sceptre" => "Sceptres",
        "Bow" => "Bows",
        "Crossbow" => "Crossbows",
        "Quiver" => "Quivers",
        "Jewel" => "Jewels",
        other if !other.is_empty() => other,
        _ => "Rings",
    }
}

// ===========================================================================
// Unit & Benchmark Tests (`sim.rs`)
// ===========================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::craft::solver::tests::{build_m3_test_economy, build_m3_test_pool};
    use crate::craft::solver::{CraftSolverConfig, CraftTargetSpec, solve_min_ev};

    #[test]
    fn artificial_gap_gt_10pct_triggers_gap_warning() {
        let pool = build_m3_test_pool();
        let eco = build_m3_test_economy();
        let weights = WeightTable::builtin_clean_room();
        let wallet = WalletState::default();
        let item = CraftItemState::parse(
            "Item Class: Rings\nRarity: Magic\nRuby Ring of the Whelpling\n--------\nItem Level: 82\n--------\n{ Suffix Modifier \"of the Whelpling\" (Tier: 3) }\n+8% to Fire Resistance\n",
            Some(&pool),
        );
        let targets = vec![CraftTargetSpec {
            group: "IncreasedLife".into(),
            label: "T2+ Life".into(),
            affix_type: AffixSlot::Prefix,
            min_tier: 2,
            min_ilvl: 54,
            essence_mod_id: Some("IncreasedLife7".into()),
            trade_hashes: vec!["3299347043".into()],
            min_roll_floor: Some(100.0),
        }];
        let mut pol = solve_min_ev(
            &pool,
            &item,
            &targets,
            &weights,
            &wallet,
            Some(&eco),
            &CraftSolverConfig::default(),
        );
        // Inject artificial 25% underestimate in abstract_ev_ex -> gap warning MUST fire!
        pol.abstract_ev_ex = 5.0; // real Greater Essence cost is 8.0 Ex -> 37.5% gap!
        let mc = verify_policy_mc(&pol, &item, &pool, &weights, &wallet, Some(&eco), 10_000, 99);
        assert!(mc.abstract_vs_concrete_gap_pct > 10.0);
        assert!(
            mc.gap_warning.is_some(),
            "gap_warning must fire whenever |mean - abstract_ev| / max(1, mean) > 10%"
        );

        // And check threshold helper directly at 9% (no warning) vs 11% (warning)
        let (pct9, w9) = evaluate_mc_gap_warning(100.0, 91.0);
        assert!((pct9 - 9.0).abs() < 1e-6);
        assert!(w9.is_none());
        let (pct11, w11) = evaluate_mc_gap_warning(100.0, 89.0);
        assert!((pct11 - 11.0).abs() < 1e-6);
        assert!(w11.is_some());
    }

    #[test]
    fn virtual_bench_actions_undo_cap_reset_and_clipboard_roundtrip() {
        let pool = build_m3_test_pool();
        let eco = build_m3_test_economy();
        let weights = WeightTable::builtin_clean_room();

        let item = CraftItemState::parse(
            "Item Class: Rings\nRarity: Normal\nBreach Ring\n--------\nItem Level: 82\n--------\n+20% to Maximum Quality (implicit)\n",
            Some(&pool),
        );
        let mut bench = VirtualBenchState::from_item(item, 2026);
        assert_eq!(bench.item.max_quality, 40);

        // 1. Transmute -> Magic
        let r1 = bench
            .apply_action(&CraftPlanAction::Transmute, &pool, &weights, Some(&eco))
            .expect("transmute should succeed");
        assert_eq!(bench.item.rarity, ItemRarity::Magic);
        assert_eq!(bench.item.explicit_mods.len(), 1);
        assert!(r1.cost_ex > 0.0);

        // 2. Augment -> 2-mod Magic
        bench
            .apply_action(&CraftPlanAction::Augment, &pool, &weights, Some(&eco))
            .expect("augment should succeed");
        assert_eq!(bench.item.explicit_mods.len(), 2);

        // 3. Regal -> 3-mod Rare
        bench
            .apply_action(&CraftPlanAction::Regal, &pool, &weights, Some(&eco))
            .expect("regal should succeed");
        assert_eq!(bench.item.rarity, ItemRarity::Rare);
        assert_eq!(bench.item.explicit_mods.len(), 3);

        // 4. Stage unrevealed Desecrated -> 4 mods -> Fracture Orb (1/3 trick!)
        bench
            .apply_action(
                &CraftPlanAction::DesecrateStageUnrevealed {
                    bone_tier: AbyssalBoneTier::Preserved,
                    necro: None,
                },
                &pool,
                &weights,
                Some(&eco),
            )
            .expect("staging unrevealed desecrated should succeed");
        assert_eq!(bench.item.explicit_mods.len(), 4);
        assert!(bench.item.has_unrevealed_desecrated());

        let r_frac = bench
            .apply_action(&CraftPlanAction::FractureOrb, &pool, &weights, Some(&eco))
            .expect("fracture orb on 3 normal + 1 unrevealed desecrated must succeed");
        assert!(r_frac.summary.contains("33.3%"));
        assert!(bench.item.has_fractured());
        assert!(
            !bench
                .item
                .explicit_mods
                .iter()
                .any(|m| m.is_unrevealed_desecrated && m.is_fractured),
            "Unrevealed Desecrated mod must NEVER be fractured!"
        );

        // 5. Catalyst quality on Breach Ring respects 40% cap + Clipboard text roundtrips cleanly!
        bench.set_catalyst(Some("Life and Mana".to_string()), 40);
        assert_eq!(bench.catalyst_quality, 40);
        let clip = bench.to_pob_clipboard_text();
        assert!(clip.contains("Quality (Life and Mana Modifiers): +40% (augmented)"));
        assert!(clip.contains("(fractured)"));
        assert!(clip.contains("Desecrated Prefix") || clip.contains("Desecrated Suffix"));

        let reparsed = CraftItemState::parse(&clip, Some(&pool));
        assert_eq!(reparsed.base_name, "Breach Ring");
        assert_eq!(reparsed.rarity, ItemRarity::Rare);
        assert_eq!(reparsed.quality, 40);
        assert!(reparsed.has_fractured());
        assert!(reparsed.has_unrevealed_desecrated());
        assert_eq!(reparsed.explicit_mods.len(), 4);

        // 6. Undo restores previous catalyst + fracture state accurately
        assert!(bench.undo());
        assert_eq!(bench.catalyst_quality, 0);
        assert!(bench.undo());
        assert!(!bench.item.has_fractured());

        // 7. Reset restores exact initial Normal Breach Ring and clears spent ledger
        bench.reset();
        assert_eq!(bench.item.rarity, ItemRarity::Normal);
        assert!(bench.item.explicit_mods.is_empty());
        assert_eq!(bench.total_spent_ex, 0.0);
        assert!(bench.undo_stack.is_empty());
        assert!(!bench.undo());

        // 8. Undo stack cap strictly enforced at 50 entries!
        for i in 0..65u8 {
            bench.set_catalyst(Some("Life".to_string()), i % 40);
        }
        assert_eq!(bench.undo_stack.len(), MAX_UNDO_STACK);
    }

    #[test]
    fn what_if_mod_editor_add_edit_roll_remove_and_error_guards() {
        let pool = build_m3_test_pool();
        let item = CraftItemState::parse(
            "Item Class: Rings\nRarity: Rare\nTest Loop\nRuby Ring\n--------\nItem Level: 82\n",
            Some(&pool),
        );
        let mut bench = VirtualBenchState::from_item(item, 77);

        // Add T1 Life at min roll (0.0 -> +140)
        bench
            .add_what_if_mod("IncreasedLife9", 0.0, &pool)
            .expect("add T1 Life");
        assert_eq!(bench.item.explicit_mods[0].line, "+140 to maximum Life");

        // Edit roll to max (1.0 -> +159) and mid (0.5 -> +150)
        bench
            .edit_what_if_roll(0, 1.0, &pool)
            .expect("edit to max roll");
        assert_eq!(bench.item.explicit_mods[0].line, "+159 to maximum Life");

        bench
            .edit_what_if_roll(0, 0.5, &pool)
            .expect("edit to mid roll");
        assert_eq!(bench.item.explicit_mods[0].line, "+150 to maximum Life");

        // Duplicate group rejected cleanly
        assert!(bench.add_what_if_mod("IncreasedLife7", 1.0, &pool).is_err());

        // Remove mod cleanly
        bench.remove_what_if_mod(0).expect("remove mod 0");
        assert!(bench.item.explicit_mods.is_empty());
        assert!(bench.remove_what_if_mod(0).is_err());

        // Corrupted item refuses virtual actions cleanly (zero panics!)
        let corr = CraftItemState::parse(
            "Item Class: Rings\nRarity: Rare\nDead Band\nRuby Ring\n--------\nItem Level: 82\n--------\n+40 to maximum Life\n--------\nCorrupted\n",
            Some(&pool),
        );
        let mut c_bench = VirtualBenchState::from_item(corr, 1);
        assert!(
            c_bench
                .apply_action(
                    &CraftPlanAction::Exalt,
                    &pool,
                    &WeightTable::builtin_clean_room(),
                    None
                )
                .is_err()
        );
    }

    #[test]
    fn bench_10k_concrete_mc_only() {
        let pool = build_m3_test_pool();
        let eco = build_m3_test_economy();
        let weights = WeightTable::builtin_clean_room();
        let wallet = WalletState::default();
        let item = CraftItemState::parse(
            "Item Class: Rings\nRarity: Normal\nRuby Ring\n--------\nItem Level: 82\n",
            Some(&pool),
        );
        let targets = vec![
            CraftTargetSpec {
                group: "IncreasedLife".into(),
                label: "T2+ Life".into(),
                affix_type: AffixSlot::Prefix,
                min_tier: 2,
                min_ilvl: 54,
                essence_mod_id: Some("IncreasedLife7".into()),
                trade_hashes: vec!["3299347043".into()],
                min_roll_floor: Some(100.0),
            },
            CraftTargetSpec {
                group: "FireResistance".into(),
                label: "T1 Fire Res".into(),
                affix_type: AffixSlot::Suffix,
                min_tier: 1,
                min_ilvl: 80,
                essence_mod_id: None,
                trade_hashes: vec!["3372524247".into()],
                min_roll_floor: Some(41.0),
            },
        ];
        let pol = solve_min_ev(
            &pool,
            &item,
            &targets,
            &weights,
            &wallet,
            Some(&eco),
            &CraftSolverConfig::default(),
        );
        let mc = verify_policy_mc(&pol, &item, &pool, &weights, &wallet, Some(&eco), 10_000, 1337);
        println!(
            "[bench_10k_concrete_mc_only] trials={} elapsed={:.2}ms mean={:.2}Ex p50={:.2}Ex p90={:.2}Ex gap={:.2}%",
            mc.trials, mc.elapsed_ms, mc.mean_ex, mc.p50_ex, mc.p90_ex, mc.abstract_vs_concrete_gap_pct
        );
        assert_eq!(mc.trials, 10_000);
        assert!(mc.success_rate > 0.99);
        #[cfg(not(debug_assertions))]
        assert!(
            mc.elapsed_ms < 25.0,
            "10k Concrete MC took {:.2} ms in release (expected < 25 ms)!",
            mc.elapsed_ms
        );
    }

    #[test]
    fn virtual_bench_error_rollback_jewel_bone_guard_and_perfect_essence_dup_group_guard() {
        let pool = build_m3_test_pool();
        let eco = build_m3_test_economy();
        let weights = WeightTable::builtin_clean_room();

        // 1. PerfectEssence duplicate group guard + full undo rollback preserves removed mod!
        let ring_with_life = CraftItemState::parse(
            "Item Class: Rings\nRarity: Rare\nVital Band\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Vigorous\" (Tier: 1) }\n+150 to maximum Life (fractured)\n{ Suffix Modifier \"of the Whelpling\" (Tier: 3) }\n+8% to Fire Resistance\n",
            Some(&pool),
        );
        let mut bench = VirtualBenchState::from_item(ring_with_life, 42);
        let before_mods: Vec<String> = bench
            .item
            .explicit_mods
            .iter()
            .map(|m| m.line.clone())
            .collect();
        let err = bench.apply_action(
            &CraftPlanAction::PerfectEssence {
                essence_id: "Metadata/Items/Currency/CurrencyPerfectEssenceLife".into(),
                target_idx: 0,
                crystallisation: Some(AffixSlot::Suffix),
            },
            &pool,
            &weights,
            Some(&eco),
        );
        assert!(
            err.is_err(),
            "PerfectEssence must reject duplicate mod group 'IncreasedLife'"
        );
        let after_mods: Vec<String> = bench
            .item
            .explicit_mods
            .iter()
            .map(|m| m.line.clone())
            .collect();
        assert_eq!(
            after_mods, before_mods,
            "Mid-action error must roll back cleanly and preserve the previously removed suffix mod!"
        );
        assert_eq!(bench.total_spent_ex, 0.0);
        assert!(bench.step_log.is_empty());
        assert!(bench.undo_stack.is_empty());

        // 2. DesecrateBone & DesecrateStageUnrevealed reject Jewels cleanly!
        let mut jewel = CraftItemState::parse(
            "Item Class: Jewels\nRarity: Rare\nCrimson Jewel\n--------\nItem Level: 82\n--------\n+10% to Fire Resistance\n",
            Some(&pool),
        );
        jewel.item_type = "Jewel".to_string();
        let mut j_bench = VirtualBenchState::from_item(jewel, 99);
        assert!(
            j_bench
                .apply_action(
                    &CraftPlanAction::DesecrateBone {
                        bone_tier: AbyssalBoneTier::Preserved,
                        necro: None,
                        echoes: false,
                    },
                    &pool,
                    &weights,
                    Some(&eco),
                )
                .is_err(),
            "DesecrateBone must reject Jewels"
        );
        assert!(
            j_bench
                .apply_action(
                    &CraftPlanAction::DesecrateStageUnrevealed {
                        bone_tier: AbyssalBoneTier::Preserved,
                        necro: None,
                    },
                    &pool,
                    &weights,
                    Some(&eco),
                )
                .is_err(),
            "DesecrateStageUnrevealed must reject Jewels"
        );
        assert_eq!(j_bench.item.explicit_mods.len(), 1);
    }

    #[test]
    fn trade_owned_free_mc_charges_base_cost_on_restart_fresh_base() {
        let pool = build_m3_test_pool();
        let eco = build_m3_test_economy();
        let weights = WeightTable::builtin_clean_room();

        // Start on a permanently bricked Rare Ruby Ring with FRACTURED low-tier Life (`IncreasedLife1`,
        // iLv 1 < 54): since `IncreasedLife` is fractured at low tier, NO orb can ever remove it or
        // roll T2+ Life on this base, so `RestartFreshBase` is uniquely optimal on Step 0!
        let bricked_ring = CraftItemState::parse(
            "Item Class: Rings\nRarity: Rare\nBroken Band\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Hale\" (Tier: 4) }\n+10 to maximum Life (fractured)\n",
            Some(&pool),
        );
        let targets = vec![CraftTargetSpec {
            group: "IncreasedLife".into(),
            label: "T2+ Life".into(),
            affix_type: AffixSlot::Prefix,
            min_tier: 2,
            min_ilvl: 54,
            essence_mod_id: Some("IncreasedLife7".into()),
            trade_hashes: vec!["3299347043".into()],
            min_roll_floor: None,
        }];
        let mut trade_owned_free = WalletState::new("Conquerors of Wraeclast");
        trade_owned_free.mode = BudgetMode::TradeLiquid;
        trade_owned_free.valuation = WalletValuationMode::OwnedFree;
        trade_owned_free.budget_ex = Some(500.0);
        // Own plenty of Transmutes + Greater Transmutes + Greater Essences so ONLY restarting
        // onto a fresh base costs Exalts!
        trade_owned_free.add_to_stack("Orb of Transmutation", 50);
        trade_owned_free.add_to_stack("Greater Orb of Transmutation", 50);
        trade_owned_free.add_to_stack("Orb of Augmentation", 50);
        trade_owned_free.add_to_stack("Greater Essence of the Body", 50);

        let cfg = CraftSolverConfig {
            base_cost_ex: 25.0,
            base_stock_ssf: 3,
            ..CraftSolverConfig::default()
        };
        let pol = solve_min_ev(
            &pool,
            &bricked_ring,
            &targets,
            &weights,
            &trade_owned_free,
            Some(&eco),
            &cfg,
        );
        assert!(pol.feasible);
        assert_eq!(
            pol.select_action(
                &CraftAbstractState::project_from_concrete(&bricked_ring, &targets),
                true,
                None,
            ),
            Some(&CraftPlanAction::RestartFreshBase),
            "Fractured low-tier Life ring must restart on fresh base"
        );
        let mc = verify_policy_mc(
            &pol,
            &bricked_ring,
            &pool,
            &weights,
            &trade_owned_free,
            Some(&eco),
            500,
            777,
        );
        assert!(mc.success_rate > 0.99);
        assert!(
            mc.mean_ex >= 24.9,
            "Trade OwnedFree MUST charge base_cost_ex (25 Ex) on RestartFreshBase instead of granting 3 free SSF bases, got mean_ex={:.2}",
            mc.mean_ex
        );
    }

    #[test]
    fn virtual_bench_step_log_capped_at_100_across_150_steps_with_clean_undo() {
        let pool = build_m3_test_pool();
        let eco = build_m3_test_economy();
        let weights = WeightTable::builtin_clean_room();
        let item = CraftItemState::parse(
            "Item Class: Rings\nRarity: Normal\nRuby Ring\n--------\nItem Level: 82\n",
            Some(&pool),
        );
        let mut bench = VirtualBenchState::from_item(item, 12345);

        // Execute 150 steps (75 x Transmute + RestartFreshBase pairs)
        for _ in 0..75 {
            bench
                .apply_action(&CraftPlanAction::Transmute, &pool, &weights, Some(&eco))
                .expect("transmute succeeds");
            bench
                .apply_action(
                    &CraftPlanAction::RestartFreshBase,
                    &pool,
                    &weights,
                    Some(&eco),
                )
                .expect("restart succeeds");
        }
        assert_eq!(bench.step_log.len(), MAX_STEP_LOG);
        assert_eq!(bench.step_log.first().unwrap().step_num, 51);
        assert_eq!(bench.step_log.last().unwrap().step_num, 150);
        assert_eq!(bench.next_step_num, 151);

        // Undo removes step 150 cleanly and restores monotonic next_step_num = 150
        assert!(bench.undo());
        assert_eq!(bench.step_log.len(), MAX_STEP_LOG - 1);
        assert_eq!(bench.step_log.last().unwrap().step_num, 149);
        assert_eq!(bench.next_step_num, 150);

        // Next action gets step_num 150 again
        bench
            .apply_action(
                &CraftPlanAction::RestartFreshBase,
                &pool,
                &weights,
                Some(&eco),
            )
            .expect("re-applied restart succeeds");
        assert_eq!(bench.step_log.len(), MAX_STEP_LOG);
        assert_eq!(bench.step_log.last().unwrap().step_num, 150);
    }
}
