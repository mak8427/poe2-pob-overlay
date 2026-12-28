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
use std::fmt;

/// Structured error type for Virtual Crafting Bench actions, What-If edits, and craft Trade2 queries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CraftSimError {
    ItemLocked { reason: String },
    InvalidRarity { detail: &'static str },
    NoOpenSlot { detail: String },
    NoRemovableMod { detail: &'static str },
    ModConflict { detail: String },
    IlvlConstraint { detail: &'static str },
    ModNotFound { mod_id: String },
    IndexOutOfBounds { index: usize },
    InvalidAction { detail: &'static str },
    InvalidTradeTarget { detail: String },
}

impl fmt::Display for CraftSimError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ItemLocked { reason } => f.write_str(reason),
            Self::InvalidRarity { detail } => f.write_str(detail),
            Self::NoOpenSlot { detail } => f.write_str(detail),
            Self::NoRemovableMod { detail } => f.write_str(detail),
            Self::ModConflict { detail } => f.write_str(detail),
            Self::IlvlConstraint { detail } => f.write_str(detail),
            Self::ModNotFound { mod_id } => {
                write!(f, "Modifier '{mod_id}' not found in database.")
            }
            Self::IndexOutOfBounds { index } => {
                write!(f, "Mod index {index} out of bounds.")
            }
            Self::InvalidAction { detail } => f.write_str(detail),
            Self::InvalidTradeTarget { detail } => f.write_str(detail),
        }
    }
}

impl std::error::Error for CraftSimError {}
use std::time::Instant;

use crate::data::{
    AffixSlot, CraftBase, CraftMod, CraftPool, EssenceResolver, ModPoolKind, ResolvedEssenceOutcome,
};
use crate::item_state::{CraftItemState, ItemRarity, ResolvedCraftMod};
use crate::rules::{
    AbyssalBoneTier, ChaosOmens, CurrencyOrb, SideOmen, alchemy_affix_splits,
    chaos_add_possible_slots, chaos_removal_distribution, collect_item_homogenising_tags,
    evaluate_fracturing_orb, filter_homogenising_pool_with_pool,
    filter_mods_with_floor_and_retention, orb_level_floor,
};
use crate::solver::{
    CraftAbstractState, CraftPlanAction, FloorBucket, MAX_TARGETS, SSF_BASE_STOCK_KEY, SolveMode,
    SolvedCraftPolicy, action_cost_ex, concrete_mod_matches_target,
};
use crate::wallet::{BudgetMode, WalletState, WalletValuationMode, canonicalize_currency_name};
use crate::weights::{ALPHA_MID, WeightTable, normalize_base_bucket};
use poe2_price::economy::EconomySnapshot;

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
            "10k trial mean ({mean_ex:.1} Ex) differs from plan EV ({abstract_ev_ex:.1} Ex) by {pct:.1}% (>10%). Trust the 10k trial percentiles above."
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
    /// Precomputed bitmask of homogenising `mod_tags` (populated only when legacy omens enabled).
    homog_tag_mask: u64,
}

/// O(1) Vose Alias Table for discrete weighted sampling (`~3.3 ns/draw` vs `8.6 ns/draw` CDF binary search).
#[derive(Debug, Clone)]
struct FloorSlice {
    mod_indices: Vec<u16>,
    prob: Vec<f32>,
    alias: Vec<u16>,
    total_w: f64,
}

impl FloorSlice {
    fn from_weighted(mod_indices: Vec<u16>, weights: &[f64], total_w: f64) -> Self {
        let n = mod_indices.len();
        if n == 0 || total_w <= 0.0 {
            return Self {
                mod_indices: Vec::new(),
                prob: Vec::new(),
                alias: Vec::new(),
                total_w: 0.0,
            };
        }
        let mut prob = vec![1.0f32; n];
        let mut alias = vec![0u16; n];
        let mut scaled: Vec<f64> = weights
            .iter()
            .map(|&w| (w * (n as f64)) / total_w)
            .collect();
        let mut small: Vec<usize> = Vec::with_capacity(n);
        let mut large: Vec<usize> = Vec::with_capacity(n);
        for (i, &sc) in scaled.iter().enumerate() {
            if sc < 1.0 {
                small.push(i);
            } else {
                large.push(i);
            }
        }
        while let (Some(s), Some(l)) = (small.pop(), large.pop()) {
            prob[s] = scaled[s] as f32;
            alias[s] = l as u16;
            scaled[l] = (scaled[l] + scaled[s]) - 1.0;
            if scaled[l] < 1.0 {
                small.push(l);
            } else {
                large.push(l);
            }
        }
        for l in large {
            prob[l] = 1.0;
            alias[l] = l as u16;
        }
        for s in small {
            prob[s] = 1.0;
            alias[s] = s as u16;
        }
        Self {
            mod_indices,
            prob,
            alias,
            total_w,
        }
    }

    #[inline]
    fn sample(&self, rng: &mut SplitMix64) -> u16 {
        let n = self.mod_indices.len();
        let r = rng.next_u64();
        let i = (((r as u32) as u64 * (n as u64)) >> 32) as usize;
        let u = ((r >> 40) as f32) * (1.0 / ((1u32 << 24) as f32));
        if u < self.prob[i] {
            self.mod_indices[i]
        } else {
            self.mod_indices[self.alias[i] as usize]
        }
    }
}

#[derive(Debug, Clone)]
struct ConcreteSimPool {
    mods: Vec<SimMod>,
    base_neg_mask: u32,
    target_blocker_masks: [u32; MAX_TARGETS],
    /// Flat 24-entry table indexed by `sim_slice_idx(is_suffix, include_veiled, floor)`.
    slices: Vec<Option<FloorSlice>>,
    max_p: u8,
    max_s: u8,
    magic_max_p: u8,
    magic_max_s: u8,
    k: usize,
    l_min: u8,
    has_elem_lock: bool,
    alchemy_splits: Vec<(u8, u8)>,
}

#[inline]
const fn sim_slice_idx(is_suffix: bool, include_veiled: bool, floor: FloorBucket) -> usize {
    (is_suffix as usize) * 12 + (include_veiled as usize) * 6 + floor.idx()
}

/// Compact 12-byte modifier instance (replaces 24-byte layout; 8 instances = 96 B).
#[derive(Debug, Clone, Copy)]
struct SimModInst {
    adds_neg_mask: u32,
    group_id: u16,
    sim_idx: u16,
    level: u8,
    target_idx: i8,
    blocks_target_mask: u8,
    /// Bit 0 = fractured, Bit 1 = desecrated, Bit 2 = unrevealed desec, Bits 3..5 = slot.
    flags: u8,
}

impl SimModInst {
    const FLAG_FRACTURED: u8 = 1 << 0;
    const FLAG_DESECRATED: u8 = 1 << 1;
    const FLAG_UNREVEALED: u8 = 1 << 2;
    const SLOT_SHIFT: u8 = 3;

    #[inline]
    const fn encode_slot(slot: AffixSlot) -> u8 {
        match slot {
            AffixSlot::Prefix => 1,
            AffixSlot::Suffix => 2,
            _ => 0,
        }
    }

    #[inline]
    #[allow(clippy::too_many_arguments)]
    const fn new(
        group_id: u16,
        sim_idx: u16,
        slot: AffixSlot,
        level: u8,
        target_idx: i8,
        blocks_target_mask: u8,
        is_fractured: bool,
        is_desecrated: bool,
        is_unrevealed_desec: bool,
        adds_neg_mask: u32,
    ) -> Self {
        let flags = (is_fractured as u8)
            | ((is_desecrated as u8) << 1)
            | ((is_unrevealed_desec as u8) << 2)
            | (Self::encode_slot(slot) << Self::SLOT_SHIFT);
        Self {
            adds_neg_mask,
            group_id,
            sim_idx,
            level,
            target_idx,
            blocks_target_mask,
            flags,
        }
    }

    #[inline]
    const fn from_sim_mod(
        sim_idx: u16,
        sm: &SimMod,
        is_fractured: bool,
        is_desecrated: bool,
    ) -> Self {
        Self::new(
            sm.group_id,
            sim_idx,
            sm.slot,
            sm.level,
            sm.target_idx,
            sm.blocks_target_mask,
            is_fractured,
            is_desecrated,
            false,
            sm.adds_neg_mask,
        )
    }

    #[inline]
    const fn slot(self) -> AffixSlot {
        match (self.flags >> Self::SLOT_SHIFT) & 3 {
            1 => AffixSlot::Prefix,
            2 => AffixSlot::Suffix,
            _ => AffixSlot::Unknown,
        }
    }

    #[inline]
    const fn is_fractured(self) -> bool {
        (self.flags & Self::FLAG_FRACTURED) != 0
    }

    #[inline]
    const fn is_desecrated(self) -> bool {
        (self.flags & Self::FLAG_DESECRATED) != 0
    }

    #[inline]
    const fn is_unrevealed_desec(self) -> bool {
        (self.flags & Self::FLAG_UNREVEALED) != 0
    }
}

/// Compact 108-byte concrete item representation with O(1) fractured/desecrated/unrevealed counts.
#[derive(Debug, Clone, Copy)]
struct SimItem {
    mods: [SimModInst; 8],
    neg_mask: u32,
    rarity: u8,
    len: u8,
    p_cnt: u8,
    s_cnt: u8,
    target_mask: u8,
    frac_cnt: u8,
    desec_cnt: u8,
    unrev_cnt: u8,
}

impl SimItem {
    const fn empty(rarity: u8) -> Self {
        const EMPTY_MOD: SimModInst = SimModInst {
            adds_neg_mask: 0,
            group_id: u16::MAX,
            sim_idx: u16::MAX,
            level: 0,
            target_idx: -1,
            blocks_target_mask: 0,
            flags: 0,
        };
        Self {
            mods: [EMPTY_MOD; 8],
            neg_mask: 0,
            rarity,
            len: 0,
            p_cnt: 0,
            s_cnt: 0,
            target_mask: 0,
            frac_cnt: 0,
            desec_cnt: 0,
            unrev_cnt: 0,
        }
    }

    #[inline]
    fn push(&mut self, inst: SimModInst) {
        if (self.len as usize) < 8 {
            self.mods[self.len as usize] = inst;
            self.len += 1;
            let slot = inst.slot();
            if slot == AffixSlot::Prefix {
                self.p_cnt += 1;
            } else if slot == AffixSlot::Suffix {
                self.s_cnt += 1;
            }
            if inst.is_fractured() {
                self.frac_cnt += 1;
            }
            if inst.is_desecrated() || inst.is_unrevealed_desec() {
                self.desec_cnt += 1;
            }
            if inst.is_unrevealed_desec() {
                self.unrev_cnt += 1;
            }
            if inst.target_idx >= 0 && !inst.is_unrevealed_desec() {
                self.target_mask |= 1u8 << (inst.target_idx as u8);
            }
            self.neg_mask |= inst.adds_neg_mask;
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
        let slot = removed.slot();
        if slot == AffixSlot::Prefix {
            self.p_cnt = self.p_cnt.saturating_sub(1);
        } else if slot == AffixSlot::Suffix {
            self.s_cnt = self.s_cnt.saturating_sub(1);
        }
        if removed.is_fractured() {
            self.frac_cnt = self.frac_cnt.saturating_sub(1);
        }
        if removed.is_desecrated() || removed.is_unrevealed_desec() {
            self.desec_cnt = self.desec_cnt.saturating_sub(1);
        }
        if removed.is_unrevealed_desec() {
            self.unrev_cnt = self.unrev_cnt.saturating_sub(1);
        }
        if removed.target_idx >= 0 && !removed.is_unrevealed_desec() {
            let mut tm = 0u8;
            for m in self.mods.iter().take(last) {
                if m.target_idx >= 0 && !m.is_unrevealed_desec() {
                    tm |= 1u8 << (m.target_idx as u8);
                }
            }
            self.target_mask = tm;
        }
        if removed.adds_neg_mask != 0 {
            let mut nm = 0u32;
            for m in self.mods.iter().take(last) {
                nm |= m.adds_neg_mask;
            }
            self.neg_mask = nm;
        }
        removed
    }

    #[inline]
    fn fracture_at(&mut self, idx: usize) {
        if idx < (self.len as usize) && !self.mods[idx].is_fractured() {
            self.mods[idx].flags |= SimModInst::FLAG_FRACTURED;
            self.frac_cnt += 1;
        }
    }

    #[inline]
    fn prefix_count(&self) -> u8 {
        self.p_cnt
    }

    #[inline]
    fn suffix_count(&self) -> u8 {
        self.s_cnt
    }

    #[inline]
    fn has_fractured(&self) -> bool {
        self.frac_cnt > 0
    }

    #[inline]
    fn has_desecrated(&self) -> bool {
        self.desec_cnt > 0
    }

    #[inline]
    fn has_unrevealed_desecrated(&self) -> bool {
        self.unrev_cnt > 0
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
        base_neg_mask | self.neg_mask
    }

    #[inline]
    fn current_homog_mask(&self, sp: &ConcreteSimPool) -> u64 {
        let mut mask = 0u64;
        for m in self.mods.iter().take(self.len as usize) {
            if (m.sim_idx as usize) < sp.mods.len() {
                mask |= sp.mods[m.sim_idx as usize].homog_tag_mask;
            }
        }
        mask
    }

    #[inline]
    fn target_mask(&self) -> u8 {
        self.target_mask
    }

    #[inline]
    fn is_goal(&self, k: usize) -> bool {
        let goal_mask = if k == 0 {
            0
        } else {
            (1u8 << k.min(MAX_TARGETS)) - 1
        };
        (self.target_mask & goal_mask) == goal_mask
    }

    /// Zero-allocation, zero-copy `&self` exact projection of concrete `SimItem` to `CraftAbstractState`.
    fn project_abstract(&self, sim_pool: &ConcreteSimPool) -> CraftAbstractState {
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
            let slot = m.slot();
            if m.is_unrevealed_desec() {
                if desec_state == 0 {
                    desec_state = if slot == AffixSlot::Suffix { 2 } else { 1 };
                }
                continue;
            }
            if m.target_idx >= 0 {
                let ti = m.target_idx as u8;
                target_mask |= 1u8 << ti;
                if m.is_fractured() && frac_slot == 0 {
                    frac_slot = ti + 1;
                }
                if m.is_desecrated() && desec_state == 0 {
                    desec_state = 3 + ti;
                }
                continue;
            }
            // Precomputed `blocks_target_mask` (zero inner loop per mod!)
            blocked_target_mask |= m.blocks_target_mask;
            let is_low = m.level < sim_pool.l_min;
            if m.is_fractured() && frac_slot == 0 {
                frac_slot = if slot == AffixSlot::Suffix {
                    CraftAbstractState::frac_junk_s(k)
                } else {
                    CraftAbstractState::frac_junk_p(k)
                };
                if m.is_desecrated() && desec_state == 0 {
                    desec_state = CraftAbstractState::desec_frac_junk(k);
                }
                continue;
            }
            if m.is_desecrated() && desec_state == 0 {
                desec_state = match (slot, is_low) {
                    (AffixSlot::Suffix, true) => CraftAbstractState::desec_rev_junk_s_low(k),
                    (AffixSlot::Suffix, false) => CraftAbstractState::desec_rev_junk_s_high(k),
                    (_, true) => CraftAbstractState::desec_rev_junk_p_low(k),
                    (_, false) => CraftAbstractState::desec_rev_junk_p_high(k),
                };
                continue;
            }
            match (slot, is_low) {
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
    /// Builds `ConcreteSimPool`, initial `SimItem`, and per-action `act_essence_mods` using
    /// borrowed `&str` maps and policy-scoped `FloorSlice` construction (P6-10 + R7-4).
    fn build(
        policy: &SolvedCraftPolicy,
        item: &CraftItemState,
        db: &CraftDatabase,
        _weights: &WeightTable,
    ) -> (Self, SimItem, Vec<Vec<u16>>) {
        let model = &policy.model;
        let k = policy.targets.len().min(MAX_TARGETS);
        let ilvl = model.ilvl;
        let is_jewel = item.item_type.eq_ignore_ascii_case("Jewel");
        let base_meta: Option<&CraftBase> = db.find_base(&item.base_name);

        let base_tag_refs: HashSet<&str> = if let Some(b) = base_meta {
            db.base_tags_iter(b).collect()
        } else {
            let mut t: HashSet<&str> = item.effective_tags.iter().map(String::as_str).collect();
            for m in &item.explicit_mods {
                for at in &m.added_tags {
                    t.remove(at.as_str());
                }
            }
            t
        };

        // Reuse precomputed `(mod_idx, tier_rank, weight)` from `BasePoolModel`!
        let cached_elig = &model.cached_base_elig;

        // Borrowed dynamic negative-tag bit index (zero String clones!).
        let mut neg_tag_index: HashMap<&str, u32> = HashMap::new();
        fn register_neg<'a>(map: &mut HashMap<&'a str, u32>, tag: &'a str) -> u32 {
            let len = map.len();
            if let Some(&bit) = map.get(tag) {
                return bit;
            }
            if len >= 32 {
                return 0;
            }
            let bit = 1u32 << (len as u32);
            map.insert(tag, bit);
            bit
        }

        for &(midx, _, _) in cached_elig {
            if let Some(m) = db.mods.get(midx as usize) {
                for at in db.mod_added_tags_iter(m) {
                    if at.starts_with("no_") {
                        register_neg(&mut neg_tag_index, at);
                    }
                }
            }
        }
        for blist in &model.target_elem_blockers {
            for b in blist {
                register_neg(&mut neg_tag_index, b.as_str());
            }
        }
        for m in &item.explicit_mods {
            for at in &m.added_tags {
                if at.starts_with("no_") {
                    register_neg(&mut neg_tag_index, at.as_str());
                }
            }
        }
        let mut base_neg_mask = 0u32;
        for &t in &base_tag_refs {
            if let Some(&bit) = neg_tag_index.get(t) {
                base_neg_mask |= bit;
            }
        }
        let mut target_blocker_masks = [0u32; MAX_TARGETS];
        for i in 0..k {
            let mut mask = 0u32;
            for b in &model.target_elem_blockers[i] {
                if let Some(&bit) = neg_tag_index.get(b.as_str()) {
                    mask |= bit;
                }
            }
            target_blocker_masks[i] = mask;
        }

        // Borrowed homogenising mod_tags bitmask (populated only when legacy omens enabled)
        let track_homog = policy.config.rules_config.allow_legacy_standard_omens;
        let mut homog_tag_index: HashMap<&str, u64> = HashMap::new();
        fn calc_homog_mask_iter<'a, I: Iterator<Item = &'a str>>(
            track_homog: bool,
            homog_tag_index: &mut HashMap<&'a str, u64>,
            tags: I,
        ) -> u64 {
            if !track_homog {
                return 0;
            }
            let mut mask = 0u64;
            for t in tags {
                if t.is_empty()
                    || t.eq_ignore_ascii_case("unveiled_mod")
                    || t.eq_ignore_ascii_case("amanamu_mod")
                    || t.eq_ignore_ascii_case("ulaman_mod")
                    || t.eq_ignore_ascii_case("kurgal_mod")
                    || t.eq_ignore_ascii_case("default")
                {
                    continue;
                }
                let bit = if let Some(&b) = homog_tag_index.get(t) {
                    b
                } else if homog_tag_index.len() < 64 {
                    let b = 1u64 << (homog_tag_index.len() as u32);
                    homog_tag_index.insert(t, b);
                    b
                } else {
                    0
                };
                mask |= bit;
            }
            mask
        }

        // Index all eligible mods + essence-only mods with borrowed `mod_id_to_sim_idx`!
        let mut group_name_to_id: HashMap<String, u16> = HashMap::with_capacity(96);
        let mut get_gid = |group: &str, fallback_id: &str| -> u16 {
            let key = if group.is_empty() { fallback_id } else { group };
            let low = key.to_ascii_lowercase();
            let next_id = group_name_to_id.len() as u16;
            *group_name_to_id.entry(low).or_insert(next_id)
        };

        let mut mods: Vec<SimMod> = Vec::with_capacity(cached_elig.len() + 16);
        let mut mod_id_to_sim_idx: HashMap<&str, u16> = HashMap::with_capacity(cached_elig.len());

        let calc_blocked_mask = |m: &CraftMod, neg_map: &HashMap<&str, u32>| -> u32 {
            let mut bmask = 0u32;
            for (key, is_pos) in db.mod_weight_rules_iter(m) {
                if !is_pos {
                    if let Some(&bit) = neg_map.get(key) {
                        bmask |= bit;
                    }
                } else if base_tag_refs.contains(key) {
                    break;
                }
            }
            bmask
        };

        for &(midx, tier_rank, w) in cached_elig {
            let Some(m) = db.mods.get(midx as usize) else {
                continue;
            };
            let m_slot = db.mod_slot(m);
            let gid = get_gid(&m.group, &m.id);
            let mut target_idx = -1i8;
            for i in 0..k {
                let spec = &policy.targets[i];
                let id_match = spec
                    .essence_mod_id
                    .as_deref()
                    .is_some_and(|wanted| wanted.eq_ignore_ascii_case(&m.id));
                if id_match
                    || (m.group.eq_ignore_ascii_case(&spec.group)
                        && (spec.affix_type == AffixSlot::Unknown || m_slot == spec.affix_type)
                        && m.level >= model.cutoffs.target_min_ilvl[i]
                        && (spec.min_tier == 0 || tier_rank <= spec.min_tier || spec.min_ilvl > 0))
                {
                    target_idx = i as i8;
                    break;
                }
            }
            let blocked_by_neg_mask = calc_blocked_mask(m, &neg_tag_index);
            let mut adds_neg_mask = 0u32;
            for at in db.mod_added_tags_iter(m) {
                if let Some(&bit) = neg_tag_index.get(at) {
                    adds_neg_mask |= bit;
                }
            }
            let mut blocks_target_mask = 0u8;
            if target_idx < 0 {
                for (i, spec) in policy.targets.iter().enumerate().take(k) {
                    if m.group.eq_ignore_ascii_case(&spec.group)
                        && (spec.affix_type == AffixSlot::Unknown || m_slot == spec.affix_type)
                    {
                        blocks_target_mask |= 1u8 << i;
                    }
                }
            }
            let homog_tag_mask =
                calc_homog_mask_iter(track_homog, &mut homog_tag_index, db.mod_tags_iter(m));
            let sim_idx = mods.len() as u16;
            mod_id_to_sim_idx.insert(m.id.as_str(), sim_idx);
            mods.push(SimMod {
                group_id: gid,
                slot: m_slot,
                level: m.level,
                weight: w.max(0.0),
                target_idx,
                blocks_target_mask,
                blocked_by_neg_mask,
                adds_neg_mask,
                homog_tag_mask,
            });
        }

        // Also register Essence-only target mods (e.g., Perfect Essence mods with weightVal = 0)
        // and build dense `act_essence_mods[aid]` directly!
        let mut essence_sim_mods: HashMap<&str, Vec<u16>> = HashMap::new();
        for ess in &model.essences {
            let mut idxs = Vec::with_capacity(ess.mod_ids.len());
            for mid in &ess.mod_ids {
                if let Some(&existing_idx) = mod_id_to_sim_idx.get(mid.as_str()) {
                    if mods[existing_idx as usize].target_idx < 0 {
                        for (i, spec) in policy.targets.iter().enumerate().take(k) {
                            if spec
                                .essence_mod_id
                                .as_deref()
                                .is_some_and(|w| w.eq_ignore_ascii_case(mid))
                            {
                                mods[existing_idx as usize].target_idx = i as i8;
                                mods[existing_idx as usize].blocks_target_mask &= !(1u8 << i);
                                break;
                            }
                        }
                    }
                    idxs.push(existing_idx);
                } else if let Some(cm) = db.find_mod(mid) {
                    let cm_slot = db.mod_slot(cm);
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
                                && (spec.affix_type == AffixSlot::Unknown
                                    || cm_slot == spec.affix_type)
                                && cm.level >= model.cutoffs.target_min_ilvl[i])
                        {
                            target_idx = i as i8;
                            break;
                        }
                    }
                    let mut adds_neg_mask = 0u32;
                    for at in db.mod_added_tags_iter(cm) {
                        if let Some(&bit) = neg_tag_index.get(at) {
                            adds_neg_mask |= bit;
                        }
                    }
                    let mut blocks_target_mask = 0u8;
                    if target_idx < 0 {
                        for (i, spec) in policy.targets.iter().enumerate().take(k) {
                            if cm.group.eq_ignore_ascii_case(&spec.group)
                                && (spec.affix_type == AffixSlot::Unknown
                                    || cm_slot == spec.affix_type)
                            {
                                blocks_target_mask |= 1u8 << i;
                            }
                        }
                    }
                    let homog_tag_mask = calc_homog_mask_iter(
                        track_homog,
                        &mut homog_tag_index,
                        db.mod_tags_iter(cm),
                    );
                    let sim_idx = mods.len() as u16;
                    mod_id_to_sim_idx.insert(cm.id.as_str(), sim_idx);
                    mods.push(SimMod {
                        group_id: gid,
                        slot: cm_slot,
                        level: cm.level,
                        weight: 0.0,
                        target_idx,
                        blocks_target_mask,
                        blocked_by_neg_mask: 0,
                        adds_neg_mask,
                        homog_tag_mask,
                    });
                    idxs.push(sim_idx);
                }
            }
            essence_sim_mods.insert(ess.essence_id.as_str(), idxs);
        }

        let act_essence_mods: Vec<Vec<u16>> = policy
            .graph
            .action_catalog
            .iter()
            .map(|act| match act {
                CraftPlanAction::EssenceMagic { essence_id, .. }
                | CraftPlanAction::PerfectEssence { essence_id, .. } => essence_sim_mods
                    .get(essence_id.as_str())
                    .cloned()
                    .unwrap_or_default(),
                _ => Vec::new(),
            })
            .collect();

        // P6-10: Policy-scoped `FloorSlice` construction — only build Vose Alias tables for
        // `(include_veiled, floor)` buckets actually referenced by `policy`!
        let mut used_aids = vec![false; policy.graph.action_catalog.len()];
        for &a in &policy.min_ev_policy {
            if a != u8::MAX && (a as usize) < used_aids.len() {
                used_aids[a as usize] = true;
            }
        }
        for &a in &policy.budget_dp_policy {
            if a != u8::MAX && (a as usize) < used_aids.len() {
                used_aids[a as usize] = true;
            }
        }
        let mut used_item_floors = 0u8;
        let mut used_veiled_floors = 0u8;
        for (aid, &used) in used_aids.iter().enumerate() {
            if !used {
                continue;
            }
            match policy.graph.action_catalog[aid] {
                CraftPlanAction::Transmute
                | CraftPlanAction::Augment
                | CraftPlanAction::Regal
                | CraftPlanAction::Alchemy
                | CraftPlanAction::Exalt
                | CraftPlanAction::ExaltSinistral
                | CraftPlanAction::ExaltDextral
                | CraftPlanAction::LegacyHomogenisingExalt
                | CraftPlanAction::Chaos
                | CraftPlanAction::WhittleChaos
                | CraftPlanAction::WhittleSinistralErasure
                | CraftPlanAction::WhittleDextralErasure => {
                    used_item_floors |= 1u8 << FloorBucket::None.idx();
                }
                CraftPlanAction::GreaterRegal
                | CraftPlanAction::GreaterExalt
                | CraftPlanAction::ExaltGreaterSinistral
                | CraftPlanAction::ExaltGreaterDextral
                | CraftPlanAction::GreaterChaos => {
                    used_item_floors |= 1u8 << FloorBucket::F35.idx();
                }
                CraftPlanAction::GreaterTransmute | CraftPlanAction::GreaterAugment => {
                    used_item_floors |= 1u8 << FloorBucket::F44.idx();
                }
                CraftPlanAction::PerfectRegal
                | CraftPlanAction::PerfectExalt
                | CraftPlanAction::ExaltPerfectSinistral
                | CraftPlanAction::ExaltPerfectDextral
                | CraftPlanAction::PerfectChaos => {
                    used_item_floors |= 1u8 << FloorBucket::F50.idx();
                }
                CraftPlanAction::PerfectTransmute | CraftPlanAction::PerfectAugment => {
                    used_item_floors |= 1u8 << FloorBucket::F70.idx();
                }
                CraftPlanAction::DesecrateBone { bone_tier, .. }
                | CraftPlanAction::DesecrateUnveil { bone_tier, .. } => {
                    let fb = FloorBucket::from_floor(orb_level_floor(CurrencyOrb::AbyssalBone(
                        bone_tier,
                    )));
                    used_veiled_floors |= 1u8 << fb.idx();
                    used_item_floors |= 1u8 << fb.idx();
                }
                _ => {}
            }
        }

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
            if include_veiled && (is_jewel || used_veiled_floors == 0) {
                continue;
            }
            if !include_veiled && used_item_floors == 0 {
                continue;
            }
            let floor_mask = if include_veiled {
                used_veiled_floors
            } else {
                used_item_floors
            };
            for &is_suffix in &[false, true] {
                let slot = if is_suffix {
                    AffixSlot::Suffix
                } else {
                    AffixSlot::Prefix
                };
                let raw_side: Vec<&CraftMod> = cached_elig
                    .iter()
                    .filter_map(|&(midx, _, _)| {
                        let m = db.mods.get(midx as usize)?;
                        (db.mod_slot(m) == slot
                            && (include_veiled || m.pool != ModPoolKind::Veiled))
                            .then_some(m)
                    })
                    .collect();

                for &fb in &floors {
                    if (floor_mask & (1u8 << fb.idx())) == 0 {
                        continue;
                    }
                    if include_veiled && !matches!(fb, FloorBucket::None | FloorBucket::F40) {
                        continue;
                    }
                    let retained =
                        filter_mods_with_floor_and_retention(&raw_side, ilvl, fb.level());
                    let mut mod_indices = Vec::with_capacity(retained.len());
                    let mut slice_w = Vec::with_capacity(retained.len());
                    let mut acc = 0.0f64;
                    for m in retained {
                        if let Some(&sidx) = mod_id_to_sim_idx.get(m.id.as_str()) {
                            let w = mods[sidx as usize].weight;
                            if w > 0.0 {
                                acc += w;
                                mod_indices.push(sidx);
                                slice_w.push(w);
                            }
                        }
                    }
                    slices[sim_slice_idx(is_suffix, include_veiled, fb)] =
                        Some(FloorSlice::from_weighted(mod_indices, &slice_w, acc));
                }
            }
        }

        let alchemy_splits = alchemy_affix_splits(model.max_prefixes, model.max_suffixes);
        let mut target_group_ids = [u16::MAX; MAX_TARGETS];
        let mut target_slots = [AffixSlot::Unknown; MAX_TARGETS];
        for i in 0..k {
            if let Some(&gid) = group_name_to_id.get(&policy.targets[i].group.to_ascii_lowercase())
            {
                target_group_ids[i] = gid;
            }
            target_slots[i] = policy.targets[i].affix_type;
        }

        // Convert starting `CraftItemState` into `SimItem` while borrowed maps are live
        // (R7-4: fallback unindexed starting mods compute `adds_neg_mask` and `homog_tag_mask`!).
        let rarity = match item.rarity {
            ItemRarity::Normal => 0,
            ItemRarity::Magic => 1,
            _ => 2,
        };
        let mut initial_sim = SimItem::empty(rarity);
        for m in &item.explicit_mods {
            if m.is_unrevealed_desecrated {
                initial_sim.push(SimModInst::new(
                    u16::MAX,
                    u16::MAX,
                    m.slot,
                    0,
                    -1,
                    0,
                    false,
                    true,
                    true,
                    0,
                ));
                continue;
            }
            if let Some(ref mid) = m.mod_id
                && let Some(&sidx) = mod_id_to_sim_idx.get(mid.as_str())
            {
                let sm = &mods[sidx as usize];
                initial_sim.push(SimModInst::from_sim_mod(
                    sidx,
                    sm,
                    m.is_fractured,
                    m.is_desecrated,
                ));
                continue;
            }
            // R7-4 fallback for custom/unindexed concrete mods: compute `adds_neg_mask` from
            // `m.added_tags` and `homog_tag_mask` from `m.mod_tags`!
            let gid = group_name_to_id
                .get(&m.group.to_ascii_lowercase())
                .copied()
                .unwrap_or(u16::MAX);
            let mut target_idx = -1i8;
            for i in 0..k {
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
                for i in 0..k {
                    if target_group_ids[i] == gid
                        && (target_slots[i] == AffixSlot::Unknown || target_slots[i] == m.slot)
                    {
                        blocks_target_mask |= 1u8 << i;
                    }
                }
            }
            let mut adds_neg_mask = 0u32;
            for at in &m.added_tags {
                if let Some(&bit) = neg_tag_index.get(at.as_str()) {
                    adds_neg_mask |= bit;
                }
            }
            let homog_tag_mask = calc_homog_mask_iter(
                track_homog,
                &mut homog_tag_index,
                m.mod_tags.iter().map(String::as_str),
            );
            let fb_sim_idx = if homog_tag_mask != 0 && mods.len() < (u16::MAX as usize) {
                let idx = mods.len() as u16;
                mods.push(SimMod {
                    group_id: gid,
                    slot: m.slot,
                    level: m.tier_ilvl.unwrap_or(policy.model.ilvl),
                    weight: 0.0,
                    target_idx,
                    blocks_target_mask,
                    blocked_by_neg_mask: 0,
                    adds_neg_mask,
                    homog_tag_mask,
                });
                idx
            } else {
                u16::MAX
            };
            initial_sim.push(SimModInst::new(
                gid,
                fb_sim_idx,
                m.slot,
                m.tier_ilvl.unwrap_or(policy.model.ilvl),
                target_idx,
                blocks_target_mask,
                m.is_fractured,
                m.is_desecrated,
                false,
                adds_neg_mask,
            ));
        }

        let sp = Self {
            mods,
            base_neg_mask,
            target_blocker_masks,
            slices,
            max_p: model.max_prefixes,
            max_s: model.max_suffixes,
            magic_max_p: model.magic_max_prefixes,
            magic_max_s: model.magic_max_suffixes,
            k,
            l_min: model.cutoffs.l_min,
            has_elem_lock: model.has_elem_lock_mechanics,
            alchemy_splits,
        };
        (sp, initial_sim, act_essence_mods)
    }

    /// Samples 1 concrete mod from `sl` honoring group exclusion, dynamic negative tags,
    /// and optional legacy homogenising tag intersection (`homog_mask != 0`).
    #[inline]
    fn sample_from_slice(
        &self,
        item: &SimItem,
        sl: &FloorSlice,
        neg_mask: u32,
        homog_mask: u64,
        rng: &mut SplitMix64,
    ) -> Option<SimModInst> {
        if sl.total_w <= 0.0 || sl.mod_indices.is_empty() {
            return None;
        }
        // O(1) Vose Alias fast rejection-sampling path (20 attempts, ~3.3 ns/draw!)
        if homog_mask == 0 {
            for _ in 0..20 {
                let sidx = sl.sample(rng);
                let sm = &self.mods[sidx as usize];
                if !item.has_group(sm.group_id) && (neg_mask & sm.blocked_by_neg_mask) == 0 {
                    return Some(SimModInst::from_sim_mod(sidx, sm, false, false));
                }
            }
        }

        // Exact fallback linear scan over remaining valid mods (with `last_valid` guard against
        // IEEE-754 rounding residual!)
        let scan_with_homog = |req_homog: u64, rng: &mut SplitMix64| -> Option<SimModInst> {
            let mut avail_w = 0.0f64;
            for &sidx in &sl.mod_indices {
                let sm = &self.mods[sidx as usize];
                if !item.has_group(sm.group_id)
                    && (neg_mask & sm.blocked_by_neg_mask) == 0
                    && (req_homog == 0 || (sm.homog_tag_mask & req_homog) != 0)
                {
                    avail_w += sm.weight;
                }
            }
            if avail_w <= 0.0 {
                return None;
            }
            let mut pick = rng.next_f64() * avail_w;
            let mut last_valid: Option<(u16, &SimMod)> = None;
            for &sidx in &sl.mod_indices {
                let sm = &self.mods[sidx as usize];
                if !item.has_group(sm.group_id)
                    && (neg_mask & sm.blocked_by_neg_mask) == 0
                    && (req_homog == 0 || (sm.homog_tag_mask & req_homog) != 0)
                {
                    last_valid = Some((sidx, sm));
                    pick -= sm.weight;
                    if pick <= 0.0 {
                        return Some(SimModInst::from_sim_mod(sidx, sm, false, false));
                    }
                }
            }
            last_valid.map(|(sidx, sm)| SimModInst::from_sim_mod(sidx, sm, false, false))
        };

        if homog_mask != 0 {
            scan_with_homog(homog_mask, rng).or_else(|| scan_with_homog(0, rng))
        } else {
            scan_with_homog(0, rng)
        }
    }

    /// Samples 1 concrete mod from `allowed_slots` at `floor` honoring PoE 2's 50/50
    /// Prefix/Suffix side selection, group exclusion, and dynamic negative-tag bitmasks!
    fn sample_one_mod(
        &self,
        item: &SimItem,
        allow_p: bool,
        allow_s: bool,
        floor: FloorBucket,
        homog_mask: u64,
        rng: &mut SplitMix64,
    ) -> Option<SimModInst> {
        let neg_mask = if self.has_elem_lock {
            item.current_neg_mask(self.base_neg_mask)
        } else {
            0
        };
        let slice_p = if allow_p {
            self.slices[sim_slice_idx(false, false, floor)]
                .as_ref()
                .filter(|s| s.total_w > 0.0)
        } else {
            None
        };
        let slice_s = if allow_s {
            self.slices[sim_slice_idx(true, false, floor)]
                .as_ref()
                .filter(|s| s.total_w > 0.0)
        } else {
            None
        };

        match (slice_p, slice_s) {
            (Some(sp), Some(ss)) => {
                // Exact PoE 2 50/50 Prefix/Suffix side selection (matches M2 advisor & M3 MDP!).
                let (first, second) = if (rng.next_u64() & 1) == 0 {
                    (sp, ss)
                } else {
                    (ss, sp)
                };
                self.sample_from_slice(item, first, neg_mask, homog_mask, rng)
                    .or_else(|| self.sample_from_slice(item, second, neg_mask, homog_mask, rng))
            }
            (Some(sp), None) => self.sample_from_slice(item, sp, neg_mask, homog_mask, rng),
            (None, Some(ss)) => self.sample_from_slice(item, ss, neg_mask, homog_mask, rng),
            (None, None) => None,
        }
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
        let neg_mask = if self.has_elem_lock {
            item.current_neg_mask(self.base_neg_mask)
        } else {
            0
        };
        let cur_tmask = item.target_mask();
        let unhit_blocker_mask: u32 = if self.has_elem_lock {
            let mut m = 0u32;
            for (i, &bmask) in self.target_blocker_masks.iter().enumerate().take(self.k) {
                if (cur_tmask & (1u8 << i)) == 0 {
                    m |= bmask;
                }
            }
            m
        } else {
            0
        };

        let draw_batch_of_3 = |rng: &mut SplitMix64| -> ([Option<SimModInst>; 3], usize) {
            let mut chosen: [Option<SimModInst>; 3] = [None; 3];
            let mut chosen_gids: [u16; 3] = [u16::MAX; 3];
            let mut count = 0usize;

            for slot_i in 0..3 {
                // Fast O(1) Vose Alias rejection sampling!
                let mut fast_pick: Option<(u16, &SimMod)> = None;
                if sl.total_w > 0.0 && !sl.mod_indices.is_empty() {
                    for _ in 0..20 {
                        let sidx = sl.sample(rng);
                        let sm = &self.mods[sidx as usize];
                        if !item.has_group(sm.group_id)
                            && (neg_mask & sm.blocked_by_neg_mask) == 0
                            && !chosen_gids[..slot_i].contains(&sm.group_id)
                        {
                            fast_pick = Some((sidx, sm));
                            break;
                        }
                    }
                }
                let picked = if let Some(pair) = fast_pick {
                    Some(pair)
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
                    let mut last_valid = None;
                    for &sidx in &sl.mod_indices {
                        let sm = &self.mods[sidx as usize];
                        if item.has_group(sm.group_id)
                            || (neg_mask & sm.blocked_by_neg_mask) != 0
                            || chosen_gids[..slot_i].contains(&sm.group_id)
                        {
                            continue;
                        }
                        last_valid = Some((sidx, sm));
                        pick -= sm.weight;
                        if pick <= 0.0 {
                            found = Some((sidx, sm));
                            break;
                        }
                    }
                    found.or(last_valid)
                };
                if let Some((sidx, sm)) = picked {
                    chosen_gids[slot_i] = sm.group_id;
                    chosen[slot_i] = Some(SimModInst::from_sim_mod(sidx, sm, false, true));
                    count += 1;
                }
            }
            (chosen, count)
        };

        let pick_best_from_batch =
            |batch: &[Option<SimModInst>; 3], cnt: usize| -> (Option<SimModInst>, bool) {
                // 1. Prefer any unhit target mod!
                for inst in batch.iter().take(cnt).flatten() {
                    if inst.target_idx >= 0 && (cur_tmask & (1u8 << (inst.target_idx as u8))) == 0 {
                        return (Some(*inst), true);
                    }
                }
                // 2. R7-3: On a miss, rational crafter avoids wrong-element blockers FIRST,
                //    then avoids blocking lower-tier target groups, then picks lowest iLvl!
                let is_wrong_elem =
                    |m: &SimModInst| -> bool { (m.adds_neg_mask & unhit_blocker_mask) != 0 };
                let is_blocking_unhit_target =
                    |m: &SimModInst| -> bool { (m.blocks_target_mask & !cur_tmask) != 0 };
                let best_junk = batch
                    .iter()
                    .take(cnt)
                    .flatten()
                    .min_by_key(|m| (is_wrong_elem(m), is_blocking_unhit_target(m), m.level))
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
    aid: usize,
    action: &CraftPlanAction,
    act_essence_mods: &[Vec<u16>],
    sp: &ConcreteSimPool,
    rng: &mut SplitMix64,
) -> bool {
    let p_cnt = item.prefix_count();
    let s_cnt = item.suffix_count();
    let (cap_p, cap_s) = if item.rarity == 1 {
        (sp.magic_max_p, sp.magic_max_s)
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
            if item.rarity != 0 || (sp.magic_max_p == 0 && sp.magic_max_s == 0) {
                return false;
            }
            let floor = match action {
                CraftPlanAction::GreaterTransmute => FloorBucket::F44,
                CraftPlanAction::PerfectTransmute => FloorBucket::F70,
                _ => FloorBucket::None,
            };
            let Some(m) =
                sp.sample_one_mod(item, sp.magic_max_p > 0, sp.magic_max_s > 0, floor, 0, rng)
            else {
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
            let Some(m) = sp.sample_one_mod(item, open_p > 0, open_s > 0, floor, 0, rng) else {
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
            let Some(m) = sp.sample_one_mod(item, rp > 0, rs > 0, floor, 0, rng) else {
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
                if let Some(m) = sp.sample_one_mod(item, true, false, FloorBucket::None, 0, rng) {
                    item.push(m);
                }
            }
            for _ in 0..ns {
                if let Some(m) = sp.sample_one_mod(item, false, true, FloorBucket::None, 0, rng) {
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
            let (allow_p, allow_s, floor, homog_mask) = match action {
                CraftPlanAction::Exalt => (open_p > 0, open_s > 0, FloorBucket::None, 0u64),
                CraftPlanAction::LegacyHomogenisingExalt => (
                    open_p > 0,
                    open_s > 0,
                    FloorBucket::None,
                    item.current_homog_mask(sp),
                ),
                CraftPlanAction::GreaterExalt => (open_p > 0, open_s > 0, FloorBucket::F35, 0u64),
                CraftPlanAction::PerfectExalt => (open_p > 0, open_s > 0, FloorBucket::F50, 0u64),
                CraftPlanAction::ExaltSinistral => (open_p > 0, false, FloorBucket::None, 0u64),
                CraftPlanAction::ExaltDextral => (false, open_s > 0, FloorBucket::None, 0u64),
                CraftPlanAction::ExaltGreaterSinistral => {
                    (open_p > 0, false, FloorBucket::F35, 0u64)
                }
                CraftPlanAction::ExaltGreaterDextral => (false, open_s > 0, FloorBucket::F35, 0u64),
                CraftPlanAction::ExaltPerfectSinistral => {
                    (open_p > 0, false, FloorBucket::F50, 0u64)
                }
                CraftPlanAction::ExaltPerfectDextral => (false, open_s > 0, FloorBucket::F50, 0u64),
                _ => (false, false, FloorBucket::None, 0u64),
            };
            if !allow_p && !allow_s {
                return false;
            }
            let Some(m) = sp.sample_one_mod(item, allow_p, allow_s, floor, homog_mask, rng) else {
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
                    if m.is_fractured() || side_filter.is_some_and(|s| m.slot() != s) {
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
                    if m.is_fractured() || side_filter.is_some_and(|s| m.slot() != s) {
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
            let Some(m) = sp.sample_one_mod(item, np < sp.max_p, ns < sp.max_s, floor, 0, rng)
            else {
                return false;
            };
            item.push(m);
            true
        }

        CraftPlanAction::Annul
        | CraftPlanAction::AnnulSinistral
        | CraftPlanAction::AnnulDextral => {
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
                if !m.is_fractured() && side_filter.map(|s| m.slot() == s).unwrap_or(true) {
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
                if (m.is_desecrated() || m.is_unrevealed_desec()) && !m.is_fractured() {
                    item.remove(i);
                    return true;
                }
            }
            false
        }

        CraftPlanAction::EssenceMagic { .. } => {
            if item.rarity != 1 {
                return false;
            }
            let sidxs = act_essence_mods.get(aid).map(Vec::as_slice).unwrap_or(&[]);
            if sidxs.is_empty() {
                return false;
            }
            // Filter out existing explicit groups cleanly (supports AttributeChoice essences!).
            let mut valid = [0u16; 8];
            let mut v_cnt = 0usize;
            for &si in sidxs {
                let sm = &sp.mods[si as usize];
                if !item.has_group(sm.group_id)
                    && ((sm.slot == AffixSlot::Prefix && p_cnt < sp.max_p)
                        || (sm.slot == AffixSlot::Suffix && s_cnt < sp.max_s))
                    && v_cnt < 8
                {
                    valid[v_cnt] = si;
                    v_cnt += 1;
                }
            }
            if v_cnt == 0 {
                return false;
            }
            let chosen_si = valid[rng.gen_range_usize(v_cnt)];
            let sm = &sp.mods[chosen_si as usize];
            item.rarity = 2;
            item.push(SimModInst::from_sim_mod(chosen_si, sm, false, false));
            true
        }

        CraftPlanAction::PerfectEssence {
            crystallisation, ..
        } => {
            if item.rarity != 2 {
                return false;
            }
            let sidxs = act_essence_mods.get(aid).map(Vec::as_slice).unwrap_or(&[]);
            if sidxs.is_empty() {
                return false;
            }
            // Filter AttributeChoice mods against existing explicit groups BEFORE removal!
            let mut valid = [0u16; 8];
            let mut v_cnt = 0usize;
            for &si in sidxs {
                let sm = &sp.mods[si as usize];
                if !item.has_group(sm.group_id) && v_cnt < 8 {
                    valid[v_cnt] = si;
                    v_cnt += 1;
                }
            }
            if v_cnt == 0 {
                return false;
            }
            let chosen_si = valid[rng.gen_range_usize(v_cnt)];
            let sm = &sp.mods[chosen_si as usize];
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
                if !m.is_fractured() && rem_side.map(|s| m.slot() == s).unwrap_or(true) {
                    cand[cnt] = i;
                    cnt += 1;
                }
            }
            if cnt == 0 {
                return false;
            }
            let rem_idx = cand[rng.gen_range_usize(cnt)];
            item.remove(rem_idx);
            item.push(SimModInst::from_sim_mod(chosen_si, sm, false, false));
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
            let floor =
                FloorBucket::from_floor(orb_level_floor(CurrencyOrb::AbyssalBone(*bone_tier)));
            let is_full = open_p == 0 && open_s == 0;
            let chosen_side = if is_full {
                let mut cand = [0usize; 8];
                let mut cnt = 0usize;
                for (i, &m) in item.mods.iter().enumerate().take(item.len as usize) {
                    if !m.is_fractured() && necro.map(|s| m.slot() == s).unwrap_or(true) {
                        cand[cnt] = i;
                        cnt += 1;
                    }
                }
                if cnt == 0 {
                    return false;
                }
                let rem = item.remove(cand[rng.gen_range_usize(cnt)]);
                rem.slot()
            } else {
                match necro {
                    Some(AffixSlot::Prefix) if open_p > 0 => AffixSlot::Prefix,
                    Some(AffixSlot::Suffix) if open_s > 0 => AffixSlot::Suffix,
                    None => match (open_p > 0, open_s > 0) {
                        (true, true) => {
                            if (rng.next_u64() & 1) == 0 {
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
                    if !m.is_fractured() && necro.map(|s| m.slot() == s).unwrap_or(true) {
                        cand[cnt] = i;
                        cnt += 1;
                    }
                }
                if cnt == 0 {
                    return false;
                }
                item.remove(cand[rng.gen_range_usize(cnt)]).slot()
            } else {
                match necro {
                    Some(AffixSlot::Prefix) if open_p > 0 => AffixSlot::Prefix,
                    Some(AffixSlot::Suffix) if open_s > 0 => AffixSlot::Suffix,
                    None => match (open_p > 0, open_s > 0) {
                        (true, true) => {
                            if (rng.next_u64() & 1) == 0 {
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
            item.push(SimModInst::new(
                u16::MAX,
                u16::MAX,
                chosen_side,
                0,
                -1,
                0,
                false,
                true,
                true,
                0,
            ));
            true
        }

        CraftPlanAction::DesecrateUnveil { bone_tier, echoes } => {
            if item.rarity != 2 {
                return false;
            }
            let unrev_pos = (0..(item.len as usize)).find(|&i| item.mods[i].is_unrevealed_desec());
            let Some(pos) = unrev_pos else {
                return false;
            };
            let side = item.mods[pos].slot();
            item.remove(pos);
            let floor =
                FloorBucket::from_floor(orb_level_floor(CurrencyOrb::AbyssalBone(*bone_tier)));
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
                if !m.is_unrevealed_desec() {
                    frac_cands[cnt] = i;
                    cnt += 1;
                }
            }
            if cnt == 0 {
                return false;
            }
            let pick = frac_cands[rng.gen_range_usize(cnt)];
            item.fracture_at(pick);
            true
        }
    }
}

/// Compact 8-byte open-addressed `packed_state_40bit -> aid_u8` lookup table for MinEV/SSF MC
/// (single L1/L2 cache-line probe per step instead of 2 dependent loads!).
struct FastPolicyTable {
    slots: Vec<u64>,
    mask: usize,
}

impl FastPolicyTable {
    const EMPTY: u64 = u64::MAX;

    fn from_policy(policy: &SolvedCraftPolicy) -> Self {
        let n = policy.graph.states.len();
        let cap = (n.max(16) * 2).next_power_of_two();
        let mask = cap - 1;
        let mut slots = vec![Self::EMPTY; cap];
        for (sid, &st) in policy.graph.states.iter().enumerate() {
            if st.rarity == 255 || policy.graph.is_goal[sid] {
                continue;
            }
            let aid = policy.min_ev_policy[sid];
            if aid == u8::MAX {
                continue;
            }
            // Skip node 0 if it is isolated concrete step-0 (its abstract projection may collide with a later node)
            if sid == 0 && policy.graph.state_to_id.get(&st) != Some(0) {
                continue;
            }
            let k = st.pack_u64();
            let packed = (k << 8) | (aid as u64);
            let mut idx = ((k.wrapping_mul(0x9E37_79B9_7F4A_7C15)) >> 32) as usize & mask;
            loop {
                let cur = slots[idx];
                if cur == Self::EMPTY || (cur >> 8) == k {
                    slots[idx] = packed;
                    break;
                }
                idx = (idx + 1) & mask;
            }
        }
        Self { slots, mask }
    }

    #[inline]
    fn get(&self, st: &CraftAbstractState) -> Option<usize> {
        let k = st.pack_u64();
        let mut idx = ((k.wrapping_mul(0x9E37_79B9_7F4A_7C15)) >> 32) as usize & self.mask;
        loop {
            let entry = self.slots[idx];
            if entry == Self::EMPTY {
                return None;
            }
            if (entry >> 8) == k {
                return Some((entry & 0xFF) as usize);
            }
            idx = (idx + 1) & self.mask;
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

    let (sp, initial_sim, act_essence_mods) =
        ConcreteSimPool::build(policy, start_item, db, weights);

    // Pre-index dense currency material IDs & unit prices for ZERO-alloc inner MC loop!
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

    let num_actions = policy.graph.action_catalog.len();
    let mut act_costs: Vec<f64> = Vec::with_capacity(num_actions);
    let mut act_mats_dense: Vec<Vec<(usize, u32, f64)>> = Vec::with_capacity(num_actions);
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
                let (unit_ex, _) = crate::solver::solver_price_material_ex(&name, economy);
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

    let track_stock = ssf_mode || owned_free;
    let step0_aid_cached = policy.select_action_id(
        &initial_sim.project_abstract(&sp),
        true,
        budget_mode.then_some(budget_ex),
    );
    let fast_pol = (!budget_mode || owned_free).then(|| FastPolicyTable::from_policy(policy));
    let overflow_min_ev_aid = policy.graph.overflow_restart_id.and_then(|oid| {
        let a = policy
            .min_ev_policy
            .get(oid as usize)
            .copied()
            .unwrap_or(u8::MAX);
        (a != u8::MAX).then_some(a as usize)
    });
    let action_catalog = &policy.graph.action_catalog;

    let calc_step_cost = |a: usize, stock: &[u32]| -> f64 {
        if owned_free {
            let mut c = 0.0f64;
            for &(mid, qty, unit_ex) in &act_mats_dense[a] {
                let avail = stock[mid];
                let paid = qty.saturating_sub(avail);
                c += (paid as f64) * unit_ex;
            }
            c
        } else {
            act_costs[a]
        }
    };

    let run_chunk =
        |chunk_trials: usize, chunk_seed: u64| -> (Vec<f64>, Vec<u64>, usize, usize, f64) {
            let mut rng = SplitMix64::new(chunk_seed);
            let mut costs: Vec<f64> = Vec::with_capacity(chunk_trials);
            let mut action_counts: Vec<u64> = vec![0; num_actions];
            let mut trial_stock: Vec<u32> = if track_stock {
                vec![0; num_mats]
            } else {
                Vec::new()
            };
            let mut successes = 0usize;
            let mut within_budget_count = 0usize;
            let mut sum_cost_success = 0.0f64;

            for _ in 0..chunk_trials {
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
                        let fpol = fast_pol.as_ref().unwrap();
                        fpol.get(&abs_st)
                            .or_else(|| {
                                if abs_st.blocked_target_mask != 0 && abs_st.desec_state != 0 {
                                    let mut relaxed = abs_st;
                                    relaxed.blocked_target_mask = 0;
                                    fpol.get(&relaxed)
                                } else {
                                    None
                                }
                            })
                            .or(overflow_min_ev_aid)
                    } else {
                        let abs_st = item.project_abstract(&sp);
                        let rem_b = Some((budget_ex - spent_ex).max(0.0));
                        // `select_action_id` checks exact state, relaxed desecrated state, AND
                        // `overflow_restart_id` (impossible fractured brick / max_states restart)!
                        let mut dp_aid = policy.select_action_id(&abs_st, false, rem_b);
                        // In OwnedFree + MaxBudgetSurvival, if remaining liquid budget hits a bucket
                        // where DP has no market-priced action, still allow using owned stash orbs
                        // whose marginal liquid cost fits within `budget_ex - spent_ex`!
                        if dp_aid.is_none()
                            && owned_free
                            && let Some(ref fpol) = fast_pol
                            && let Some(cand) = fpol.get(&abs_st)
                            && spent_ex + calc_step_cost(cand, &trial_stock) <= budget_ex + 1e-6
                        {
                            dp_aid = Some(cand);
                        }
                        dp_aid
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

                    let step_cost = calc_step_cost(aid, &trial_stock);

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
                    let applied =
                        apply_sim_action(&mut item, aid, act, &act_essence_mods, &sp, &mut rng);
                    if !applied {
                        if let Some(r_aid) = restart_aid
                            && r_aid != aid
                        {
                            let r_cost = calc_step_cost(r_aid, &trial_stock);
                            if (!budget_mode || spent_ex + r_cost <= budget_ex + 1e-6)
                                && (!ssf_mode
                                    || act_mats_dense[r_aid]
                                        .iter()
                                        .all(|&(mid, qty, _)| trial_stock[mid] >= qty))
                            {
                                spent_ex += r_cost;
                                action_counts[r_aid] += 1;
                                if track_stock {
                                    for &(mid, qty, _) in &act_mats_dense[r_aid] {
                                        trial_stock[mid] = trial_stock[mid].saturating_sub(qty);
                                    }
                                }
                                apply_sim_action(
                                    &mut item,
                                    r_aid,
                                    &CraftPlanAction::RestartFreshBase,
                                    &act_essence_mods,
                                    &sp,
                                    &mut rng,
                                );
                                is_step_zero = false;
                                continue;
                            }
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

            (
                costs,
                action_counts,
                successes,
                within_budget_count,
                sum_cost_success,
            )
        };

    let num_threads = if trials >= 2_000 {
        std::thread::available_parallelism()
            .map_or(1, |p| p.get())
            .min(4)
    } else {
        1
    };

    let (mut costs, action_counts, successes, within_budget_count, sum_cost_success) =
        if num_threads >= 2 {
            let base_per = trials / num_threads;
            let rem = trials % num_threads;
            let chunk_results: Vec<_> = std::thread::scope(|scope| {
                let mut handles = Vec::with_capacity(num_threads);
                for t in 0..num_threads {
                    let ct = base_per + usize::from(t < rem);
                    let cseed = seed ^ ((t as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
                    handles.push(scope.spawn(move || run_chunk(ct, cseed)));
                }
                handles
                    .into_iter()
                    .map(|h| h.join().expect("MC worker thread panicked"))
                    .collect()
            });
            let total_succ: usize = chunk_results.iter().map(|r| r.2).sum();
            let mut merged_costs = Vec::with_capacity(total_succ);
            let mut merged_counts = vec![0u64; num_actions];
            let mut merged_within = 0usize;
            let mut merged_sum = 0.0f64;
            for (c_vec, ac_vec, _succ, wb, sc) in chunk_results {
                merged_costs.extend_from_slice(&c_vec);
                for (dst, src) in merged_counts.iter_mut().zip(ac_vec.iter()) {
                    *dst += *src;
                }
                merged_within += wb;
                merged_sum += sc;
            }
            (
                merged_costs,
                merged_counts,
                total_succ,
                merged_within,
                merged_sum,
            )
        } else {
            run_chunk(trials, seed)
        };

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

    // O(N) cascaded `select_nth_unstable_by` quantiles (`3.7x` faster than full sort!).
    let (p10_ex, p25_ex, p50_ex, p75_ex, p90_ex) = if costs.is_empty() {
        (0.0, 0.0, 0.0, 0.0, 0.0)
    } else {
        let last = costs.len() - 1;
        let idx_of = |q: f64| ((last as f64 * q).round() as usize).min(last);
        let i90 = idx_of(0.90);
        let i75 = idx_of(0.75);
        let i50 = idx_of(0.50);
        let i25 = idx_of(0.25);
        let i10 = idx_of(0.10);
        let (_, v90, _) = costs.select_nth_unstable_by(i90, f64::total_cmp);
        let p90 = *v90;
        let (_, v75, _) = costs[..=i90].select_nth_unstable_by(i75, f64::total_cmp);
        let p75 = *v75;
        let (_, v50, _) = costs[..=i75].select_nth_unstable_by(i50, f64::total_cmp);
        let p50 = *v50;
        let (_, v25, _) = costs[..=i50].select_nth_unstable_by(i25, f64::total_cmp);
        let p25 = *v25;
        let (_, v10, _) = costs[..=i25].select_nth_unstable_by(i10, f64::total_cmp);
        let p10 = *v10;
        (p10, p25, p50, p75, p90)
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
        p10_ex,
        p25_ex,
        p50_ex,
        p75_ex,
        p90_ex,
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
        Self::from_item_with_db(item, seed, None)
    }

    /// Initializes a Virtual Crafting Bench session with optional `CraftDatabase` lookup so
    /// intrinsic base tags (e.g. `Withered Wand` `no_*_spell_mods`) are preserved even when an
    /// explicit mod carries identical `added_tags`.
    pub fn from_item_with_db(item: CraftItemState, seed: u64, db: Option<&CraftDatabase>) -> Self {
        let rng = SplitMix64::new(seed);
        let base_tags: HashSet<String> = if let Some(pool) = db
            && let Some(b) = pool.find_base(&item.base_name)
        {
            pool.base_tags_iter(b).map(str::to_string).collect()
        } else {
            let mut t = item.effective_tags.clone();
            let intrinsic_locks = intrinsic_element_lock_tags(&item.base_name);
            for m in &item.explicit_mods {
                for tag in &m.added_tags {
                    if intrinsic_locks.contains(&tag.as_str()) {
                        continue;
                    }
                    t.remove(tag);
                }
            }
            for &lock_tag in intrinsic_locks {
                t.insert(lock_tag.to_string());
            }
            t
        };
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

    fn capture_undo_snapshot(&self) -> VirtualBenchSnapshot {
        let next_step_num = self
            .next_step_num
            .max(self.step_log.last().map_or(1, |e| e.step_num + 1));
        VirtualBenchSnapshot {
            item: self.item.clone(),
            total_spent_ex: self.total_spent_ex,
            catalyst_tag: self.catalyst_tag.clone(),
            catalyst_quality: self.catalyst_quality,
            rng_state: self.rng_state,
            log_len: self.step_log.len(),
            next_step_num,
        }
    }

    fn commit_undo_snapshot(&mut self, snap: VirtualBenchSnapshot) {
        if self.undo_stack.len() >= MAX_UNDO_STACK {
            self.undo_stack.remove(0);
        }
        self.next_step_num = snap.next_step_num;
        self.undo_stack.push(snap);
    }

    fn restore_snapshot(&mut self, snap: VirtualBenchSnapshot) {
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
    }

    fn push_undo_snapshot(&mut self) {
        let snap = self.capture_undo_snapshot();
        self.commit_undo_snapshot(snap);
    }

    fn recompute_item_bookkeeping(&mut self, db: Option<&CraftDatabase>) {
        let mut extra_cap_lines: Vec<String> = Vec::with_capacity(
            self.item.runes.len() + self.item.enchant_lines.len() + self.item.explicit_mods.len(),
        );
        extra_cap_lines.extend(self.item.runes.iter().cloned());
        extra_cap_lines.extend(self.item.enchant_lines.iter().cloned());
        extra_cap_lines.extend(self.item.explicit_mods.iter().map(|m| m.line.clone()));

        let (base_p, base_s) = if let Some(pool) = db {
            pool.max_affix_caps_detailed(
                &self.item.base_name,
                &self.item.item_type,
                "Rare",
                &self.item.implicit_lines,
                &extra_cap_lines,
                self.item.corrupted,
            )
        } else {
            crate::data::parse_base_affix_caps_detailed(
                &self.item.base_name,
                &self.item.item_type,
                "Rare",
                &self.item.implicit_lines,
                &extra_cap_lines,
                self.item.corrupted,
            )
        };
        let (mp, ms) = if let Some(pool) = db {
            pool.max_affix_caps_detailed(
                &self.item.base_name,
                &self.item.item_type,
                self.item.rarity.as_str(),
                &self.item.implicit_lines,
                &extra_cap_lines,
                self.item.corrupted,
            )
        } else {
            crate::data::parse_base_affix_caps_detailed(
                &self.item.base_name,
                &self.item.item_type,
                self.item.rarity.as_str(),
                &self.item.implicit_lines,
                &extra_cap_lines,
                self.item.corrupted,
            )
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
            let fresh_base_tags: HashSet<String> =
                pool.base_tags_iter(b).map(str::to_string).collect();
            self.base_tags = fresh_base_tags.clone();
            fresh_base_tags
        } else {
            self.base_tags.clone()
        };
        for m in &self.item.explicit_mods {
            for t in &m.added_tags {
                tags.insert(t.clone());
            }
        }
        self.item.effective_tags = tags;

        // Re-evaluate / clear stale `hybrid_ambiguous` once explicit mods are cleanly DB-resolved
        // or the ambiguous original lines are no longer present!
        if self.item.hybrid_ambiguous {
            let still_ambiguous =
                if self.item.rarity != ItemRarity::Rare || self.item.explicit_mods.is_empty() {
                    false
                } else {
                    let has_unresolved = self.item.explicit_mods.iter().any(|m| {
                        (m.mod_id.is_none() || m.slot == AffixSlot::Unknown)
                            && !m.is_unrevealed_desecrated
                    });
                    has_unresolved
                        || has_untouched_initial_hybrid_pair(
                            &self.item.explicit_mods,
                            &self.initial_item.explicit_mods,
                        )
                };
            if !still_ambiguous {
                self.item.hybrid_ambiguous = false;
                self.item.hybrid_warning = None;
                self.item.hybrid_min_possible_ilvl = None;
                self.item.hybrid_ambiguous_slot = None;
            }
        }
    }

    /// Applies a real PoE 2 1.0 crafting action on the virtual bench, rolling concrete mods from
    /// `db`, deducting live Exalt cost, pushing an undo snapshot, and logging the step.
    pub fn apply_action(
        &mut self,
        action: &CraftPlanAction,
        db: &CraftDatabase,
        weights: &WeightTable,
        econ: Option<&EconomySnapshot>,
    ) -> Result<VirtualBenchStepResult, CraftSimError> {
        if !matches!(action, CraftPlanAction::RestartFreshBase) && !self.item.is_craftable() {
            return Err(CraftSimError::ItemLocked {
                reason: self
                    .item
                    .lock_reason()
                    .unwrap_or("Item cannot be crafted in its current state.")
                    .to_string(),
            });
        }

        let action_label = action.display_label(&self.item.item_type, Some(db));
        let cost_ex = action_cost_ex(
            action,
            &self.item.item_type,
            Some(db),
            None,
            econ,
            5.0,
            false,
        );

        // Capture undo snapshot locally and only push onto `undo_stack` on `Ok`
        // (prevents cap-50 history eviction on rejected clicks!).
        let pre_snap = self.capture_undo_snapshot();
        let mut rng = SplitMix64::new(self.rng_state);

        let result = self.execute_virtual_action_inner(action, db, weights, &mut rng);
        match result {
            Ok((summary, added_mods, removed_mods)) => {
                self.commit_undo_snapshot(pre_snap);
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
                // Roll back cleanly without disturbing `undo_stack`!
                self.restore_snapshot(pre_snap);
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
    ) -> Result<(String, Vec<String>, Vec<String>), CraftSimError> {
        let ilvl = if self.item.ilvl > 0 {
            self.item.ilvl
        } else {
            82
        };
        let is_jewel = self.item.item_type.eq_ignore_ascii_case("Jewel");
        let is_flask = self.item.item_type.eq_ignore_ascii_case("Flask");
        let is_charm = self.item.item_type.eq_ignore_ascii_case("Charm");
        let is_flask_or_charm = is_flask || is_charm;
        let base_bucket = normalize_base_bucket(&self.item.item_type);
        let item_pools: &[ModPoolKind] = if is_jewel {
            &[ModPoolKind::Jewel]
        } else if is_flask {
            &[ModPoolKind::Flask]
        } else if is_charm {
            &[ModPoolKind::Charm]
        } else {
            &[ModPoolKind::Item]
        };

        let mut added = Vec::new();
        let mut removed = Vec::new();

        match action {
            CraftPlanAction::RestartFreshBase => {
                removed = self
                    .item
                    .explicit_mods
                    .iter()
                    .map(|m| m.line.clone())
                    .collect();
                self.item.rarity = ItemRarity::Normal;
                self.item.item_name = self.item.base_name.clone();
                self.item.explicit_mods.clear();
                self.item.corrupted = false;
                self.item.sanctified = false;
                self.item.mirrored = false;
                self.item.unidentified = false;
                self.item.hybrid_ambiguous = false;
                self.item.hybrid_warning = None;
                self.item.hybrid_min_possible_ilvl = None;
                self.item.hybrid_ambiguous_slot = None;
                self.item.quality = 0;
                self.item.catalyst_kind = None;
                self.catalyst_tag = None;
                self.catalyst_quality = 0;
                self.item.sockets = 0;
                self.item.filled_rune_sockets = 0;
                self.item.empty_sockets = 0;
                self.item.runes.clear();
                self.item.enchant_lines.clear();
                self.item.anoint = None;
                if let Some(base) = db.find_base(&self.item.base_name) {
                    let preserved_grants_skill: Vec<String> = self
                        .item
                        .implicit_lines
                        .iter()
                        .map(String::as_str)
                        .map(str::trim)
                        .filter(|l| {
                            l.len() >= 13
                                && l.as_bytes()[..13].eq_ignore_ascii_case(b"Grants Skill:")
                                && !l.to_ascii_lowercase().contains("(corrupted)")
                        })
                        .map(str::to_string)
                        .collect();
                    let mut new_implicits = Vec::new();
                    let mut skipped_variant = false;
                    for raw in base.implicit.lines() {
                        let mut rest = raw.trim();
                        let mut is_variant = false;
                        while let Some(after_open) = rest.strip_prefix('{') {
                            let Some(close) = after_open.find('}') else {
                                break;
                            };
                            let tag = after_open[..close].trim();
                            if tag.len() >= 8
                                && tag.as_bytes()[..8].eq_ignore_ascii_case(b"variant:")
                            {
                                is_variant = true;
                            }
                            rest = after_open[close + 1..].trim_start();
                        }
                        if is_variant {
                            skipped_variant = true;
                            continue;
                        }
                        if !rest.is_empty() {
                            new_implicits.push(interpolate_stat_line(rest, 0.5));
                        }
                    }
                    if skipped_variant {
                        for g in preserved_grants_skill {
                            if !new_implicits.iter().any(|l| l.eq_ignore_ascii_case(&g)) {
                                new_implicits.push(g);
                            }
                        }
                    }
                    self.item.implicit_lines = new_implicits;
                }
                self.recompute_item_bookkeeping(Some(db));
                Ok((
                    format!(
                        "Swapped to a fresh Normal {} (iLv {ilvl})",
                        self.item.base_name
                    ),
                    added,
                    removed,
                ))
            }

            CraftPlanAction::Transmute
            | CraftPlanAction::GreaterTransmute
            | CraftPlanAction::PerfectTransmute => {
                if self.item.rarity != ItemRarity::Normal {
                    return Err(CraftSimError::InvalidRarity {
                        detail: "Orb of Transmutation only works on Normal items.",
                    });
                }
                let mut extra_cap_lines: Vec<String> =
                    Vec::with_capacity(self.item.runes.len() + self.item.enchant_lines.len());
                extra_cap_lines.extend(self.item.runes.iter().cloned());
                extra_cap_lines.extend(self.item.enchant_lines.iter().cloned());
                let (magic_p, magic_s) = db.max_affix_caps_detailed(
                    &self.item.base_name,
                    &self.item.item_type,
                    "Magic",
                    &self.item.implicit_lines,
                    &extra_cap_lines,
                    self.item.corrupted,
                );
                let mut slots = Vec::with_capacity(2);
                if magic_p > 0 {
                    slots.push(AffixSlot::Prefix);
                }
                if magic_s > 0 {
                    slots.push(AffixSlot::Suffix);
                }
                if slots.is_empty() {
                    return Err(CraftSimError::NoOpenSlot {
                        detail: format!(
                            "{} cannot hold Magic modifiers (0P/0S Magic cap).",
                            self.item.base_name
                        ),
                    });
                }
                let floor = match action {
                    CraftPlanAction::GreaterTransmute => Some(44),
                    CraftPlanAction::PerfectTransmute => Some(70),
                    _ => None,
                };
                let rolled = roll_concrete_virtual_mod(
                    db,
                    &self.item,
                    item_pools,
                    &slots,
                    ilvl,
                    floor,
                    false,
                    weights,
                    base_bucket,
                    rng,
                )
                .ok_or(CraftSimError::InvalidAction {
                    detail: "No eligible modifier found in pool.",
                })?;
                added.push(rolled.line.clone());
                self.item.rarity = ItemRarity::Magic;
                self.item.explicit_mods.push(rolled);
                Ok((format!("Upgraded to Magic: {}", added[0]), added, removed))
            }

            CraftPlanAction::Augment
            | CraftPlanAction::GreaterAugment
            | CraftPlanAction::PerfectAugment => {
                if self.item.rarity != ItemRarity::Magic {
                    return Err(CraftSimError::InvalidRarity {
                        detail: "Orb of Augmentation only works on Magic items.",
                    });
                }
                let mut slots = Vec::new();
                if self.item.open_prefixes > 0 {
                    slots.push(AffixSlot::Prefix);
                }
                if self.item.open_suffixes > 0 {
                    slots.push(AffixSlot::Suffix);
                }
                if slots.is_empty() {
                    return Err(CraftSimError::NoOpenSlot {
                        detail: "Magic item already has all allowed Magic affixes.".to_string(),
                    });
                }
                let floor = match action {
                    CraftPlanAction::GreaterAugment => Some(44),
                    CraftPlanAction::PerfectAugment => Some(70),
                    _ => None,
                };
                let rolled = roll_concrete_virtual_mod(
                    db,
                    &self.item,
                    item_pools,
                    &slots,
                    ilvl,
                    floor,
                    false,
                    weights,
                    base_bucket,
                    rng,
                )
                .ok_or(CraftSimError::InvalidAction {
                    detail: "No eligible modifier found for Augment.",
                })?;
                added.push(rolled.line.clone());
                self.item.explicit_mods.push(rolled);
                Ok((format!("Augmented: {}", added[0]), added, removed))
            }

            CraftPlanAction::Regal
            | CraftPlanAction::GreaterRegal
            | CraftPlanAction::PerfectRegal => {
                if is_flask_or_charm {
                    return Err(CraftSimError::InvalidAction {
                        detail: "Regal Orb cannot be used on Flasks or Charms.",
                    });
                }
                if self.item.rarity != ItemRarity::Magic {
                    return Err(CraftSimError::InvalidRarity {
                        detail: "Regal Orb only works on Magic items.",
                    });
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
                    db,
                    &self.item,
                    item_pools,
                    &slots,
                    ilvl,
                    floor,
                    false,
                    weights,
                    base_bucket,
                    rng,
                )
                .ok_or(CraftSimError::InvalidAction {
                    detail: "No eligible modifier found for Regal.",
                })?;
                added.push(rolled.line.clone());
                self.item.explicit_mods.push(rolled);
                Ok((format!("Regaled to Rare: {}", added[0]), added, removed))
            }

            CraftPlanAction::Alchemy => {
                if is_flask_or_charm {
                    return Err(CraftSimError::InvalidAction {
                        detail: "Orb of Alchemy cannot be used on Flasks or Charms.",
                    });
                }
                if self.item.rarity != ItemRarity::Normal {
                    return Err(CraftSimError::InvalidRarity {
                        detail: "Orb of Alchemy only works on Normal items.",
                    });
                }
                let splits = alchemy_affix_splits(self.item.max_prefixes, self.item.max_suffixes);
                if splits.is_empty() {
                    return Err(CraftSimError::NoOpenSlot {
                        detail: "Base cannot hold Rare modifiers.".to_string(),
                    });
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
                        false,
                        weights,
                        base_bucket,
                        rng,
                    ) {
                        for t in &m.added_tags {
                            self.item.effective_tags.insert(t.clone());
                        }
                        added.push(m.line.clone());
                        self.item.explicit_mods.push(m);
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
                        false,
                        weights,
                        base_bucket,
                        rng,
                    ) {
                        for t in &m.added_tags {
                            self.item.effective_tags.insert(t.clone());
                        }
                        added.push(m.line.clone());
                        self.item.explicit_mods.push(m);
                    }
                }
                if added.is_empty() {
                    return Err(CraftSimError::InvalidAction {
                        detail: "No eligible modifiers found in pool for Orb of Alchemy.",
                    });
                }
                self.recompute_item_bookkeeping(Some(db));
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
                    return Err(CraftSimError::InvalidRarity {
                        detail: "Exalted Orb only works on Rare items.",
                    });
                }
                let is_homog = matches!(action, CraftPlanAction::LegacyHomogenisingExalt);
                let (side, floor) = match action {
                    CraftPlanAction::Exalt | CraftPlanAction::LegacyHomogenisingExalt => {
                        (None, None)
                    }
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
                    return Err(CraftSimError::NoOpenSlot {
                        detail: "No open affix slot on the targeted side.".to_string(),
                    });
                }
                let rolled = roll_concrete_virtual_mod(
                    db,
                    &self.item,
                    item_pools,
                    &slots,
                    ilvl,
                    floor,
                    is_homog,
                    weights,
                    base_bucket,
                    rng,
                )
                .ok_or(CraftSimError::InvalidAction {
                    detail: "No eligible modifier remaining in pool.",
                })?;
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
                    return Err(CraftSimError::InvalidRarity {
                        detail: "Chaos Orb only works on Rare items.",
                    });
                }
                let (whittling, erasure, floor) = match action {
                    CraftPlanAction::Chaos => (false, None, None),
                    CraftPlanAction::GreaterChaos => (false, None, Some(35)),
                    CraftPlanAction::PerfectChaos => (false, None, Some(50)),
                    CraftPlanAction::WhittleChaos => (true, None, None),
                    CraftPlanAction::WhittleSinistralErasure => {
                        (true, Some(SideOmen::Sinistral), None)
                    }
                    CraftPlanAction::WhittleDextralErasure => (true, Some(SideOmen::Dextral), None),
                    _ => (false, None, None),
                };
                if whittling && self.item.has_unrevealed_desecrated() {
                    return Err(CraftSimError::InvalidAction {
                        detail: "Reveal the Desecrated modifier at the Well of Souls before Whittling.",
                    });
                }
                let rem_dist =
                    chaos_removal_distribution(&self.item, ChaosOmens { whittling, erasure });
                if rem_dist.is_empty() {
                    return Err(CraftSimError::NoRemovableMod {
                        detail: "No removable non-fractured modifier on the targeted side.",
                    });
                }
                let pick_pos = rng.gen_range_usize(rem_dist.len());
                let rem_idx = rem_dist[pick_pos].0;
                let rem_slot = self.item.explicit_mods[rem_idx].slot;
                let add_slots = chaos_add_possible_slots(&self.item, rem_slot);
                let rem_mod = self.item.explicit_mods.remove(rem_idx);
                removed.push(rem_mod.line.clone());
                self.recompute_item_bookkeeping(Some(db));

                let rolled = roll_concrete_virtual_mod(
                    db,
                    &self.item,
                    item_pools,
                    &add_slots,
                    ilvl,
                    floor,
                    false,
                    weights,
                    base_bucket,
                    rng,
                )
                .ok_or(CraftSimError::InvalidAction {
                    detail: "No eligible replacement modifier in pool.",
                })?;
                added.push(rolled.line.clone());
                self.item.explicit_mods.push(rolled);
                Ok((
                    format!("Removed '{}' -> Added '{}'", removed[0], added[0]),
                    added,
                    removed,
                ))
            }

            CraftPlanAction::Annul
            | CraftPlanAction::AnnulSinistral
            | CraftPlanAction::AnnulDextral => {
                if !matches!(self.item.rarity, ItemRarity::Magic | ItemRarity::Rare) {
                    return Err(CraftSimError::InvalidRarity {
                        detail: "Orb of Annulment requires a Magic or Rare item.",
                    });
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
                    .filter(|(_, m)| {
                        !m.is_fractured && side_filter.map(|s| m.slot == s).unwrap_or(true)
                    })
                    .map(|(i, _)| i)
                    .collect();
                if cands.is_empty() {
                    return Err(CraftSimError::NoRemovableMod {
                        detail: "No removable non-fractured modifier.",
                    });
                }
                let rem_idx = cands[rng.gen_range_usize(cands.len())];
                let rm = self.item.explicit_mods.remove(rem_idx);
                removed.push(rm.line.clone());
                Ok((format!("Annulled '{}'", removed[0]), added, removed))
            }

            CraftPlanAction::AnnulLight => {
                if !self.item.has_desecrated() {
                    return Err(CraftSimError::InvalidAction {
                        detail: "Omen of Light requires a Desecrated modifier on the item.",
                    });
                }
                let Some(idx) = self.item.explicit_mods.iter().position(|m| {
                    (m.is_desecrated || m.is_unrevealed_desecrated) && !m.is_fractured
                }) else {
                    return Err(CraftSimError::NoRemovableMod {
                        detail: "Desecrated modifier is fractured and cannot be removed.",
                    });
                };
                let rm = self.item.explicit_mods.remove(idx);
                removed.push(rm.line.clone());
                Ok((
                    format!("Omen of Light removed '{}'", removed[0]),
                    added,
                    removed,
                ))
            }

            CraftPlanAction::EssenceMagic { essence_id, .. } => {
                if self.item.rarity != ItemRarity::Magic {
                    return Err(CraftSimError::InvalidRarity {
                        detail: "Lesser/Normal/Greater Essences only apply to Magic items in PoE 2 1.0.",
                    });
                }
                let ess = db
                    .essences
                    .iter()
                    .find(|e| e.id == *essence_id || e.name.eq_ignore_ascii_case(essence_id))
                    .ok_or_else(|| CraftSimError::ModNotFound {
                        mod_id: essence_id.clone(),
                    })?;
                if !ess.tier_enum().is_magic_only() {
                    return Err(CraftSimError::InvalidAction {
                        detail: "Expected a Magic-tier Essence (Lesser/Normal/Greater).",
                    });
                }
                let base = db.find_base(&self.item.base_name).ok_or_else(|| {
                    CraftSimError::ItemLocked {
                        reason: format!("Unknown base '{}'.", self.item.base_name),
                    }
                })?;
                let outcome =
                    EssenceResolver::resolve_with_pool(ess, base, db).ok_or_else(|| {
                        CraftSimError::ModConflict {
                            detail: format!("{} does not apply to {}.", ess.name, base.name),
                        }
                    })?;
                let cm = pick_essence_mod(db, &outcome, &self.item.explicit_mods, rng)?;
                if self
                    .item
                    .explicit_mods
                    .iter()
                    .any(|m| !cm.group.is_empty() && m.group.eq_ignore_ascii_case(&cm.group))
                {
                    return Err(CraftSimError::ModConflict {
                        detail: format!("Item already has modifier group '{}'.", cm.group),
                    });
                }
                self.item.rarity = ItemRarity::Rare;
                self.recompute_item_bookkeeping(Some(db));
                let cm_slot = db.mod_slot(cm);
                if (cm_slot == AffixSlot::Prefix && self.item.open_prefixes == 0)
                    || (cm_slot == AffixSlot::Suffix && self.item.open_suffixes == 0)
                {
                    return Err(CraftSimError::NoOpenSlot {
                        detail: format!(
                            "No open Rare {} slot available on {} for {}.",
                            cm_slot.short_label(),
                            base.name,
                            ess.name
                        ),
                    });
                }
                let roll_pct = rng.next_f64();
                let inst =
                    craft_mod_to_resolved(cm, roll_pct, false, false, None, db, &self.item, ilvl);
                added.push(inst.line.clone());
                self.item.explicit_mods.push(inst);
                Ok((
                    format!("{} guaranteed '{}'", ess.name, added[0]),
                    added,
                    removed,
                ))
            }

            CraftPlanAction::PerfectEssence {
                essence_id,
                crystallisation,
                ..
            } => {
                if self.item.rarity != ItemRarity::Rare {
                    return Err(CraftSimError::InvalidRarity {
                        detail: "Perfect/Corrupted Essences only apply to Rare items in PoE 2 1.0.",
                    });
                }
                let ess = db
                    .essences
                    .iter()
                    .find(|e| e.id == *essence_id || e.name.eq_ignore_ascii_case(essence_id))
                    .ok_or_else(|| CraftSimError::ModNotFound {
                        mod_id: essence_id.clone(),
                    })?;
                if !ess.tier_enum().is_rare_only() {
                    return Err(CraftSimError::InvalidAction {
                        detail: "Expected a Perfect or Corrupted Essence.",
                    });
                }
                let base = db.find_base(&self.item.base_name).ok_or_else(|| {
                    CraftSimError::ItemLocked {
                        reason: format!("Unknown base '{}'.", self.item.base_name),
                    }
                })?;
                let outcome =
                    EssenceResolver::resolve_with_pool(ess, base, db).ok_or_else(|| {
                        CraftSimError::ModConflict {
                            detail: format!("{} does not apply to {}.", ess.name, base.name),
                        }
                    })?;
                let cm = pick_essence_mod(db, &outcome, &self.item.explicit_mods, rng)?;
                // Check group collision BEFORE removing a random mod (matches PoE 2 in-game rules!).
                if !cm.group.is_empty()
                    && self
                        .item
                        .explicit_mods
                        .iter()
                        .any(|m| m.group.eq_ignore_ascii_case(&cm.group))
                {
                    return Err(CraftSimError::ModConflict {
                        detail: format!(
                            "Item already has modifier group '{}' (Perfect Essence cannot create duplicate mod groups).",
                            cm.group
                        ),
                    });
                }
                let target_slot = db.mod_slot(cm);
                let target_open = if target_slot == AffixSlot::Prefix {
                    self.item.open_prefixes > 0
                } else {
                    self.item.open_suffixes > 0
                };
                if let Some(c_side) = crystallisation
                    && *c_side != target_slot
                    && !target_open
                {
                    return Err(CraftSimError::NoOpenSlot {
                        detail:
                            "Target side is full and Crystallisation removes from the opposite side."
                                .to_string(),
                    });
                }
                let rem_side = crystallisation.or_else(|| (!target_open).then_some(target_slot));
                let cands: Vec<usize> = self
                    .item
                    .explicit_mods
                    .iter()
                    .enumerate()
                    .filter(|(_, m)| {
                        !m.is_fractured && rem_side.map(|s| m.slot == s).unwrap_or(true)
                    })
                    .map(|(i, _)| i)
                    .collect();
                if cands.is_empty() {
                    return Err(CraftSimError::NoRemovableMod {
                        detail: "No removable non-fractured modifier on the Crystallisation side.",
                    });
                }
                let rem_idx = cands[rng.gen_range_usize(cands.len())];
                let rm = self.item.explicit_mods.remove(rem_idx);
                removed.push(rm.line.clone());
                self.recompute_item_bookkeeping(Some(db));

                let roll_pct = rng.next_f64();
                let inst =
                    craft_mod_to_resolved(cm, roll_pct, false, false, None, db, &self.item, ilvl);
                added.push(inst.line.clone());
                self.item.explicit_mods.push(inst);
                Ok((
                    format!(
                        "{} removed '{}' -> added '{}'",
                        ess.name, removed[0], added[0]
                    ),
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
                    return Err(CraftSimError::ItemLocked {
                        reason: format!(
                            "Abyssal Bones cannot be applied to {} items.",
                            self.item.item_type
                        ),
                    });
                }
                if self.item.rarity != ItemRarity::Rare {
                    return Err(CraftSimError::InvalidRarity {
                        detail: "Abyssal Bones require a Rare item.",
                    });
                }
                if self.item.has_desecrated() {
                    return Err(CraftSimError::ModConflict {
                        detail: "Item already has a Desecrated modifier (clear with Omen of Light + Annul first).".to_string(),
                    });
                }
                if *bone_tier == AbyssalBoneTier::Gnawed && ilvl > 64 {
                    return Err(CraftSimError::IlvlConstraint {
                        detail: "Gnawed Abyssal Bones only apply up to iLv 64.",
                    });
                }
                let is_full = self.item.open_prefixes == 0 && self.item.open_suffixes == 0;
                let side = if is_full {
                    let cands: Vec<usize> = self
                        .item
                        .explicit_mods
                        .iter()
                        .enumerate()
                        .filter(|(_, m)| {
                            !m.is_fractured && necro.map(|s| m.slot == s).unwrap_or(true)
                        })
                        .map(|(i, _)| i)
                        .collect();
                    if cands.is_empty() {
                        return Err(CraftSimError::NoRemovableMod {
                            detail: "No removable non-fractured mod on the targeted Necromancy side.",
                        });
                    }
                    let rm = self
                        .item
                        .explicit_mods
                        .remove(cands[rng.gen_range_usize(cands.len())]);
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
                            (false, false) => {
                                return Err(CraftSimError::NoOpenSlot {
                                    detail: "No open affix slots.".to_string(),
                                });
                            }
                        },
                        _ => {
                            return Err(CraftSimError::NoOpenSlot {
                                detail: "Targeted Necromancy side has no open slot.".to_string(),
                            });
                        }
                    }
                };
                let floor = orb_level_floor(CurrencyOrb::AbyssalBone(*bone_tier));
                let rolled = unveil_concrete_virtual_mod(
                    db,
                    &self.item,
                    side,
                    ilvl,
                    floor,
                    *echoes,
                    weights,
                    base_bucket,
                    rng,
                )
                .ok_or(CraftSimError::InvalidAction {
                    detail: "No eligible unveil modifiers available.",
                })?;
                added.push(rolled.line.clone());
                self.item.explicit_mods.push(rolled);
                Ok((
                    format!("Desecrated & unveiled: {}", added[0]),
                    added,
                    removed,
                ))
            }

            CraftPlanAction::DesecrateStageUnrevealed { bone_tier, necro } => {
                if CraftPlanAction::bone_noun_for_type(&self.item.item_type).is_none() {
                    return Err(CraftSimError::ItemLocked {
                        reason: format!(
                            "Abyssal Bones cannot be applied to {} items.",
                            self.item.item_type
                        ),
                    });
                }
                if self.item.rarity != ItemRarity::Rare {
                    return Err(CraftSimError::InvalidRarity {
                        detail: "Abyssal Bones require a Rare item.",
                    });
                }
                if self.item.has_desecrated() {
                    return Err(CraftSimError::ModConflict {
                        detail: "Item already has a Desecrated modifier.".to_string(),
                    });
                }
                if *bone_tier == AbyssalBoneTier::Gnawed && ilvl > 64 {
                    return Err(CraftSimError::IlvlConstraint {
                        detail: "Gnawed Abyssal Bones only apply up to iLv 64.",
                    });
                }
                let is_full = self.item.open_prefixes == 0 && self.item.open_suffixes == 0;
                let side = if is_full {
                    let cands: Vec<usize> = self
                        .item
                        .explicit_mods
                        .iter()
                        .enumerate()
                        .filter(|(_, m)| {
                            !m.is_fractured && necro.map(|s| m.slot == s).unwrap_or(true)
                        })
                        .map(|(i, _)| i)
                        .collect();
                    if cands.is_empty() {
                        return Err(CraftSimError::NoRemovableMod {
                            detail: "No removable non-fractured mod on Necromancy side.",
                        });
                    }
                    let rm = self
                        .item
                        .explicit_mods
                        .remove(cands[rng.gen_range_usize(cands.len())]);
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
                            (false, false) => {
                                return Err(CraftSimError::NoOpenSlot {
                                    detail: "No open affix slots.".to_string(),
                                });
                            }
                        },
                        _ => {
                            return Err(CraftSimError::NoOpenSlot {
                                detail: "Targeted Necromancy side has no open slot.".to_string(),
                            });
                        }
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
                    return Err(CraftSimError::InvalidAction {
                        detail: "Item has no unrevealed Desecrated modifier.",
                    });
                };
                let rm = self.item.explicit_mods.remove(pos);
                let side = rm.slot;
                removed.push(rm.line.clone());
                self.recompute_item_bookkeeping(Some(db));
                let floor = orb_level_floor(CurrencyOrb::AbyssalBone(*bone_tier));
                let rolled = unveil_concrete_virtual_mod(
                    db,
                    &self.item,
                    side,
                    ilvl,
                    floor,
                    *echoes,
                    weights,
                    base_bucket,
                    rng,
                )
                .ok_or(CraftSimError::InvalidAction {
                    detail: "No eligible unveil modifiers available.",
                })?;
                added.push(rolled.line.clone());
                self.item.explicit_mods.push(rolled);
                Ok((
                    format!("Unveiled at Well of Souls: {}", added[0]),
                    added,
                    removed,
                ))
            }

            CraftPlanAction::FractureOrb => {
                let outcome = evaluate_fracturing_orb(&self.item);
                if !outcome.eligible || outcome.fracturable_mod_indices.is_empty() {
                    return Err(CraftSimError::ItemLocked {
                        reason: outcome
                            .ineligible_reason
                            .unwrap_or_else(|| "Item cannot be Fractured.".to_string()),
                    });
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
    ) -> Result<(), CraftSimError> {
        let cm = db
            .find_mod(mod_id)
            .ok_or_else(|| CraftSimError::ModNotFound {
                mod_id: mod_id.to_string(),
            })?;
        let slot = db.mod_slot(cm);
        if !matches!(slot, AffixSlot::Prefix | AffixSlot::Suffix) {
            return Err(CraftSimError::ModConflict {
                detail: format!("Modifier '{mod_id}' is not a Prefix or Suffix explicit modifier."),
            });
        }
        if cm.pool == ModPoolKind::Veiled && self.item.has_desecrated() {
            return Err(CraftSimError::ModConflict {
                detail: "Item already has a Desecrated modifier (max 1 allowed).".to_string(),
            });
        }
        if cm.pool == ModPoolKind::Bloodmarked
            && self.item.explicit_mods.iter().any(|m| m.is_bloodmarked)
        {
            return Err(CraftSimError::ModConflict {
                detail: "Item already has a Bloodmarked modifier (max 1 allowed).".to_string(),
            });
        }
        if !cm.group.is_empty()
            && self
                .item
                .explicit_mods
                .iter()
                .any(|m| m.group.eq_ignore_ascii_case(&cm.group))
        {
            return Err(CraftSimError::ModConflict {
                detail: format!("Item already has a modifier from group '{}'.", cm.group),
            });
        }

        let is_flask_or_charm = self.item.item_type.eq_ignore_ascii_case("Flask")
            || self.item.item_type.eq_ignore_ascii_case("Charm");
        let pre_snap = self.capture_undo_snapshot();
        if self.item.rarity == ItemRarity::Normal {
            self.item.rarity = if is_flask_or_charm {
                ItemRarity::Magic
            } else {
                ItemRarity::Rare
            };
            self.recompute_item_bookkeeping(Some(db));
        }
        if (slot == AffixSlot::Prefix && self.item.open_prefixes == 0)
            || (slot == AffixSlot::Suffix && self.item.open_suffixes == 0)
        {
            // If Magic item ran out of Magic cap, promote to Rare automatically for What-If convenience
            // (NEVER promote Flasks or Charms above Magic!).
            if self.item.rarity == ItemRarity::Magic && !is_flask_or_charm {
                self.item.rarity = ItemRarity::Rare;
                self.recompute_item_bookkeeping(Some(db));
            }
        }
        if (slot == AffixSlot::Prefix && self.item.open_prefixes == 0)
            || (slot == AffixSlot::Suffix && self.item.open_suffixes == 0)
        {
            self.restore_snapshot(pre_snap);
            return Err(CraftSimError::NoOpenSlot {
                detail: format!("No open {} slot remaining on item.", slot.short_label()),
            });
        }

        let safe_pct = if roll_pct.is_finite() {
            roll_pct.clamp(0.0, 1.0)
        } else {
            0.5
        };
        let ilvl = if self.item.ilvl > 0 {
            self.item.ilvl
        } else {
            82
        };
        let inst = craft_mod_to_resolved(
            cm,
            safe_pct,
            false,
            cm.pool == ModPoolKind::Veiled,
            None,
            db,
            &self.item,
            ilvl,
        );
        self.commit_undo_snapshot(pre_snap);
        self.item.explicit_mods.push(inst);
        self.recompute_item_bookkeeping(Some(db));
        Ok(())
    }

    /// What-If Editor: removes explicit modifier at `mod_index`.
    pub fn remove_what_if_mod(&mut self, mod_index: usize) -> Result<(), CraftSimError> {
        self.remove_what_if_mod_with_db(mod_index, None)
    }

    /// What-If Editor: removes explicit modifier at `mod_index` with optional `CraftDatabase`
    /// so base tags and affix caps are recomputed directly from the database.
    pub fn remove_what_if_mod_with_db(
        &mut self,
        mod_index: usize,
        db: Option<&CraftDatabase>,
    ) -> Result<(), CraftSimError> {
        if mod_index >= self.item.explicit_mods.len() {
            return Err(CraftSimError::IndexOutOfBounds { index: mod_index });
        }
        self.push_undo_snapshot();
        self.item.explicit_mods.remove(mod_index);
        self.recompute_item_bookkeeping(db);
        Ok(())
    }

    /// What-If Editor: adjusts roll percentile (`0.0` = min, `0.5` = mid, `1.0` = max) for `mod_index`.
    pub fn edit_what_if_roll(
        &mut self,
        mod_index: usize,
        roll_pct: f64,
        db: &CraftDatabase,
    ) -> Result<(), CraftSimError> {
        if mod_index >= self.item.explicit_mods.len() {
            return Err(CraftSimError::IndexOutOfBounds { index: mod_index });
        }
        let pct = if roll_pct.is_finite() {
            roll_pct.clamp(0.0, 1.0)
        } else {
            0.5
        };
        let mod_id = self.item.explicit_mods[mod_index].mod_id.clone().ok_or(
            CraftSimError::InvalidAction {
                detail: "Selected modifier has no template mod_id to re-roll.",
            },
        )?;
        let cm = db
            .find_mod(&mod_id)
            .ok_or(CraftSimError::ModNotFound { mod_id })?;

        self.push_undo_snapshot();
        self.item.explicit_mods[mod_index].line = render_mod_stats_at_roll(&cm.stats, pct);
        self.recompute_item_bookkeeping(Some(db));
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
        self.restore_snapshot(snap);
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
        if self.item.rarity == ItemRarity::Rare || self.item.rarity.is_unique_like() {
            let title = if !self.item.item_name.is_empty()
                && !self
                    .item
                    .item_name
                    .eq_ignore_ascii_case(&self.item.base_name)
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
        let ilvl = if self.item.ilvl > 0 {
            self.item.ilvl
        } else {
            82
        };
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
                let suffix_tag = match (m.is_fractured, m.is_desecrated) {
                    (true, true) => " (desecrated) (fractured)",
                    (true, false) => " (fractured)",
                    (false, true) => " (desecrated)",
                    (false, false) => "",
                };
                for subline in m.line.split(" / ").flat_map(str::lines) {
                    let mut clean = subline.trim();
                    loop {
                        if let Some(s) = clean.strip_suffix("(fractured)") {
                            clean = s.trim();
                        } else if let Some(s) = clean.strip_suffix("(desecrated)") {
                            clean = s.trim();
                        } else {
                            break;
                        }
                    }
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
    homogenising: bool,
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
    let is_non_equip = item.item_type.eq_ignore_ascii_case("Jewel")
        || item.item_type.eq_ignore_ascii_case("Flask")
        || item.item_type.eq_ignore_ascii_case("Charm");
    let elig = db.eligible_mods_for_item(&tag_refs, ilvl, pools, None, !is_non_equip);

    let mut raw_refs: Vec<&CraftMod> = elig
        .iter()
        .filter(|em| {
            allowed_slots.contains(&db.mod_slot(em.mod_entry))
                && (em.mod_entry.group.is_empty()
                    || !existing_groups.contains(em.mod_entry.group.as_str()))
        })
        .map(|em| em.mod_entry)
        .collect();
    if homogenising {
        let homog_tags = collect_item_homogenising_tags(item);
        if !homog_tags.is_empty() {
            raw_refs = filter_homogenising_pool_with_pool(&raw_refs, &homog_tags, Some(db));
        }
    }
    let retained_ids: HashSet<&str> = filter_mods_with_floor_and_retention(&raw_refs, ilvl, floor)
        .into_iter()
        .map(|m| m.id.as_str())
        .collect();

    let mut pref_w: Vec<(&CraftMod, u8, f64)> = Vec::new();
    let mut suff_w: Vec<(&CraftMod, u8, f64)> = Vec::new();
    let mut tot_p = 0.0f64;
    let mut tot_s = 0.0f64;
    for em in &elig {
        if !retained_ids.contains(em.mod_entry.id.as_str()) {
            continue;
        }
        let (w, _) = weights.mod_weight(em, base_bucket, ALPHA_MID);
        if w <= 0.0 {
            continue;
        }
        match db.mod_slot(em.mod_entry) {
            AffixSlot::Prefix => {
                tot_p += w;
                pref_w.push((em.mod_entry, em.tier_rank, w));
            }
            AffixSlot::Suffix => {
                tot_s += w;
                suff_w.push((em.mod_entry, em.tier_rank, w));
            }
            _ => {}
        }
    }
    // Exact PoE 2 50/50 Prefix/Suffix side selection when both sides are open & non-empty!
    let (weighted, total_w) = match (tot_p > 0.0, tot_s > 0.0) {
        (true, true) => {
            if (rng.next_u64() & 1) == 0 {
                (pref_w, tot_p)
            } else {
                (suff_w, tot_s)
            }
        }
        (true, false) => (pref_w, tot_p),
        (false, true) => (suff_w, tot_s),
        (false, false) => return None,
    };

    let mut pick = rng.next_f64() * total_w;
    let mut chosen = *weighted.last()?;
    for entry in weighted {
        pick -= entry.2;
        if pick <= 0.0 {
            chosen = entry;
            break;
        }
    }
    let roll_pct = rng.next_f64();
    let res = craft_mod_to_resolved(
        chosen.0,
        roll_pct,
        false,
        false,
        Some(chosen.1),
        db,
        item,
        ilvl,
    );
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
            let mut picked_entry: Option<(&CraftMod, u8)> = None;
            let mut last_valid: Option<(&CraftMod, u8)> = None;
            for &(m, tr, w) in &candidates {
                if !m.group.is_empty() && used_groups.contains(m.group.as_str()) {
                    continue;
                }
                last_valid = Some((m, tr));
                pick -= w;
                if pick <= 0.0 {
                    picked_entry = Some((m, tr));
                    break;
                }
            }
            if let Some((m, tr)) = picked_entry.or(last_valid) {
                if !m.group.is_empty() {
                    used_groups.insert(m.group.as_str());
                }
                out.push((m, tr));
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
    let res = craft_mod_to_resolved(chosen, roll_pct, false, true, Some(tr), db, item, ilvl);
    Some(res)
}

fn pick_essence_mod<'a>(
    db: &'a CraftDatabase,
    outcome: &ResolvedEssenceOutcome,
    existing_mods: &[ResolvedCraftMod],
    rng: &mut SplitMix64,
) -> Result<&'a CraftMod, CraftSimError> {
    match outcome {
        ResolvedEssenceOutcome::GuaranteedMod(mid) => {
            db.find_mod(mid).ok_or_else(|| CraftSimError::ModNotFound {
                mod_id: mid.clone(),
            })
        }
        ResolvedEssenceOutcome::AttributeChoice(mids) => {
            if mids.is_empty() {
                return Err(CraftSimError::InvalidAction {
                    detail: "Essence yielded no attribute mods.",
                });
            }
            let candidates: Vec<&CraftMod> = mids
                .iter()
                .filter_map(|mid| db.find_mod(mid))
                .filter(|cm| {
                    cm.group.is_empty()
                        || !existing_mods
                            .iter()
                            .any(|em| em.group.eq_ignore_ascii_case(&cm.group))
                })
                .collect();
            if candidates.is_empty() {
                return Err(CraftSimError::ModConflict {
                    detail: "Item already has all attribute modifier groups from this Essence."
                        .to_string(),
                });
            }
            Ok(candidates[rng.gen_range_usize(candidates.len())])
        }
        ResolvedEssenceOutcome::MarkOfTheAbyssalLord => Err(CraftSimError::InvalidAction {
            detail: "Essence of the Abyss applies Mark of the Abyssal Lord rather than a direct stat mod.",
        }),
    }
}

fn intrinsic_element_lock_tags(base_name: &str) -> &'static [&'static str] {
    match base_name.trim().to_ascii_lowercase().as_str() {
        "withered wand" | "primordial wand" | "rending staff" => &[
            "no_fire_spell_mods",
            "no_cold_spell_mods",
            "no_lightning_spell_mods",
            "no_physical_spell_mods",
        ],
        "volatile wand" | "searing wand" | "ashen staff" | "pyrophyte staff" => &[
            "no_chaos_spell_mods",
            "no_cold_spell_mods",
            "no_lightning_spell_mods",
            "no_physical_spell_mods",
        ],
        "frigid wand" | "gelid staff" | "icicle staff" => &[
            "no_chaos_spell_mods",
            "no_fire_spell_mods",
            "no_lightning_spell_mods",
            "no_physical_spell_mods",
        ],
        "galvanic wand" | "paralysing staff" | "voltaic staff" => &[
            "no_chaos_spell_mods",
            "no_fire_spell_mods",
            "no_cold_spell_mods",
            "no_physical_spell_mods",
        ],
        "bone wand" | "offering wand" | "druidic staff" | "spriggan staff" | "reaping staff" => &[
            "no_chaos_spell_mods",
            "no_fire_spell_mods",
            "no_cold_spell_mods",
            "no_lightning_spell_mods",
        ],
        _ => &[],
    }
}

fn has_classic_hybrid_pair<'a>(mods: impl IntoIterator<Item = &'a ResolvedCraftMod>) -> bool {
    let mut entries: Vec<(usize, String)> = Vec::new();
    for (mod_pos, m) in mods.into_iter().enumerate() {
        if m.is_unrevealed_desecrated || m.is_desecrated || m.is_fractured {
            continue;
        }
        for sub in m.line.split(" / ").flat_map(str::lines) {
            let t = sub.trim();
            if !t.is_empty() {
                entries.push((mod_pos, t.to_ascii_lowercase()));
            }
        }
    }
    for (mi_a, low_a) in &entries {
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
        for (mi_b, low_b) in &entries {
            if mi_a == mi_b {
                continue;
            }
            let matches_b = match family {
                1 => low_b.contains("to accuracy rating"),
                2 => {
                    low_b.contains("to stun threshold")
                        || low_b.contains("to maximum life")
                        || low_b.contains("to maximum mana")
                        || low_b.contains("to spirit")
                        || low_b.contains("to armour")
                        || low_b.contains("to evasion rating")
                        || low_b.contains("to maximum energy shield")
                }
                3 | 4 => low_b.contains("to maximum mana"),
                5 | 6 => low_b.contains("increased light radius"),
                _ => false,
            };
            if matches_b {
                return true;
            }
        }
    }
    false
}

fn has_untouched_initial_hybrid_pair(
    current: &[ResolvedCraftMod],
    initial: &[ResolvedCraftMod],
) -> bool {
    let initial_lines: HashSet<&str> = initial
        .iter()
        .filter(|m| !m.is_unrevealed_desecrated && !m.is_fractured)
        .map(|m| m.line.as_str())
        .collect();
    let untouched: Vec<&ResolvedCraftMod> = current
        .iter()
        .filter(|m| {
            !m.is_unrevealed_desecrated
                && !m.is_fractured
                && initial_lines.contains(m.line.as_str())
        })
        .collect();
    if has_classic_hybrid_pair(initial) {
        has_classic_hybrid_pair(untouched)
    } else {
        // Initial item was ambiguous without a classic hybrid pair (e.g. `plain_slot_ambiguous`
        // or single-line overflow): preserve ambiguity while any initial non-fractured mod remains.
        !untouched.is_empty()
    }
}

#[allow(clippy::too_many_arguments)]
fn craft_mod_to_resolved(
    cm: &CraftMod,
    roll_pct: f64,
    is_fractured: bool,
    is_desecrated: bool,
    tier_rank_override: Option<u8>,
    db: &CraftDatabase,
    item: &CraftItemState,
    ilvl: u8,
) -> ResolvedCraftMod {
    let cm_slot = db.mod_slot(cm);
    let is_jewel = item.item_type.eq_ignore_ascii_case("Jewel");
    let tier_rank = tier_rank_override.or_else(|| {
        db.eligible_mods_for_item(
            &item.effective_tag_refs(),
            ilvl.max(cm.level),
            &[cm.pool],
            Some(cm_slot),
            !is_jewel,
        )
        .into_iter()
        .find(|em| em.mod_entry.id == cm.id)
        .map(|em| em.tier_rank)
        .or(Some(1))
    });

    ResolvedCraftMod {
        index: item.explicit_mods.len(),
        mod_id: Some(cm.id.clone()),
        group: cm.group.clone(),
        slot: cm_slot,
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
        mod_tags: db.mod_tags_iter(cm).map(str::to_string).collect(),
        added_tags: db.mod_added_tags_iter(cm).map(str::to_string).collect(),
        line: render_mod_stats_at_roll(&cm.stats, roll_pct),
    }
}

/// Interpolates all `(min-max)` numeric ranges inside a `CraftMod.stats` template slice
/// at `roll_pct` (`0.0` = minimum roll, `0.5` = midpoint, `1.0` = maximum roll).
pub fn render_mod_stats_at_roll(stats: &[String], roll_pct: f64) -> String {
    let pct = if roll_pct.is_finite() {
        roll_pct.clamp(0.0, 1.0)
    } else {
        0.5
    };
    let rendered: Vec<String> = stats
        .iter()
        .map(|line| interpolate_stat_line(line, pct))
        .collect();
    rendered.join(" / ")
}

pub(crate) fn interpolate_stat_line(line: &str, pct: f64) -> String {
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
    // Safe UTF-8 / empty-string check: skip first char so negative starts like `-50-30` parse cleanly.
    let first = s.chars().next()?;
    let start = first.len_utf8();
    let dash_pos = s[start..].find('-')? + start;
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
    use crate::solver::tests::{build_m3_test_economy, build_m3_test_pool};
    use crate::solver::{CraftSolverConfig, CraftTargetSpec, solve_min_ev};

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
        let mc = verify_policy_mc(
            &pol,
            &item,
            &pool,
            &weights,
            &wallet,
            Some(&eco),
            10_000,
            99,
        );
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
        let mc = verify_policy_mc(
            &pol,
            &item,
            &pool,
            &weights,
            &wallet,
            Some(&eco),
            10_000,
            1337,
        );
        println!(
            "[bench_10k_concrete_mc_only] trials={} elapsed={:.2}ms mean={:.2}Ex p50={:.2}Ex p90={:.2}Ex gap={:.2}%",
            mc.trials,
            mc.elapsed_ms,
            mc.mean_ex,
            mc.p50_ex,
            mc.p90_ex,
            mc.abstract_vs_concrete_gap_pct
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

    #[test]
    fn bug_hunter_2_sim_and_virtual_bench_regressions() {
        let pool = build_m3_test_pool();
        let eco = build_m3_test_economy();
        let weights = WeightTable::builtin_clean_room();

        // 1. [HIGH #5 + LOW #14] parse_numeric_range / render_mod_stats_at_roll must never panic on
        //    "()", non-ASCII first char, or NaN roll_pct!
        assert_eq!(
            render_mod_stats_at_roll(&["Grants () effect".into()], 0.5),
            "Grants () effect"
        );
        assert_eq!(
            render_mod_stats_at_roll(&["(–10-20)% reduced Cost".into()], 0.5),
            "(–10-20)% reduced Cost"
        );
        let nan_rendered = render_mod_stats_at_roll(&["+(10.0-20.0) to Life".into()], f64::NAN);
        assert!(
            !nan_rendered.contains("NaN"),
            "NaN roll_pct must default to 0.5, got {nan_rendered}"
        );
        assert_eq!(nan_rendered, "+15.0 to Life");

        // 2. [HIGH #8] Withered Wand remove_what_if_mod preserves intrinsic base negative tags!
        let withered = CraftItemState::parse(
            "Item Class: Wands\nRarity: Rare\nChaos Stick\nWithered Wand\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Chaotic\" (Tier: 1) }\n+4 to Level of all Chaos Spell Skills\n",
            Some(&pool),
        );
        let mut w_bench = VirtualBenchState::from_item(withered, 7);
        w_bench
            .remove_what_if_mod(0)
            .expect("remove chaos spell mod");
        assert!(
            w_bench.item.effective_tags.contains("no_fire_spell_mods")
                && w_bench.item.effective_tags.contains("no_cold_spell_mods")
                && w_bench
                    .item
                    .effective_tags
                    .contains("no_lightning_spell_mods")
                && w_bench
                    .item
                    .effective_tags
                    .contains("no_physical_spell_mods"),
            "Withered Wand base tags must survive remove_what_if_mod: {:?}",
            w_bench.item.effective_tags
        );

        // 3. [HIGH #8] RestartFreshBase clears unidentified, hybrid_ambiguous, quality, runes, enchants!
        let mut messy = CraftItemState::parse(
            "Item Class: Rings\nRarity: Rare\nMessy Band\nRuby Ring\n--------\nQuality (Life Modifiers): +20% (augmented)\nSockets: S\n--------\nItem Level: 82\n--------\nAllocates Inspiring Ally (enchant)\n--------\n+12% to Fire Resistance (rune)\n--------\n+150 to maximum Life\n",
            Some(&pool),
        );
        messy.unidentified = true;
        messy.hybrid_ambiguous = true;
        messy.hybrid_warning = Some("ambiguous".into());
        let mut m_bench = VirtualBenchState::from_item(messy, 9);
        m_bench
            .apply_action(
                &CraftPlanAction::RestartFreshBase,
                &pool,
                &weights,
                Some(&eco),
            )
            .expect("restart fresh base should succeed even on unidentified item");
        assert!(!m_bench.item.unidentified);
        assert!(!m_bench.item.hybrid_ambiguous);
        assert!(m_bench.item.hybrid_warning.is_none());
        assert_eq!(m_bench.item.quality, 0);
        assert!(m_bench.item.catalyst_kind.is_none());
        assert_eq!(m_bench.catalyst_quality, 0);
        assert!(m_bench.catalyst_tag.is_none());
        assert_eq!(m_bench.item.sockets, 0);
        assert!(m_bench.item.runes.is_empty());
        assert!(m_bench.item.enchant_lines.is_empty());
        assert!(m_bench.item.anoint.is_none());
        assert!(m_bench.item.is_craftable());

        // 4. [HIGH #8] to_pob_clipboard_text preserves BOTH fractured AND desecrated on roundtrip!
        let frac_desec = CraftItemState::parse(
            "Item Class: Rings\nRarity: Rare\nLocked Band\nRuby Ring\n--------\nItem Level: 82\n--------\n+150 to maximum Life (desecrated) (fractured)\n",
            Some(&pool),
        );
        let fd_bench = VirtualBenchState::from_item(frac_desec, 11);
        let clip = fd_bench.to_pob_clipboard_text();
        assert!(
            clip.contains("(desecrated)") && clip.contains("(fractured)"),
            "clip={clip}"
        );
        let reparsed = CraftItemState::parse(&clip, Some(&pool));
        assert!(reparsed.explicit_mods[0].is_fractured);
        assert!(reparsed.explicit_mods[0].is_desecrated);
    }

    #[test]
    fn r03_10_r03_11_r03_18_r03_19_r03_20_r03_21_r03_22_r03_25_sim_regressions() {
        let mut export = crate::data::CraftPoolExport::default();
        export.bases.push(CraftBase {
            name: "Ruby Ring".into(),
            item_type: "Ring".into(),
            tags: vec!["ring".into(), "default".into()],
            implicit: "+(20-30)% to Fire Resistance".into(),
            max_prefixes: 3,
            max_suffixes: 3,
            ..Default::default()
        });
        export.bases.push(CraftBase {
            name: "Ultimate Life Flask".into(),
            item_type: "Flask".into(),
            tags: vec!["flask".into(), "life_flask".into(), "default".into()],
            max_prefixes: 1,
            max_suffixes: 1,
            ..Default::default()
        });
        export.mods.push(CraftMod {
            id: "FlaskPre1".into(),
            pool: ModPoolKind::Flask,
            affix: "Prefix".into(),
            name: "Saturated".into(),
            group: "FlaskRecovery".into(),
            level: 10,
            stats: vec!["(40-50)% more Recovery".into()],
            weight_keys: vec!["life_flask".into(), "default".into()],
            weight_vals: vec![1, 0],
            mod_tags: vec![],
            added_tags: vec![],
            trade_hashes: vec![],
        });
        export.mods.push(CraftMod {
            id: "FlaskPre2".into(),
            pool: ModPoolKind::Flask,
            affix: "Prefix".into(),
            name: "Bubbling".into(),
            group: "FlaskInstant".into(),
            level: 15,
            stats: vec!["50% of Recovery applied Instantly".into()],
            weight_keys: vec!["life_flask".into(), "default".into()],
            weight_vals: vec![1, 0],
            mod_tags: vec![],
            added_tags: vec![],
            trade_hashes: vec![],
        });
        export.mods.push(CraftMod {
            id: "Veiled1".into(),
            pool: ModPoolKind::Veiled,
            affix: "Prefix".into(),
            name: "Ulaman's".into(),
            group: "VeiledG1".into(),
            level: 65,
            stats: vec!["+(50-60) to maximum Life".into()],
            weight_keys: vec!["ring".into(), "default".into()],
            weight_vals: vec![1, 0],
            mod_tags: vec![],
            added_tags: vec![],
            trade_hashes: vec![],
        });
        export.mods.push(CraftMod {
            id: "Veiled2".into(),
            pool: ModPoolKind::Veiled,
            affix: "Suffix".into(),
            name: "Kurgal's".into(),
            group: "VeiledG2".into(),
            level: 65,
            stats: vec!["+(15-20)% to Fire Resistance".into()],
            weight_keys: vec!["ring".into(), "default".into()],
            weight_vals: vec![1, 0],
            mod_tags: vec![],
            added_tags: vec![],
            trade_hashes: vec![],
        });
        export.mods.push(CraftMod {
            id: "Blood1".into(),
            pool: ModPoolKind::Bloodmarked,
            affix: "Suffix".into(),
            name: "of Blood".into(),
            group: "BloodG1".into(),
            level: 65,
            stats: vec!["+10 to Strength".into()],
            weight_keys: vec!["ring".into(), "default".into()],
            weight_vals: vec![1, 0],
            mod_tags: vec![],
            added_tags: vec![],
            trade_hashes: vec![],
        });
        export.mods.push(CraftMod {
            id: "Blood2".into(),
            pool: ModPoolKind::Bloodmarked,
            affix: "Suffix".into(),
            name: "of Gore".into(),
            group: "BloodG2".into(),
            level: 65,
            stats: vec!["+10 to Dexterity".into()],
            weight_keys: vec!["ring".into(), "default".into()],
            weight_vals: vec![1, 0],
            mod_tags: vec![],
            added_tags: vec![],
            trade_hashes: vec![],
        });
        export.mods.push(CraftMod {
            id: "CorruptedImp".into(),
            pool: ModPoolKind::Corrupted,
            affix: "Corrupted".into(),
            name: "Vaal".into(),
            group: "CorrG".into(),
            level: 1,
            stats: vec!["+1% to maximum Fire Resistance".into()],
            weight_keys: vec!["ring".into(), "default".into()],
            weight_vals: vec![1, 0],
            mod_tags: vec![],
            added_tags: vec![],
            trade_hashes: vec![],
        });
        let db = CraftPool::from_export(export);
        let weights = WeightTable::builtin_clean_room();

        // 1. R03-10 & R03-11: Flask Transmute uses ModPoolKind::Flask; Flask rejects Alchemy & Regal!
        let flask_item = CraftItemState::parse(
            "Item Class: Life Flasks\nRarity: Normal\nUltimate Life Flask\n--------\nItem Level: 80\n",
            Some(&db),
        );
        let mut f_bench = VirtualBenchState::from_item_with_db(flask_item, 10, Some(&db));
        assert!(
            f_bench
                .apply_action(&CraftPlanAction::Alchemy, &db, &weights, None)
                .is_err()
        );
        f_bench
            .apply_action(&CraftPlanAction::Transmute, &db, &weights, None)
            .expect("Flask Transmute must roll from ModPoolKind::Flask");
        assert_eq!(f_bench.item.rarity, ItemRarity::Magic);
        assert!(
            f_bench
                .apply_action(&CraftPlanAction::Regal, &db, &weights, None)
                .is_err()
        );

        // R03-21: What-If on Magic Flask cannot promote to Rare or exceed 1 Prefix!
        assert!(
            f_bench.add_what_if_mod("FlaskPre1", 0.5, &db).is_err()
                || f_bench.add_what_if_mod("FlaskPre2", 0.5, &db).is_err()
        );
        assert_eq!(f_bench.item.rarity, ItemRarity::Magic);

        // R03-11: Alchemy on Normal Ring with ZERO Item mods in pool returns Err!
        let empty_ring = CraftItemState::parse(
            "Item Class: Rings\nRarity: Normal\nRuby Ring\n--------\nItem Level: 82\n",
            Some(&db),
        );
        let mut empty_alch = VirtualBenchState::from_item_with_db(empty_ring, 11, Some(&db));
        assert!(
            empty_alch
                .apply_action(&CraftPlanAction::Alchemy, &db, &weights, None)
                .is_err()
        );
        assert_eq!(empty_alch.item.rarity, ItemRarity::Normal);

        // 2. R03-18: Rejected action at MAX_UNDO_STACK (50) must NOT evict oldest history!
        let ring = CraftItemState::parse(
            "Item Class: Rings\nRarity: Rare\nTest Band\nRuby Ring\n--------\nItem Level: 82\n",
            Some(&db),
        );
        let mut bench = VirtualBenchState::from_item_with_db(ring, 22, Some(&db));
        for i in 0..MAX_UNDO_STACK {
            bench.set_catalyst(Some("Life".into()), (i % 20) as u8);
        }
        assert_eq!(bench.undo_stack.len(), MAX_UNDO_STACK);
        let oldest_q = bench.undo_stack[0].catalyst_quality;
        assert!(
            bench
                .apply_action(&CraftPlanAction::Transmute, &db, &weights, None)
                .is_err()
        );
        assert_eq!(bench.undo_stack.len(), MAX_UNDO_STACK);
        assert_eq!(bench.undo_stack[0].catalyst_quality, oldest_q);

        // 3. R03-21: add_what_if_mod enforces Prefix|Suffix only, max-1 Desecrated, max-1 Bloodmarked!
        assert!(bench.add_what_if_mod("CorruptedImp", 0.5, &db).is_err());
        bench
            .add_what_if_mod("Veiled1", 0.5, &db)
            .expect("first Veiled ok");
        assert!(bench.add_what_if_mod("Veiled2", 0.5, &db).is_err());
        bench
            .add_what_if_mod("Blood1", 0.5, &db)
            .expect("first Bloodmarked ok");
        assert!(bench.add_what_if_mod("Blood2", 0.5, &db).is_err());

        // 4. R03-19: hybrid_ambiguous clears in recompute_item_bookkeeping once unresolved mod is removed!
        bench.item.hybrid_ambiguous = true;
        bench.item.hybrid_warning = Some("ambig".into());
        bench
            .remove_what_if_mod_with_db(0, Some(&db))
            .expect("remove mod 0");
        assert!(!bench.item.hybrid_ambiguous);
        assert!(bench.item.hybrid_warning.is_none());

        // 5. R03-22: to_pob_clipboard_text splits newline-separated multi-line mods with suffix tags!
        bench.item.explicit_mods[0].line = "Line One\nLine Two".into();
        bench.item.explicit_mods[0].is_fractured = true;
        let clip = bench.to_pob_clipboard_text();
        assert!(
            clip.contains("Line One (fractured)\nLine Two (fractured)\n"),
            "clip={clip}"
        );

        // 6. R03-25: RestartFreshBase resets corrupted implicit_lines from db.find_base!
        bench.item.implicit_lines = vec!["+1% to maximum Cold Resistance (corrupted)".into()];
        bench
            .apply_action(&CraftPlanAction::RestartFreshBase, &db, &weights, None)
            .expect("restart fresh base");
        assert_eq!(
            bench.item.implicit_lines,
            vec!["+25% to Fire Resistance".to_string()]
        );

        // 7. R03-20: from_item_with_db(..., None) preserves element-locked tags on Volatile Wand & Gelid Staff!
        let mut gelid = CraftItemState::parse(
            "Item Class: Staves\nRarity: Rare\nFrost Rod\nGelid Staff\n--------\nItem Level: 82\n--------\n+5 to Level of all Cold Spell Skills\n",
            None,
        );
        gelid.explicit_mods[0].added_tags = vec![
            "no_chaos_spell_mods".into(),
            "no_fire_spell_mods".into(),
            "no_lightning_spell_mods".into(),
            "no_physical_spell_mods".into(),
        ];
        let mut g_bench = VirtualBenchState::from_item_with_db(gelid, 33, None);
        g_bench
            .remove_what_if_mod(0)
            .expect("remove cold spell mod");
        assert!(g_bench.item.effective_tags.contains("no_fire_spell_mods"));
        assert!(
            g_bench
                .item
                .effective_tags
                .contains("no_lightning_spell_mods")
        );
    }

    #[test]
    fn re_eval_03_04_hybrid_pair_parity_desec_frac_junk_and_restart_base_implicits() {
        let mk_rcm = |idx: usize, line: &str, slot: AffixSlot| ResolvedCraftMod {
            index: idx,
            mod_id: Some(format!("Mod{idx}")),
            group: format!("Grp{idx}"),
            slot,
            affix_name: Some("Test".into()),
            tier_rank: Some(1),
            tier_ilvl: Some(60),
            is_fractured: false,
            is_desecrated: false,
            is_unrevealed_desecrated: false,
            is_bloodmarked: false,
            grants_skill: false,
            mod_tags: vec![],
            added_tags: vec![],
            line: line.into(),
        };

        // 1. Defect 3a: Expanded classic hybrid pair families (`% increased Evasion` dual-defence,
        //    flat defence, Sceptre Spirit+Mana, Acc/ManaRegen+Light Radius).
        let ev_es_pair = vec![
            mk_rcm(
                0,
                "65% increased Evasion and Energy Shield",
                AffixSlot::Prefix,
            ),
            mk_rcm(1, "+45 to Evasion Rating", AffixSlot::Prefix),
        ];
        assert!(has_untouched_initial_hybrid_pair(&ev_es_pair, &ev_es_pair));
        assert!(!has_untouched_initial_hybrid_pair(
            &ev_es_pair[..1],
            &ev_es_pair
        ));

        let sceptre_pair = vec![
            mk_rcm(0, "40% increased Spirit", AffixSlot::Prefix),
            mk_rcm(1, "+60 to maximum Mana", AffixSlot::Prefix),
        ];
        assert!(has_untouched_initial_hybrid_pair(
            &sceptre_pair,
            &sceptre_pair
        ));

        let light_radius_pair = vec![
            mk_rcm(0, "+120 to Accuracy Rating", AffixSlot::Suffix),
            mk_rcm(1, "15% increased Light Radius", AffixSlot::Suffix),
        ];
        assert!(has_untouched_initial_hybrid_pair(
            &light_radius_pair,
            &light_radius_pair
        ));

        // 2. Defect 3b: A single 2-line hybrid mod must NOT self-match across its own sublines!
        let merged_plus_pair = vec![
            mk_rcm(
                0,
                "100% increased Physical Damage / +120 to Accuracy Rating",
                AffixSlot::Prefix,
            ),
            mk_rcm(1, "80% increased Armour", AffixSlot::Prefix),
            mk_rcm(2, "+20 to Stun Threshold", AffixSlot::Suffix),
        ];
        assert!(has_untouched_initial_hybrid_pair(
            &merged_plus_pair,
            &merged_plus_pair
        ));
        // Once mod 2 (Stun Threshold) is removed, the single 2-line hybrid mod 0 must NOT self-match!
        assert!(
            !has_untouched_initial_hybrid_pair(&merged_plus_pair[..2], &merged_plus_pair),
            "single 2-line hybrid mod must not self-match on entries[i].0 == entries[j].0"
        );

        // 3. Defect 3c: `plain_slot_ambiguous` (no classic hybrid pair in initial_item) preserves
        //    `hybrid_ambiguous` while an initial non-fractured mod remains untouched, and clears once removed.
        let mut export = crate::data::CraftPoolExport::default();
        export.bases.push(crate::data::CraftBase {
            name: "Ruby Ring".into(),
            item_type: "Ring".into(),
            tags: vec!["ring".into(), "default".into()],
            implicit: "+(20-30)% to Fire Resistance".into(),
            max_prefixes: 3,
            max_suffixes: 3,
            ..Default::default()
        });
        export.bases.push(crate::data::CraftBase {
            name: "Lament Amulet".into(),
            item_type: "Amulet".into(),
            tags: vec!["amulet".into(), "default".into()],
            implicit: "-1 Prefix Modifier allowed\n{variant:1}Grants Skill: Level (1-20) Arctic Armour\n{variant:2}Grants Skill: Level (1-20) Herald of Ash".into(),
            max_prefixes: 2,
            max_suffixes: 3,
            ..Default::default()
        });
        export.bases.push(crate::data::CraftBase {
            name: "Fists of Stone".into(),
            item_type: "Gloves".into(),
            tags: vec!["gloves".into(), "armour".into(), "default".into()],
            implicit: "{unscalable}Has +(2-4) to Evasion Rating per 2 player levels\n{unscalable}Has +1 to maximum Energy Shield per 2 player levels".into(),
            max_prefixes: 3,
            max_suffixes: 3,
            ..Default::default()
        });
        export.mods.push(CraftMod {
            id: "RingLife1".into(),
            pool: ModPoolKind::Item,
            affix: "Prefix".into(),
            name: "Vigorous".into(),
            group: "IncreasedLife".into(),
            level: 68,
            stats: vec!["+(80-90) to maximum Life".into()],
            weight_keys: vec!["ring".into(), "default".into()],
            weight_vals: vec![1, 0],
            mod_tags: vec!["life".into()],
            added_tags: vec![],
            trade_hashes: vec![],
        });
        let db = crate::data::CraftPool::from_export(export);
        let weights = WeightTable::builtin_clean_room();

        let mut plain_ambig = CraftItemState::parse(
            "Item Class: Rings\nRarity: Rare\nLucky Band\nRuby Ring\n--------\nItem Level: 82\n",
            Some(&db),
        );
        plain_ambig.explicit_mods.push(mk_rcm(
            0,
            "22% increased Rarity of Items found",
            AffixSlot::Prefix,
        ));
        plain_ambig.hybrid_ambiguous = true;
        plain_ambig.hybrid_warning = Some("plain slot ambiguous".into());
        let mut plain_bench = VirtualBenchState::from_item_with_db(plain_ambig, 41, Some(&db));
        plain_bench
            .add_what_if_mod("RingLife1", 0.5, &db)
            .expect("add resolved life mod");
        assert!(
            plain_bench.item.hybrid_ambiguous,
            "plain_slot_ambiguous must stay true while initial non-fractured mod remains untouched"
        );
        plain_bench
            .remove_what_if_mod_with_db(0, Some(&db))
            .expect("remove initial ambiguous rarity mod");
        assert!(
            !plain_bench.item.hybrid_ambiguous,
            "hybrid_ambiguous must clear once all initial non-fractured mods are removed"
        );

        // 4. Defect 4 (Cross-Boundary): SimItem::project_abstract sets desec_frac_junk(k) for
        //    fractured revealed desecrated junk (matching solver/types.rs::project_concrete_internal).
        let sp = ConcreteSimPool {
            mods: vec![],
            base_neg_mask: 0,
            target_blocker_masks: [0; MAX_TARGETS],
            slices: vec![],
            max_p: 3,
            max_s: 3,
            magic_max_p: 1,
            magic_max_s: 1,
            k: 2,
            l_min: 70,
            has_elem_lock: false,
            alchemy_splits: vec![],
        };
        for slot in [AffixSlot::Prefix, AffixSlot::Suffix] {
            let mut si = SimItem::empty(2);
            si.push(SimModInst::new(
                1,
                u16::MAX,
                slot,
                50,
                -1,
                0,
                true,
                true,
                false,
                0,
            ));
            let abs = si.project_abstract(&sp);
            assert_eq!(
                abs.desec_state,
                CraftAbstractState::desec_frac_junk(sp.k),
                "fractured revealed desecrated junk ({slot:?}) must project to desec_frac_junk(k)"
            );
            assert!(
                abs.has_desecrated(),
                "has_desecrated() must be true so MC never attempts a 2nd Abyssal Bone"
            );
            assert_eq!(
                abs.frac_slot,
                if slot == AffixSlot::Suffix {
                    CraftAbstractState::frac_junk_s(sp.k)
                } else {
                    CraftAbstractState::frac_junk_p(sp.k)
                }
            );
        }

        // 5. Defect 5: RestartFreshBase skips `{variant:` lines, preserves existing non-corrupted
        //    `Grants Skill:` implicit, drops `(corrupted)` Grants Skill, and strips `{unscalable}`.
        let mut lament = CraftItemState::parse(
            "Item Class: Amulets\nRarity: Rare\nVoice of Ash\nLament Amulet\n--------\nItem Level: 82\n--------\n-1 Prefix Modifier allowed (implicit)\nGrants Skill: Level 18 Herald of Ash\nGrants Skill: Level 10 Bogus (corrupted)\n",
            Some(&db),
        );
        lament.implicit_lines = vec![
            "-1 Prefix Modifier allowed".into(),
            "Grants Skill: Level 18 Herald of Ash".into(),
            "Grants Skill: Level 10 Bogus (corrupted)".into(),
        ];
        let mut l_bench = VirtualBenchState::from_item_with_db(lament, 52, Some(&db));
        l_bench
            .apply_action(&CraftPlanAction::RestartFreshBase, &db, &weights, None)
            .expect("restart fresh Lament Amulet");
        assert_eq!(
            l_bench.item.implicit_lines,
            vec![
                "-1 Prefix Modifier allowed".to_string(),
                "Grants Skill: Level 18 Herald of Ash".to_string(),
            ],
            "Lament Amulet RestartFreshBase must skip {{variant:}} lines and preserve non-corrupted Grants Skill"
        );

        let fists = CraftItemState::parse(
            "Item Class: Gloves\nRarity: Rare\nStone Grip\nFists of Stone\n--------\nItem Level: 82\n",
            Some(&db),
        );
        let mut f_bench = VirtualBenchState::from_item_with_db(fists, 53, Some(&db));
        f_bench
            .apply_action(&CraftPlanAction::RestartFreshBase, &db, &weights, None)
            .expect("restart fresh Fists of Stone");
        assert_eq!(
            f_bench.item.implicit_lines,
            vec![
                "Has +3 to Evasion Rating per 2 player levels".to_string(),
                "Has +1 to maximum Energy Shield per 2 player levels".to_string(),
            ],
            "Fists of Stone RestartFreshBase must strip leading {{unscalable}} tags before interpolation"
        );
    }

    #[test]
    fn craft_sim_error_display_and_variant_matching() {
        let locked = CraftSimError::ItemLocked {
            reason: "Item is Corrupted.".to_string(),
        };
        assert_eq!(locked.to_string(), "Item is Corrupted.");

        let rarity = CraftSimError::InvalidRarity {
            detail: "Exalted Orb only works on Rare items.",
        };
        assert_eq!(rarity.to_string(), "Exalted Orb only works on Rare items.");

        let not_found = CraftSimError::ModNotFound {
            mod_id: "MissingMod1".to_string(),
        };
        assert_eq!(
            not_found.to_string(),
            "Modifier 'MissingMod1' not found in database."
        );

        let oob = CraftSimError::IndexOutOfBounds { index: 7 };
        assert_eq!(oob.to_string(), "Mod index 7 out of bounds.");

        let trade = CraftSimError::InvalidTradeTarget {
            detail: "No target modifiers selected for Trade2 buy check.".to_string(),
        };
        assert!(matches!(trade, CraftSimError::InvalidTradeTarget { .. }));
        assert!(trade.to_string().contains("Trade2"));
    }

    #[test]
    fn r7_3_unveil_pick_best_avoids_wrong_elem_ahead_of_blocking_unhit_target() {
        // Construct a minimal ConcreteSimPool with 2 unveiled Prefix choices:
        //   mod 0: wrong-element blocker (`adds_neg_mask` matches `target_blocker_masks[0]`)
        //   mod 1: low-tier mod blocking unhit target 0's group (`blocks_target_mask = 1`)
        // When both appear in a 3-choice unveil batch (only 2 mods in pool), `pick_best_from_batch`
        // MUST pick mod 1 (blocking unhit target) over mod 0 (wrong_elem)!
        let mods = vec![
            SimMod {
                group_id: 10,
                slot: AffixSlot::Prefix,
                level: 75,
                weight: 1000.0,
                target_idx: -1,
                blocks_target_mask: 0,
                blocked_by_neg_mask: 0,
                adds_neg_mask: 1u32,
                homog_tag_mask: 0,
            },
            SimMod {
                group_id: 20,
                slot: AffixSlot::Prefix,
                level: 10,
                weight: 1000.0,
                target_idx: -1,
                blocks_target_mask: 1u8,
                blocked_by_neg_mask: 0,
                adds_neg_mask: 0,
                homog_tag_mask: 0,
            },
        ];
        let mut slices: Vec<Option<FloorSlice>> = vec![None; 24];
        slices[sim_slice_idx(false, true, FloorBucket::None)] = Some(FloorSlice::from_weighted(
            vec![0, 1],
            &[1000.0, 1000.0],
            2000.0,
        ));

        let sim_pool = ConcreteSimPool {
            mods,
            base_neg_mask: 0,
            target_blocker_masks: [1u32, 0, 0, 0],
            slices,
            max_p: 3,
            max_s: 3,
            magic_max_p: 1,
            magic_max_s: 1,
            k: 1,
            l_min: 1,
            has_elem_lock: true,
            alchemy_splits: Vec::new(),
        };

        let empty_rare = SimItem::empty(2);
        let mut rng = SplitMix64::new(12345);
        for _ in 0..32 {
            let picked = sim_pool
                .sample_unveil_on_side(
                    &empty_rare,
                    AffixSlot::Prefix,
                    FloorBucket::None,
                    false,
                    &mut rng,
                )
                .expect("should unveil one of the 2 mods");
            assert_eq!(
                picked.sim_idx, 1,
                "R7-3: pick_best_from_batch must avoid is_wrong_elem (sim_idx 0) ahead of is_blocking_unhit_target (sim_idx 1)"
            );
        }
    }

    #[test]
    fn r7_4_fallback_starting_mod_populates_adds_neg_mask_and_homog_tag_mask() {
        let pool = crate::solver::tests::build_m3_test_pool();
        let eco = crate::solver::tests::build_m3_test_economy();
        let weights = WeightTable::builtin_clean_room();
        let wallet = WalletState::default();

        // Parse a Rare Attuned Wand and inject an unindexed custom explicit mod carrying
        // `added_tags: ["no_fire_spell_skills"]` and `mod_tags: ["cold", "elemental"]`.
        let mut wand = CraftItemState::parse(
            "Item Class: Wands\nRarity: Rare\nFrost Branch\nAttuned Wand\n--------\nItem Level: 82\n--------\n{ Suffix Modifier \"of the Sage\" (Tier: 1) }\n+30 to Intelligence\n",
            Some(&pool),
        );
        wand.explicit_mods.push(ResolvedCraftMod {
            index: wand.explicit_mods.len(),
            line: "+3 to Level of Custom Cold Skills".into(),
            slot: AffixSlot::Prefix,
            mod_id: Some("CustomUnindexedColdMod".into()),
            group: "CustomUnindexedCold".into(),
            affix_name: Some("Custom".into()),
            tier_rank: Some(1),
            tier_ilvl: Some(75),
            mod_tags: vec!["cold".into(), "elemental".into()],
            added_tags: vec!["no_fire_spell_mods".into()],
            is_fractured: false,
            is_desecrated: false,
            is_unrevealed_desecrated: false,
            is_bloodmarked: false,
            grants_skill: false,
        });

        let targets = vec![CraftTargetSpec {
            group: "GlobalIncreaseFireSpellSkillGemLevelWeapon".into(),
            label: "+4 Fire Spell".into(),
            affix_type: AffixSlot::Prefix,
            min_tier: 1,
            min_ilvl: 75,
            essence_mod_id: None,
            trade_hashes: vec!["2442523699".into()],
            min_roll_floor: Some(4.0),
        }];
        let mut cfg = CraftSolverConfig::default();
        cfg.rules_config.allow_legacy_standard_omens = true;
        let pol = crate::solver::solve_min_ev(
            &pool,
            &wand,
            &targets,
            &weights,
            &wallet,
            Some(&eco),
            &cfg,
        );
        let (sim_pool, initial_sim, _) = ConcreteSimPool::build(&pol, &wand, &pool, &weights);

        let fb_inst = initial_sim
            .mods
            .iter()
            .take(initial_sim.len as usize)
            .find(|m| m.slot() == AffixSlot::Prefix)
            .expect("fallback custom Prefix mod must be in initial_sim");
        assert!(
            (fb_inst.adds_neg_mask & sim_pool.target_blocker_masks[0]) != 0,
            "R7-4: fallback starting mod must populate adds_neg_mask matching Fire target blocker mask"
        );
        assert_ne!(
            fb_inst.sim_idx,
            u16::MAX,
            "R7-4: fallback starting mod with mod_tags must be registered in sim_pool.mods when legacy omens enabled"
        );
        assert_ne!(
            sim_pool.mods[fb_inst.sim_idx as usize].homog_tag_mask, 0,
            "R7-4: fallback starting mod must populate non-zero homog_tag_mask from m.mod_tags"
        );
    }
}
